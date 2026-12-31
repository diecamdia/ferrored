//! Subflujos: cada instancia (`subflow:<id>`) se sustituye, al desplegar, por
//! una copia de los nodos de su plantilla, como hace Node-RED.
//!
//! Las copias se llaman `<id de la instancia>-<id en la plantilla>` y su `z` es
//! la instancia, así que cada una tiene su propio contexto `flow`. La
//! instancia sigue siendo un nodo: recibe los mensajes y los pasa a los
//! primeros de dentro. Los cables que en la plantilla van a una salida llegan
//! directamente a lo que la instancia tenga detrás.
//!
//! Aquí están también las variables (`env`) de las pestañas y de los subflujos,
//! que ven los nodos de dentro: con `env.get`, con el tipo `env` y con
//! `${NOMBRE}` en un campo.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::{Map, Value};

use crate::context::{ContextStores, Scopes};
use crate::flow::{Flow, NodeConfig, STRUCTURAL};
use crate::msg::Msg;
use crate::runtime::NodeFailure;
use crate::value::{TypedValue, to_js_string};
use crate::variant::Variant;

/// Nodos que pueden salir de las instancias. Unos subflujos dentro de otros se
/// multiplican: es mejor un error que quedarse sin memoria.
const MAX_NODES: usize = 100_000;

/// Tipos de variable que Node-RED tiene y ferrored no. `cred` sí vale en las
/// variables de una pestaña.
const UNSUPPORTED_TYPES: &[&str] = &["cred", "jsonata", "flow", "global", "msg", "re"];

/// Qué hace un nodo del despliegue en una instancia de subflujo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Role {
    /// Un nodo normal, de dentro o de fuera de un subflujo.
    #[default]
    Plain,
    /// La instancia: la entrada del subflujo.
    Instance,
    /// Lo que está conectado a la salida de estado de la plantilla: publica
    /// el estado de la instancia.
    InstanceStatus,
}

/// Las variables que ve un nodo: las de su subflujo, las de los que lo
/// contienen, las de la pestaña y, al final, las del proceso.
#[derive(Clone, Default)]
pub struct Env(Option<Arc<Level>>);

/// Sin los valores: puede haber contraseñas.
impl std::fmt::Debug for Env {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.levels().map(|level| &level.id)).finish()
    }
}

/// Una pestaña o una instancia de subflujo, vista desde los nodos de dentro.
struct Level {
    /// Es una pestaña: el nivel de más afuera.
    tab: bool,
    /// El id de la pestaña o de la instancia.
    id: String,
    name: String,
    /// El flujo que la contiene.
    z: String,
    /// La pestaña y las instancias por las que se llega a ella, con sus ids
    /// en el editor: `pestaña/instancia/instancia`.
    path: String,
    /// El nombre de la plantilla.
    template: String,
    vars: HashMap<String, Variant>,
    /// Lo que ve la propia instancia.
    outer: Env,
}

/// De quién son unas variables.
struct Owner<'a> {
    tab: bool,
    id: &'a str,
    name: &'a str,
}

impl Level {
    fn label(&self) -> &str {
        if self.name.is_empty() {
            &self.template
        } else {
            &self.name
        }
    }
}

impl Env {
    /// El valor de una variable. `$parent.NOMBRE` la busca fuera del subflujo
    /// o de la pestaña.
    pub fn get(&self, name: &str) -> Option<Variant> {
        let mut name = name;
        for level in self.levels() {
            match (name, level.tab) {
                ("NR_FLOW_NAME", true) | ("NR_SUBFLOW_NAME", false) => {
                    return Some(Variant::from(level.name.as_str()));
                }
                ("NR_FLOW_ID", true) | ("NR_SUBFLOW_ID", false) => {
                    return Some(Variant::from(level.id.as_str()));
                }
                ("NR_SUBFLOW_PATH", false) => return Some(Variant::from(level.path.as_str())),
                _ => {}
            }
            if let Some(rest) = name.strip_prefix("$parent.") {
                name = rest;
            } else if let Some(value) = level.vars.get(name) {
                return Some(value.clone());
            }
        }
        let name = name.trim_start_matches("$parent.");
        std::env::var(name).ok().map(Variant::String)
    }

    /// Como [`get`](Self::get), en texto; vacío si no existe.
    pub fn text(&self, name: &str) -> String {
        self.get(name).map(|v| to_js_string(&v)).unwrap_or_default()
    }

    /// Un valor de tipo `env`: el nombre de una variable, `${NOMBRE}` o un texto
    /// con varias, `a ${B} c`. Lo que no existe es un texto vacío.
    pub fn eval(&self, text: &str) -> Variant {
        if !text.contains("${") {
            return self.get(text).unwrap_or_else(|| Variant::from(""));
        }
        if let Some(name) = whole_reference(text) {
            return self.get(name).unwrap_or_else(|| Variant::from(""));
        }
        let mut out = String::new();
        let mut rest = text;
        while let Some(start) = rest.find("${") {
            let after = &rest[start + 2..];
            let Some(end) = after.find('}').filter(|end| *end > 0) else {
                break;
            };
            out.push_str(&rest[..start]);
            out.push_str(&self.text(&after[..end]));
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        Variant::String(out)
    }

    fn levels(&self) -> impl Iterator<Item = &Level> {
        std::iter::successors(self.0.as_deref(), |level| level.outer.0.as_deref())
    }

    /// Las instancias de subflujo, sin la pestaña.
    fn subflows(&self) -> impl Iterator<Item = &Level> {
        self.levels().filter(|level| !level.tab)
    }

    /// Los flujos que contienen a este subflujo, de dentro afuera.
    pub(crate) fn outer_flows(&self) -> impl Iterator<Item = &str> {
        self.subflows().map(|level| level.z.as_str())
    }

    /// Por dónde se llega a los nodos de este subflujo: pestaña e instancias.
    pub(crate) fn path(&self) -> Option<&str> {
        self.subflows().next().map(|level| level.path.as_str())
    }

    /// La instancia que está dibujada en una pestaña: la de más afuera.
    pub(crate) fn drawn_instance(&self) -> Option<&str> {
        self.subflows().last().map(|level| level.id.as_str())
    }

    /// Dónde están los nodos de este subflujo, para un mensaje de error.
    pub(crate) fn describe(&self) -> String {
        self.subflows()
            .map(|level| {
                format!(
                    " del subflujo «{}», en «{}» (id {})",
                    level.template,
                    level.label(),
                    level.id
                )
            })
            .collect()
    }
}

/// El nombre, si el texto entero es `${NOMBRE}`.
fn whole_reference(text: &str) -> Option<&str> {
    let name = text.strip_prefix("${")?.strip_suffix('}')?;
    (!name.is_empty() && !name.contains(['}', ' '])).then_some(name)
}

/// Sustituye los textos que son enteros una variable, `${NOMBRE}` o `$(NOMBRE)`,
/// por su valor. Si la variable no existe, se quedan como están.
fn substitute(value: &mut Value, env: &Env) {
    match value {
        Value::String(text) => {
            let name = whole_reference(text).or_else(|| {
                let name = text.strip_prefix("$(")?.strip_suffix(')')?;
                (!name.is_empty() && !name.contains(char::is_whitespace)).then_some(name)
            });
            if let Some(found) = name.and_then(|name| env.get(name)) {
                *value = found.to_json();
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| substitute(item, env)),
        Value::Object(map) => map.values_mut().for_each(|item| substitute(item, env)),
        _ => {}
    }
}

/// La plantilla de un subflujo.
struct Template<'a> {
    def: &'a NodeConfig,
    nodes: Vec<&'a NodeConfig>,
}

/// Los flujos tal como se ejecutan: con las copias de los subflujos, sin las
/// plantillas y con `${NOMBRE}` sustituido. Un subflujo sin usar desaparece.
pub(crate) fn expand(flow: &Flow) -> Result<Flow> {
    let mut templates: HashMap<&str, Template> = flow
        .nodes
        .iter()
        .filter(|n| n.kind == "subflow")
        .map(|def| {
            let nodes = Vec::new();
            (def.id.as_str(), Template { def, nodes })
        })
        .collect();
    let mut top = Vec::new();
    for node in &flow.nodes {
        match node.z.as_deref().and_then(|z| templates.get_mut(z)) {
            Some(template) if node.kind != "subflow" => template.nodes.push(node),
            _ if node.kind == "subflow" => {}
            _ => top.push(node),
        }
    }
    let off: HashSet<&str> = top
        .iter()
        .filter(|n| n.kind == "tab" && n.props.get("disabled") == Some(&Value::Bool(true)))
        .map(|n| n.id.as_str())
        .collect();

    let mut tabs: HashMap<&str, Env> = HashMap::new();
    for tab in &flow.nodes {
        if tab.kind == "tab" && !off.contains(tab.id.as_str()) {
            tabs.insert(&tab.id, tab_env(tab).with_context(|| NodeFailure::of(tab))?);
        }
    }

    let mut expansion = Expansion {
        templates: &templates,
        open: Vec::new(),
        nodes: Vec::new(),
    };
    for node in top {
        let z = node.z.as_deref().unwrap_or_default();
        if off.contains(z) {
            expansion.nodes.push(node.clone());
        } else {
            let mut node = node.clone();
            if let Some(env) = tabs.get(z) {
                node.env = env.clone();
            }
            expansion.add(node, z)?;
        }
    }
    let mut nodes = expansion.nodes;
    for node in &mut nodes {
        if STRUCTURAL.contains(&node.kind.as_str()) || node.role != Role::Plain {
            continue;
        }
        let mut name = Value::String(std::mem::take(&mut node.name));
        substitute(&mut name, &node.env);
        node.name = to_js_string(&Variant::from(name));
        for value in node.props.values_mut() {
            substitute(value, &node.env);
        }
    }
    Ok(Flow::linked(nodes))
}

/// Lo que ven los nodos de una pestaña.
fn tab_env(tab: &NodeConfig) -> Result<Env> {
    let label = tab.props.get("label").and_then(Value::as_str).unwrap_or_default();
    let owner = Owner { tab: true, id: &tab.id, name: label };
    let vars = variables(&[tab], owner, &Env::default())?;
    Ok(Env(Some(Arc::new(Level {
        tab: true,
        id: tab.id.clone(),
        name: label.to_string(),
        z: String::new(),
        path: tab.id.clone(),
        template: String::new(),
        vars,
        outer: Env::default(),
    }))))
}

struct Expansion<'a> {
    templates: &'a HashMap<&'a str, Template<'a>>,
    /// Las plantillas dentro de las que se está, para no dar vueltas.
    open: Vec<&'a str>,
    nodes: Vec<NodeConfig>,
}

impl<'a> Expansion<'a> {
    /// Añade un nodo y, si es una instancia, todo lo que lleva dentro. `path`
    /// es por dónde se llega al flujo en el que está.
    fn add(&mut self, node: NodeConfig, path: &str) -> Result<()> {
        let template = node.kind.strip_prefix("subflow:");
        let template = template.and_then(|id| self.templates.get_key_value(id));
        match template {
            Some((id, template)) if !node.d => self.instantiate(id, template, node, path),
            _ => {
                self.nodes.push(node);
                Ok(())
            }
        }
    }

    fn instantiate(
        &mut self,
        template_id: &'a str,
        template: &'a Template<'a>,
        mut instance: NodeConfig,
        path: &str,
    ) -> Result<()> {
        let def = template.def;
        if self.open.contains(&template_id) {
            return Err(anyhow!(
                "el subflujo «{}» se contiene a sí mismo",
                def.label()
            ))
            .context(NodeFailure::of(&instance));
        }
        if self.nodes.len() + template.nodes.len() > MAX_NODES {
            return Err(anyhow!("los subflujos suman más de {MAX_NODES} nodos"))
                .context(NodeFailure::of(&instance));
        }

        let alias = instance.alias.as_deref().unwrap_or(&instance.id);
        let mut level = Level {
            tab: false,
            id: instance.id.clone(),
            name: instance.name.clone(),
            z: instance.z.clone().unwrap_or_default(),
            path: format!("{path}/{alias}"),
            template: def.label(),
            vars: HashMap::new(),
            outer: instance.env.clone(),
        };
        let owner = Owner { tab: false, id: &instance.id, name: &instance.name };
        level.vars = variables(&[def, &instance], owner, &level.outer)
            .with_context(|| NodeFailure::of(&instance))?;
        let path = level.path.clone();
        let env = Env(Some(Arc::new(level)));

        let ids: HashMap<&str, String> = template
            .nodes
            .iter()
            .map(|node| (node.id.as_str(), format!("{}-{}", instance.id, node.id)))
            .collect();
        let mut inside: Vec<NodeConfig> = template
            .nodes
            .iter()
            .map(|node| {
                let mut copy = (*node).clone();
                copy.id = ids[node.id.as_str()].clone();
                copy.alias = Some(node.id.clone());
                copy.z = Some(instance.id.clone());
                copy.env = env.clone();
                for port in &mut copy.wires {
                    *port = port
                        .iter()
                        .filter_map(|to| ids.get(to.as_str()).cloned())
                        .collect();
                }
                remap(&mut copy.props, &ids);
                copy
            })
            .collect();

        // La salida de cada puerto de la plantilla, a lo que la instancia
        // tenga conectado en él; la de estado, al nodo que lo publica.
        let outside = std::mem::take(&mut instance.wires);
        let entry = ports(def, "in").into_iter().next().unwrap_or_default();
        let entry = entry.iter().filter_map(|(id, _)| ids.get(*id).cloned());
        instance.wires = vec![entry.collect()];
        instance.role = Role::Instance;

        let status = def.props.get("status").filter(|s| s.is_object());
        let status_id = format!("{}:status", instance.id);
        let by_id: HashMap<String, usize> = inside
            .iter()
            .enumerate()
            .map(|(i, node)| (node.id.clone(), i))
            .collect();
        let mut connect = |(id, port): (&str, usize), targets: &[String]| {
            let wires = if id == def.id {
                &mut instance.wires
            } else {
                match ids.get(id).and_then(|id| by_id.get(id)) {
                    Some(i) => &mut inside[*i].wires,
                    None => return,
                }
            };
            // Un puerto disparatado no es motivo para reservar memoria.
            if port >= MAX_NODES {
                return;
            }
            if wires.len() <= port {
                wires.resize(port + 1, Vec::new());
            }
            wires[port].extend_from_slice(targets);
        };
        for (output, sources) in ports(def, "out").into_iter().enumerate() {
            let targets = outside.get(output).map(Vec::as_slice).unwrap_or_default();
            for source in sources {
                connect(source, targets);
            }
        }
        if let Some(status) = status {
            for source in wired(status) {
                connect(source, std::slice::from_ref(&status_id));
            }
            let mut node = instance.clone();
            node.id = status_id;
            node.wires = Vec::new();
            node.role = Role::InstanceStatus;
            self.nodes.push(node);
        }

        self.nodes.push(instance);
        self.open.push(template_id);
        for node in inside {
            self.add(node, &path)?;
        }
        self.open.pop();
        Ok(())
    }
}

/// Lo conectado a cada entrada o salida de la plantilla (`in` u `out`).
fn ports<'a>(def: &'a NodeConfig, side: &str) -> Vec<Vec<(&'a str, usize)>> {
    let ports = def.props.get(side).and_then(Value::as_array);
    ports.into_iter().flatten().map(wired).collect()
}

/// Los extremos `{"id", "port"}` de una entrada o una salida.
fn wired(port: &Value) -> Vec<(&str, usize)> {
    let wires = port.get("wires").and_then(Value::as_array);
    wires
        .into_iter()
        .flatten()
        .filter_map(|wire| {
            let port = wire.get("port").and_then(Value::as_u64).unwrap_or(0);
            Some((wire.get("id")?.as_str()?, usize::try_from(port).ok()?))
        })
        .collect()
}

/// Cambia las referencias a otros nodos de la plantilla por sus copias: un
/// campo que es un id (un nodo de configuración, el grupo) y las listas de los
/// nodos que escuchan a otros y de los enlaces.
fn remap(props: &mut Map<String, Value>, ids: &HashMap<&str, String>) {
    let swap = |value: &mut Value| {
        if let Some(id) = value.as_str().and_then(|id| ids.get(id)) {
            *value = Value::String(id.clone());
        }
    };
    for (name, value) in props {
        match value {
            Value::Array(items) if name == "scope" || name == "links" => {
                items.iter_mut().for_each(swap);
            }
            other => swap(other),
        }
    }
}

/// El valor de una variable `cred` de una pestaña. Está en `credentials`; en
/// `value` solo si se ha escrito a mano. Vacío es que no hay.
fn credential(tab: &NodeConfig, name: &str, value: &Value) -> Option<Variant> {
    let saved = tab.props.get("credentials").and_then(|all| all.get(name));
    [saved, Some(value)]
        .into_iter()
        .flatten()
        .filter(|value| !value.is_null())
        .map(|value| Variant::from(value.clone()))
        .find(|value| !to_js_string(value).trim().is_empty())
}

/// Las variables que declaran `sources`, donde las últimas cambian a las
/// primeras: las de una pestaña, o las de la plantilla y las de su instancia.
/// Se leen en el flujo que contiene a la instancia.
fn variables(
    sources: &[&NodeConfig],
    owner: Owner,
    outer: &Env,
) -> Result<HashMap<String, Variant>> {
    let place = if owner.tab { "de la pestaña" } else { "del subflujo" };
    let mut declared: Vec<(&str, &str, &Value)> = Vec::new();
    for source in sources {
        let list = source.props.get("env").and_then(Value::as_array);
        for var in list.into_iter().flatten() {
            let Some(name) = var.get("name").and_then(Value::as_str) else {
                continue;
            };
            let kind = var.get("type").and_then(Value::as_str).unwrap_or("str");
            let value = var.get("value").unwrap_or(&Value::Null);
            declared.retain(|(known, ..)| *known != name);
            declared.push((name, kind, value));
        }
    }

    // Estos valores no dependen de ningún mensaje ni del contexto.
    let nowhere = Scopes::new(&Arc::new(ContextStores::default()), "", "");
    let mut vars = HashMap::new();
    for (name, kind, value) in declared.iter().filter(|(_, kind, _)| *kind != "env") {
        let found = match *kind {
            // Sin valor, como si no estuviera: se busca más afuera, y así la
            // clave puede llegar en una variable del proceso.
            "cred" if owner.tab => match credential(sources[0], name, value) {
                Some(value) => value,
                None => continue,
            },
            "str" | "num" | "bool" | "json" | "bin" | "date" => TypedValue::parse(value, kind)
                .and_then(|value| value.eval(&Msg::new(), &nowhere))
                .with_context(|| format!("variable «{name}» {place}"))?,
            kind if owner.tab || UNSUPPORTED_TYPES.contains(&kind) => {
                bail!(
                    "la variable «{name}» {place} es de tipo «{kind}», que no está soportado todavía"
                )
            }
            // Un nodo de configuración (`conf-type`, `ui-group`…): su id, o la
            // variable del subflujo de fuera que lo lleva.
            _ => {
                let text = value.as_str().unwrap_or_default();
                match whole_reference(text) {
                    Some(name) => outer.get(name).unwrap_or(Variant::Null),
                    None => Variant::from(text),
                }
            }
        };
        vars.insert((*name).to_string(), found);
    }
    // Las que copian otra van al final. Una que se nombra a sí misma es la de fuera.
    for (name, _, value) in declared.iter().filter(|(_, kind, _)| *kind == "env") {
        let text = value.as_str().unwrap_or_default();
        let found = match vars.get(text) {
            Some(known) if text != *name => known.clone(),
            _ => {
                let level = Level {
                    tab: owner.tab,
                    id: owner.id.to_string(),
                    name: owner.name.to_string(),
                    z: String::new(),
                    path: String::new(),
                    template: String::new(),
                    vars: if text == *name {
                        HashMap::new()
                    } else {
                        vars.clone()
                    },
                    outer: outer.clone(),
                };
                Env(Some(Arc::new(level))).eval(text)
            }
        };
        vars.insert((*name).to_string(), found);
    }
    Ok(vars)
}
