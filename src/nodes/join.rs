//! `join`: junta una secuencia de mensajes en uno solo, como el nodo del
//! núcleo de Node-RED. En modo automático vuelve a montar lo que partió un
//! `split` (u otro nodo que rellene `msg.parts`); en modo manual construye
//! una cadena, unos bytes, un array o un objeto con una propiedad (o el
//! mensaje entero) de cada mensaje, y lo envía al llegar a un número de
//! mensajes, al pasar un tiempo o al recibir `msg.complete`. En modo
//! «reduce» aplica una expresión JSONata a cada mensaje de una secuencia
//! para reducirla a un solo valor.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use tracing::warn;

use super::sort::sorted;
use super::split::{parse_byte_array, unescape};
use crate::context::Scopes;
use crate::flow::NodeConfig;
use crate::jsonata::Expr;
use crate::lenient;
use crate::msg::{Msg, parse_path};
use crate::runtime::{Node, NodeContext};
use crate::value::{TypedValue, to_js_string, to_number};
use crate::variant::{Object, Variant};

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    mode: String,
    #[serde(default)]
    build: String,
    #[serde(default)]
    property: String,
    #[serde(default, rename = "propertyType")]
    property_type: String,
    #[serde(default)]
    key: String,
    #[serde(default)]
    joiner: Value,
    #[serde(default, rename = "joinerType")]
    joiner_type: String,
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    useparts: Option<bool>,
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    accumulate: Option<bool>,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    timeout: Option<f64>,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    count: Option<f64>,
    #[serde(
        default,
        rename = "reduceRight",
        deserialize_with = "lenient::opt_bool"
    )]
    reduce_right: Option<bool>,
    #[serde(default, rename = "reduceExp")]
    reduce_exp: String,
    #[serde(default, rename = "reduceInit")]
    reduce_init: Value,
    #[serde(default, rename = "reduceInitType")]
    reduce_init_type: String,
    #[serde(default, rename = "reduceFixup")]
    reduce_fixup: String,
}

/// Qué se construye con las partes de una secuencia.
#[derive(Clone, Copy, PartialEq)]
enum Build {
    String,
    Buffer,
    Array,
    Object,
    Merged,
    /// Un `msg.parts.type` desconocido: las partes salen en un array.
    Other,
}

impl Build {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "string" => Build::String,
            "buffer" => Build::Buffer,
            "array" => Build::Array,
            "object" => Build::Object,
            "merged" => Build::Merged,
            _ => return None,
        })
    }
}

/// La configuración del modo manual.
struct Manual {
    build: Build,
    /// La propiedad que se junta; `None` si es el mensaje entero.
    property: Option<String>,
    /// La propiedad cuyo valor da la clave, al construir un objeto.
    key: String,
    /// Lo que se pone entre las partes de una cadena o de unos bytes.
    joiner: Variant,
    /// El número de partes; `None` si se deja vacío (entonces manda `msg.parts.count`).
    count: Option<f64>,
    timeout: Option<Duration>,
    accumulate: bool,
    useparts: bool,
}

/// `None` es el modo automático.
type Settings = Option<Manual>;

/// Una secuencia que se está juntando.
struct Group {
    build: Build,
    /// Las partes, en su posición (`None` es un hueco).
    items: Vec<Option<Variant>>,
    /// Lo construido hasta ahora, si es un objeto.
    object: Object,
    current: usize,
    target: f64,
    join_char: Option<Variant>,
    array_len: f64,
    /// El mensaje que saldrá: la mezcla de los que han ido llegando.
    msg: Object,
    /// Dónde se escribe el resultado.
    prop: String,
    /// El temporizador vigente, si hay alguno.
    timer: Option<u64>,
}

#[derive(Default)]
struct State {
    groups: HashMap<String, Group>,
    timers: u64,
}

struct Join {
    settings: Arc<Settings>,
    state: Arc<Mutex<State>>,
    /// El modo «reduce», si es el del nodo.
    reduce: Option<Reduce>,
}

/// El valor inicial del acumulador en modo «reduce».
enum Init {
    Value(TypedValue),
    Jsonata(Expr),
}

/// La configuración y el estado del modo «reduce».
struct Reduce {
    /// La expresión que se aplica a cada mensaje (`$A`, `$I`, `$N`).
    exp: Expr,
    /// La expresión que se aplica al resultado final (`$A`, `$N`), si hay.
    fixup: Option<Expr>,
    init: Init,
    /// Recorrer la secuencia de la última parte a la primera.
    right: bool,
    /// Las secuencias pendientes, por `msg.parts.id`.
    groups: HashMap<String, ReduceGroup>,
}

struct ReduceGroup {
    /// El número de partes, en cuanto un mensaje trae `msg.parts.count`.
    count: Option<Variant>,
    msgs: Vec<Msg>,
}

/// Construye el nodo `join` a partir de su configuración de flows.json.
pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let mut reduce = None;
    let settings = match c.mode.as_str() {
        "" | "auto" => None,
        "custom" => Some(manual(c)?),
        "reduce" => {
            reduce = Some(reduce_config(c)?);
            None
        }
        other => bail!("modo de join no soportado todavía: «{other}»"),
    };
    Ok(Box::new(Join {
        settings: Arc::new(settings),
        state: Arc::default(),
        reduce,
    }))
}

/// Valida las expresiones del modo «reduce» al desplegar.
fn reduce_config(c: Config) -> Result<Reduce> {
    if c.reduce_exp.trim().is_empty() {
        bail!("falta la expresión de reducción (modo «reduce»)");
    }
    let exp = Expr::compile(&c.reduce_exp).context("expresión de reducción")?;
    let fixup = match c.reduce_fixup.trim() {
        "" => None,
        _ => Some(Expr::compile(&c.reduce_fixup).context("expresión de ajuste final")?),
    };
    let init = match c.reduce_init_type.as_str() {
        "jsonata" => {
            let text = match &c.reduce_init {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            Init::Jsonata(Expr::compile(&text).context("valor inicial")?)
        }
        // Sin tipo, Node-RED deja el valor tal cual: una cadena.
        "" => Init::Value(TypedValue::parse(&c.reduce_init, "str")?),
        kind => Init::Value(TypedValue::parse(&c.reduce_init, kind).context("valor inicial")?),
    };
    Ok(Reduce {
        exp,
        fixup,
        init,
        right: c.reduce_right.unwrap_or(false),
        groups: HashMap::new(),
    })
}

impl Reduce {
    /// Guarda un mensaje de una secuencia; al llegar la última parte, la
    /// reduce y devuelve el mensaje que hay que enviar. Un mensaje sin
    /// `msg.parts` pasa tal cual.
    fn process(&mut self, msg: Msg, scopes: &Scopes) -> Result<Option<Msg>> {
        let Some(parts) = msg.get("parts").cloned() else {
            return Ok(Some(msg));
        };
        // Como una clave de objeto en JS: sin id, «undefined».
        let id = parts
            .get("id")
            .map_or_else(|| "undefined".to_string(), to_js_string);
        let group = self.groups.entry(id.clone()).or_insert(ReduceGroup {
            count: None,
            msgs: Vec::new(),
        });
        if group.count.is_none()
            && let Some(count) = parts.get("count")
        {
            group.count = Some(count.clone());
        }
        group.msgs.push(msg);
        // Como el `===` de Node-RED: la cuenta tiene que ser un número.
        let complete = match &group.count {
            Some(Variant::Number(n)) => n.as_f64() == Some(group.msgs.len() as f64),
            _ => false,
        };
        if !complete {
            return Ok(None);
        }
        let group = self
            .groups
            .remove(&id)
            .ok_or_else(|| anyhow!("la secuencia «{id}» desapareció"))?;
        self.reduce(group, scopes).map(Some)
    }

    fn reduce(&self, group: ReduceGroup, scopes: &Scopes) -> Result<Msg> {
        let mut accum = self.initial(scopes)?;
        let count = group.count.as_ref().map(Variant::to_json);
        let keyed = group
            .msgs
            .into_iter()
            .map(|msg| (msg.get("parts.index").map_or(f64::NAN, to_number), msg))
            .collect();
        // Un índice que falta o no es un número cuenta como igual a todos, así
        // que no es un orden total.
        let msgs = sorted(keyed, self.right, |a: &f64, b| {
            a.partial_cmp(b).unwrap_or(Ordering::Equal)
        });
        let mut last = None;
        for msg in msgs {
            let input = Variant::Object(msg.as_object().clone()).to_json();
            let i = msg.get("parts.index").map(Variant::to_json);
            let vars = vars(&[
                ("A", accum.as_ref()),
                ("I", i.as_ref()),
                ("N", count.as_ref()),
            ]);
            accum = self.exp.eval(&input, &vars, scopes)?;
            last = Some(msg);
        }
        if let Some(fixup) = &self.fixup {
            let vars = vars(&[("A", accum.as_ref()), ("N", count.as_ref())]);
            accum = fixup.eval(&Value::Object(Default::default()), &vars, scopes)?;
        }
        let mut out = last.ok_or_else(|| anyhow!("secuencia vacía"))?;
        match accum {
            Some(value) => out.set("payload", Variant::from(value))?,
            // `undefined` en Node-RED: el mensaje sale sin `payload`.
            None => {
                out.remove("payload");
            }
        }
        Ok(out)
    }

    /// El valor inicial del acumulador; `None` es `undefined`.
    fn initial(&self, scopes: &Scopes) -> Result<Option<Value>> {
        Ok(match &self.init {
            Init::Jsonata(exp) => exp.eval(&Value::Object(Default::default()), &[], scopes)?,
            // Se evalúa con un mensaje vacío: sus propiedades no existen.
            Init::Value(TypedValue::MsgProp(_)) => None,
            Init::Value(TypedValue::Context(scope, key)) => key
                .context(scopes, *scope)?
                .get(&key.path)
                .map(|v| v.to_json()),
            Init::Value(value) => Some(value.eval(&Msg::new(), scopes)?.to_json()),
        })
    }
}

/// Las variables con valor; las que no tienen se quedan en `undefined`.
fn vars<'a>(list: &[(&'a str, Option<&'a Value>)]) -> Vec<(&'a str, &'a Value)> {
    list.iter()
        .filter_map(|(name, value)| value.map(|v| (*name, v)))
        .collect()
}

fn manual(c: Config) -> Result<Manual> {
    let build = match c.build.as_str() {
        "" => Build::Array,
        other => Build::parse(other)
            .ok_or_else(|| anyhow!("tipo de resultado no soportado todavía: «{other}»"))?,
    };
    let property = match c.property_type.as_str() {
        "" | "msg" => {
            let property = if c.property.is_empty() {
                "payload".to_string()
            } else {
                c.property
            };
            parse_path(&property).context("propiedad que se junta")?;
            Some(property)
        }
        "full" => None,
        other => bail!("tipo de propiedad no soportado todavía: «{other}»"),
    };
    let key = if c.key.is_empty() {
        "topic".to_string()
    } else {
        c.key
    };
    if build == Build::Object {
        parse_path(&key).context("propiedad de la clave")?;
    }
    let joiner_text = match &c.joiner {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    let joiner = match c.joiner_type.as_str() {
        "" | "str" => Variant::String(unescape(&joiner_text)),
        "bin" => Variant::bytes(
            parse_byte_array(&joiner_text)
                .with_context(|| format!("separador binario no válido: «{joiner_text}»"))?,
        ),
        other => bail!("tipo de separador no soportado todavía: «{other}»"),
    };
    let timeout = match c.timeout {
        Some(secs) if secs > 0.0 => Some(
            Duration::try_from_secs_f64(secs)
                .with_context(|| format!("tiempo de espera no válido: {secs} s"))?,
        ),
        _ => None,
    };
    Ok(Manual {
        build,
        property,
        key,
        joiner,
        count: c.count,
        timeout,
        accumulate: c.accumulate.unwrap_or(false),
        useparts: c.useparts.unwrap_or(true),
    })
}

/// Un número de JS que cuenta como verdadero (ni 0 ni NaN).
fn truthy(n: f64) -> bool {
    n != 0.0 && !n.is_nan()
}

/// Los bytes de un valor, como `Buffer.from(valor)`.
fn to_bytes(value: &Variant) -> Vec<u8> {
    match value {
        Variant::Bytes(bytes) => bytes.to_vec(),
        Variant::String(text) => text.as_bytes().to_vec(),
        Variant::Array(items) => items
            .iter()
            .map(|item| {
                let n = to_number(item);
                // Como en un Buffer, cada número se queda en sus 8 bits bajos.
                if n.is_finite() {
                    (n.trunc() as i64) as u8
                } else {
                    0
                }
            })
            .collect(),
        Variant::Null => Vec::new(),
        other => to_js_string(other).into_bytes(),
    }
}

/// Un valor como texto, como lo pone `Array.prototype.join` de JS.
fn to_text(value: Option<&Variant>) -> String {
    match value {
        None | Some(Variant::Null) => String::new(),
        Some(other) => to_js_string(other),
    }
}

impl Group {
    /// El valor construido con las partes recibidas.
    fn result(&self) -> Variant {
        match self.build {
            Build::Object | Build::Merged => Variant::Object(self.object.clone()),
            Build::String => {
                let joiner = match &self.join_char {
                    // Los bytes de un separador binario, como texto.
                    Some(ch @ (Variant::Array(_) | Variant::Bytes(_))) => {
                        String::from_utf8_lossy(&to_bytes(ch)).into_owned()
                    }
                    other => to_text(other.as_ref()),
                };
                let texts: Vec<String> = self.items.iter().map(|i| to_text(i.as_ref())).collect();
                Variant::String(texts.join(&joiner))
            }
            Build::Buffer => {
                let joiner = self.join_char.as_ref().map(to_bytes);
                let mut data = Vec::new();
                for (i, item) in self.items.iter().enumerate() {
                    if i > 0
                        && let Some(joiner) = &joiner
                    {
                        data.extend_from_slice(joiner);
                    }
                    if let Some(item) = item {
                        data.extend_from_slice(&to_bytes(item));
                    }
                }
                Variant::bytes(data)
            }
            Build::Array if self.array_len > 1.0 => {
                // Los trozos de varios elementos se aplanan un nivel.
                let mut flat = Vec::new();
                for item in &self.items {
                    match item {
                        Some(Variant::Array(inner)) => flat.extend(inner.iter().cloned()),
                        other => flat.push(other.clone().unwrap_or(Variant::Null)),
                    }
                }
                Variant::Array(flat)
            }
            Build::Array | Build::Other => Variant::Array(
                self.items
                    .iter()
                    .map(|i| i.clone().unwrap_or(Variant::Null))
                    .collect(),
            ),
        }
    }
}

/// Termina una secuencia y devuelve el mensaje que hay que enviar. Con
/// «acumular», el grupo sigue vivo (sin mensaje ni temporizador) y cada
/// mensaje siguiente vuelve a enviarlo todo.
fn complete(state: &mut State, settings: &Settings, part_id: &str) -> Result<Option<Msg>> {
    let Some(group) = state.groups.get_mut(part_id) else {
        return Ok(None);
    };
    group.timer = None;
    let accumulate = settings.as_ref().is_some_and(|m| m.accumulate);
    let mut out = std::mem::take(&mut group.msg);
    let value = group.result();
    let prop = group.prop.clone();
    if !accumulate || out.contains_key("complete") {
        state.groups.remove(part_id);
    }
    // Se devuelven los `parts` de la secuencia de fuera, si la había.
    match out.shift_remove("parts") {
        Some(Variant::Object(mut parts)) if parts.contains_key("parts") => {
            if let Some(outer) = parts.shift_remove("parts") {
                out.insert("parts".into(), outer);
            }
        }
        _ => {}
    }
    out.shift_remove("complete");
    let mut msg = Msg::from_object(out);
    msg.set(&prop, value)?;
    Ok(Some(msg))
}

impl Join {
    /// Arranca el temporizador de una secuencia, si el nodo tiene tiempo límite.
    fn arm_timer(&self, state: &mut State, part_id: &str, ctx: &NodeContext) {
        let Some(group) = state.groups.get_mut(part_id) else {
            return;
        };
        let Some(wait) = (*self.settings).as_ref().and_then(|m| m.timeout) else {
            group.timer = None;
            return;
        };
        state.timers += 1;
        let id = state.timers;
        group.timer = Some(id);
        let (shared, settings, out) = (self.state.clone(), self.settings.clone(), ctx.clone());
        let part_id = part_id.to_string();
        ctx.spawn(async move {
            tokio::time::sleep(wait).await;
            let result = {
                let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
                let current = state.groups.get(&part_id).and_then(|g| g.timer);
                if current != Some(id) {
                    return;
                }
                complete(&mut state, &settings, &part_id)
            };
            match result {
                Ok(Some(msg)) => out.send(msg).await,
                Ok(None) => {}
                Err(e) => out.error(&format!("{e:#}"), None).await,
            }
        });
    }

    /// Procesa un mensaje con el estado bloqueado; devuelve lo que hay que enviar.
    fn process(&self, mut msg: Msg, ctx: &NodeContext) -> Result<Option<Msg>> {
        let settings = self.settings.as_ref();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let state = &mut *state;
        let has_parts = msg.get("parts").is_some();
        let parts_id = msg.get("parts.id").cloned();

        if settings.is_none() && parts_id.is_none() {
            if msg.get("reset").is_some() {
                state.groups.clear();
            } else {
                warn!(
                    "[{}] falta msg.parts en el mensaje: no se puede juntar en modo automático",
                    ctx.label()
                );
            }
            return Ok(None);
        }

        if let Some(manual) = settings
            && has_parts
            && !manual.useparts
        {
            match msg.get("parts.parts").cloned() {
                Some(outer) => msg.set(
                    "parts",
                    Variant::Object(Object::from_iter([("parts".to_string(), outer)])),
                )?,
                None => {
                    msg.remove("parts");
                }
            }
        }

        let mut part_id = "_".to_string();
        let build;
        let mut target;
        let join_char;
        let mut key = None;
        let mut array_len = f64::NAN;
        let mut index = f64::NAN;
        let property;
        let prop;
        match settings {
            None => {
                part_id = to_js_string(parts_id.as_ref().unwrap_or(&Variant::Null));
                build = msg
                    .get("parts.type")
                    .and_then(Variant::as_str)
                    .map_or(Build::Other, |t| Build::parse(t).unwrap_or(Build::Other));
                target = msg.get("parts.count").map_or(f64::NAN, to_number);
                join_char = msg.get("parts.ch").cloned();
                key = msg.get("parts.key").cloned();
                array_len = msg.get("parts.len").map_or(f64::NAN, to_number);
                index = msg.get("parts.index").map_or(f64::NAN, to_number);
                prop = msg
                    .get("parts.property")
                    .and_then(Variant::as_str)
                    .filter(|p| !p.is_empty())
                    .unwrap_or("payload")
                    .to_string();
                property = msg.get(&prop).cloned();
            }
            Some(manual) => {
                build = manual.build;
                target = manual.count.unwrap_or(0.0);
                join_char = Some(manual.joiner.clone());
                if manual.count.is_none() && msg.get("parts").is_some() {
                    target = msg.get("parts.count").map_or(0.0, to_number);
                    if target.is_nan() {
                        target = 0.0;
                    }
                    if let Some(id) = msg.get("parts.id") {
                        part_id = to_js_string(id);
                    }
                }
                if build == Build::Object {
                    key = msg.get(&manual.key).cloned();
                }
                match &manual.property {
                    Some(path) => {
                        prop = path.clone();
                        property = msg.get(path).cloned();
                    }
                    None => {
                        prop = "payload".to_string();
                        property = Some(Variant::Object(msg.as_object().clone()));
                    }
                }
            }
        }

        if msg.get("restartTimeout").is_some() && state.groups.contains_key(&part_id) {
            self.arm_timer(state, &part_id, ctx);
        }

        if msg.get("reset").is_some() {
            state.groups.remove(&part_id);
            return Ok(None);
        }

        let key = key
            .filter(|k| !k.is_null() && k.as_str() != Some(""))
            .map(|k| to_js_string(&k));
        if build == Build::Object && key.is_none() {
            if settings.is_none() {
                warn!(
                    "[{}] falta msg.parts.key: no se puede añadir al objeto",
                    ctx.label()
                );
            } else if let Some(done) = msg.get("complete").cloned() {
                if let Some(group) = state.groups.get_mut(&part_id) {
                    group.msg.insert("complete".into(), done);
                    return complete(state, settings, &part_id);
                }
            } else if let Some(manual) = settings {
                warn!(
                    "[{}] falta la clave msg.{}: no se puede añadir al objeto",
                    ctx.label(),
                    manual.key
                );
            }
            return Ok(None);
        }

        if !state.groups.contains_key(&part_id) {
            let group = Group {
                build,
                items: Vec::new(),
                object: Object::new(),
                current: 0,
                target,
                join_char: if matches!(build, Build::String | Build::Buffer) {
                    join_char
                } else {
                    None
                },
                array_len,
                msg: msg.as_object().clone(),
                prop: prop.clone(),
                timer: None,
            };
            state.groups.insert(part_id.clone(), group);
            self.arm_timer(state, &part_id, ctx);
        }
        let group = state
            .groups
            .get_mut(&part_id)
            .ok_or_else(|| anyhow!("la secuencia «{part_id}» desapareció"))?;

        if build == Build::Buffer
            && let Some(value) = &property
            && !matches!(
                value,
                Variant::Bytes(_) | Variant::String(_) | Variant::Array(_)
            )
        {
            bail!(
                "no se puede juntar un valor de tipo {} en unos bytes",
                js_type(value)
            );
        }

        match build {
            Build::Object => {
                if let Some(key) = key {
                    group.object.insert(key, property.unwrap_or(Variant::Null));
                }
                group.current = group.object.len();
            }
            Build::Merged => match &property {
                Some(Variant::Object(map)) => {
                    for (k, v) in map {
                        if k != "_msgid" {
                            group.object.insert(k.clone(), v.clone());
                        }
                    }
                    group.current = group.object.len();
                }
                // `null` es un objeto en JS: no aporta nada pero no se avisa.
                Some(Variant::Null) => {}
                _ => {
                    if msg.get("complete").is_none() {
                        warn!(
                            "[{}] no se pueden mezclar valores que no son objetos",
                            ctx.label()
                        );
                    }
                }
            },
            _ => {
                let slot =
                    (index >= 0.0 && index.fract() == 0.0 && index < 1e9).then_some(index as usize);
                match slot {
                    Some(slot) => {
                        if group.items.len() <= slot {
                            group.items.resize(slot + 1, None);
                        }
                        if matches!(group.items[slot], None | Some(Variant::Null)) {
                            group.current += 1;
                        }
                        group.items[slot] = property;
                    }
                    None => {
                        if let Some(value) = property {
                            group.items.push(Some(value));
                            group.current += 1;
                        }
                    }
                }
            }
        }

        // El mensaje que saldrá toma las propiedades del último que ha llegado.
        let msg = msg.into_object();
        let ends = msg.contains_key("complete");
        if let Some(Variant::Object(parts)) = msg.get("parts") {
            let count = parts.get("count").map_or(f64::NAN, to_number);
            if !truthy(group.target) {
                group.target = count;
            }
        } else if msg.contains_key("parts") && !truthy(group.target) {
            group.target = f64::NAN;
        }
        group.msg.extend(msg);
        if (group.target > 0.0 && group.current as f64 >= group.target) || ends {
            return complete(state, settings, &part_id);
        }
        Ok(None)
    }
}

/// El nombre del tipo de un valor, como `typeof` en JS.
fn js_type(value: &Variant) -> &'static str {
    match value {
        Variant::Null | Variant::Array(_) | Variant::Object(_) => "object",
        Variant::Bool(_) => "boolean",
        Variant::Number(_) => "number",
        Variant::String(_) => "string",
        Variant::Bytes(_) => "Buffer",
    }
}

#[async_trait]
impl Node for Join {
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        let out = match &mut self.reduce {
            Some(reduce) => reduce.process(msg, ctx.scopes())?,
            None => self.process(msg, ctx)?,
        };
        if let Some(out) = out {
            ctx.send(out).await;
        }
        Ok(())
    }
}
