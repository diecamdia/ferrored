//! Nodos que escuchan a otros nodos en vez de recibir por cable: `catch`
//! (errores), `status` (cambios de estado) y `complete` (mensajes terminados).
//!
//! Aquí solo se decide quién escucha a quién, al desplegar. El envío lo hace
//! el runtime; los nodos en sí se limitan a reenviar lo que reciben.

use std::collections::HashMap;

use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::flow::{Flow, NodeConfig};
use crate::msg::Msg;
use crate::runtime::NodeFailure;
use crate::subflow::Role;

/// Los nodos que escuchan a un nodo concreto.
#[derive(Clone, Default)]
pub(crate) struct Listeners {
    /// Ordenados: primero los normales y al final los de «solo no capturados».
    pub catch: Vec<Catcher>,
    pub status: Vec<mpsc::Sender<Msg>>,
    pub complete: Vec<mpsc::Sender<Msg>>,
}

#[derive(Clone)]
pub(crate) struct Catcher {
    pub tx: mpsc::Sender<Msg>,
    /// Solo recibe los errores que ningún otro `catch` ha recogido.
    pub uncaught: bool,
}

/// A qué nodos escucha un `catch`, `status` o `complete`.
enum Scope {
    /// Todos los de su pestaña o, dentro de un subflujo, los de su instancia.
    Flow,
    /// Los de su mismo grupo, incluidos los grupos anidados.
    Group,
    Nodes(Vec<String>),
}

/// Un nodo que escucha, con su entrada.
struct Listener<'a> {
    cfg: &'a NodeConfig,
    tx: &'a mpsc::Sender<Msg>,
    scope: Scope,
}

fn scope_of(listener: &NodeConfig) -> Result<Scope> {
    match listener.props.get("scope") {
        // Un `complete` sin nodos elegidos no escucha a ninguno.
        None | Some(Value::Null) if listener.kind == "complete" => Ok(Scope::Nodes(Vec::new())),
        None | Some(Value::Null) => Ok(Scope::Flow),
        Some(Value::String(s)) if s == "group" => Ok(Scope::Group),
        Some(Value::Array(ids)) => ids
            .iter()
            .map(|id| id.as_str().map(str::to_string))
            .collect::<Option<_>>()
            .map(Scope::Nodes)
            .ok_or_else(|| anyhow!("la lista de nodos a escuchar debe contener ids")),
        Some(other) => bail!("ámbito no válido: {other}"),
    }
}

fn group_of(node: &NodeConfig) -> Option<&str> {
    node.props.get("g").and_then(Value::as_str)
}

/// Los que escuchan, por la pestaña o la instancia de subflujo en la que están.
type ByFlow<'a> = HashMap<Option<&'a str>, Vec<Listener<'a>>>;

/// Los de tipo `kind` que escuchan a `target` en su mismo flujo.
fn find_in<'a>(
    by_flow: &'a ByFlow<'a>,
    inside: &dyn Fn(&NodeConfig, &str) -> bool,
    kind: &str,
    target: &'a NodeConfig,
) -> Vec<&'a Listener<'a>> {
    let candidates = by_flow.get(&target.z.as_deref()).into_iter().flatten();
    candidates
        .filter(|listener| {
            listener.cfg.kind == kind
                && listener.cfg.id != target.id
                && match &listener.scope {
                    Scope::Nodes(ids) => ids.contains(&target.id),
                    Scope::Flow => true,
                    Scope::Group => group_of(listener.cfg).is_some_and(|g| inside(target, g)),
                }
        })
        .collect()
}

/// Calcula, para cada nodo en marcha, quién le escucha.
pub(crate) fn resolve(
    flow: &Flow,
    running: &[&NodeConfig],
    inputs: &HashMap<String, mpsc::Sender<Msg>>,
) -> Result<HashMap<String, Listeners>> {
    let parents: HashMap<&str, Option<&str>> = flow
        .nodes
        .iter()
        .filter(|n| n.kind == "group")
        .map(|n| (n.id.as_str(), group_of(n)))
        .collect();
    let inside = |node: &NodeConfig, group: &str| {
        let mut current = group_of(node);
        // El tope evita dar vueltas si los grupos formaran un ciclo.
        for _ in 0..=parents.len() {
            match current {
                Some(g) if g == group => return true,
                Some(g) => current = parents.get(g).copied().flatten(),
                None => return false,
            }
        }
        false
    };

    let mut by_flow = ByFlow::new();
    for cfg in running {
        if !matches!(cfg.kind.as_str(), "catch" | "status" | "complete") {
            continue;
        }
        let Some(tx) = inputs.get(&cfg.id) else {
            continue;
        };
        let scope = scope_of(cfg).with_context(|| NodeFailure::of(cfg))?;
        by_flow.entry(cfg.z.as_deref()).or_default().push(Listener { cfg, tx, scope });
    }
    // Las instancias de subflujo en marcha y si su plantilla tiene salida de estado.
    let mut instances: HashMap<&str, (&NodeConfig, bool)> = HashMap::new();
    for node in running.iter().filter(|node| node.role != Role::Plain) {
        let id = node.id.strip_suffix(":status").filter(|_| node.role == Role::InstanceStatus);
        let entry = instances.entry(id.unwrap_or(&node.id)).or_insert((node, false));
        match node.role {
            Role::InstanceStatus => entry.1 = true,
            _ => entry.0 = node,
        }
    }
    // Lo que nadie recoge dentro de un subflujo sube al flujo que contiene la
    // instancia, como si fuera de ella. Un estado no, si la plantilla tiene
    // salida de estado: entonces es ella quien dice cuál es el de la instancia.
    let find_up = |kind: &str, target| {
        let mut found = find_in(&by_flow, &inside, kind, target);
        let mut z = target.z.as_deref();
        while found.is_empty()
            && let Some((instance, has_status)) = z.and_then(|z| instances.get(z))
            && !(kind == "status" && *has_status)
        {
            found = find_in(&by_flow, &inside, kind, instance);
            z = instance.z.as_deref();
        }
        found
    };

    let mut listeners: HashMap<String, Listeners> = HashMap::new();
    for target in running.iter().filter(|node| node.role != Role::InstanceStatus) {
        let mut entry = Listeners::default();
        for listener in find_up("catch", target) {
            let uncaught = listener.cfg.props.get("uncaught") == Some(&Value::Bool(true));
            entry.catch.push(Catcher { tx: listener.tx.clone(), uncaught });
        }
        entry.catch.sort_by_key(|catcher| catcher.uncaught);
        entry.status = find_up("status", target).iter().map(|l| l.tx.clone()).collect();
        // Como en Node-RED, una instancia de subflujo no termina mensajes.
        if target.role == Role::Plain {
            entry.complete = find_in(&by_flow, &inside, "complete", target).iter().map(|l| l.tx.clone()).collect();
        }
        if !(entry.catch.is_empty() && entry.status.is_empty() && entry.complete.is_empty()) {
            listeners.insert(target.id.clone(), entry);
        }
    }
    Ok(listeners)
}
