//! `trigger`: al llegar un mensaje envía un primer valor (`op1`) y, pasado un
//! tiempo, un segundo (`op2`), por la misma salida o por una segunda. Mientras
//! espera, los mensajes que llegan se ignoran o, con `extend`, alargan la
//! espera. Con una duración de 0 espera hasta que llega un reset, y con una
//! duración negativa repite el primer valor cada ese tiempo. `msg.reset` (o
//! un payload igual al valor de `reset`) corta la espera. Con `bytopic`, cada
//! topic lleva su propia espera.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep};
use tokio_util::sync::CancellationToken;

use super::rbe::parse_float;
use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::{Msg, parse_path};
use crate::runtime::{Node, NodeContext};
use crate::value::{TypedValue, to_js_string};
use crate::variant;
use crate::variant::Variant;

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    op1: Value,
    #[serde(default)]
    op2: Value,
    #[serde(default)]
    op1type: String,
    #[serde(default)]
    op2type: String,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    duration: Option<f64>,
    #[serde(default)]
    units: String,
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    extend: Option<bool>,
    #[serde(
        default,
        rename = "overrideDelay",
        deserialize_with = "lenient::opt_bool"
    )]
    override_delay: Option<bool>,
    #[serde(default)]
    reset: Value,
    #[serde(default)]
    bytopic: String,
    #[serde(default)]
    topic: String,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    outputs: Option<f64>,
}

/// Lo que se envía en cada momento (`op1` u `op2` con su tipo).
enum Output {
    /// `nul`: nada.
    Nothing,
    /// `pay`: el payload del mensaje que disparó (en `op1`, el mensaje tal cual).
    Payload,
    /// `payl`: el último mensaje que llegó (solo en `op2`).
    Latest,
    /// Un texto con plantillas mustache (`{{payload}}`).
    Template(Vec<Part>),
    /// Cualquier otro valor con tipo (`str`, `num`, `json`, `flow`, `date`…).
    Value(TypedValue),
}

impl Output {
    fn parse(raw: &Value, kind: &str, default: &str, second: bool) -> Result<Self> {
        let mut text = match raw {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
        if text.is_empty() {
            text = default.to_string();
        }
        // Los flujos antiguos guardaban `val` y deducían el tipo del texto.
        let kind = match kind {
            "" => "str",
            "val" if text == "true" || text == "false" => "bool",
            "val" if text == "null" => "null",
            "val" => "str",
            other => other,
        };
        Ok(match kind {
            "nul" => Self::Nothing,
            "pay" => Self::Payload,
            "payl" if second => Self::Latest,
            "null" => Self::Value(TypedValue::Const(Variant::Null)),
            // Node-RED usa la marca de tiempo para cualquier texto salvo los
            // formatos `iso` y `object`.
            "date" if text != "iso" && text != "object" => Self::Value(TypedValue::Date),
            "str" if text.contains("{{") => Self::Template(parse_template(&text)?),
            _ => Self::Value(TypedValue::parse(&Value::String(text), kind)?),
        })
    }

    /// El valor que hay que enviar, calculado con el mensaje que disparó.
    fn eval(&self, msg: &Msg, ctx: &NodeContext) -> Result<Option<Variant>> {
        Ok(match self {
            Self::Nothing | Self::Latest => None,
            Self::Payload => Some(msg.get("payload").cloned().unwrap_or_default()),
            Self::Template(parts) => Some(Variant::String(render(parts, msg))),
            Self::Value(value) => Some(value.eval(msg, ctx.scopes())?),
        })
    }

    /// Si el segundo valor se vuelve a calcular al terminar la espera, como
    /// hace Node-RED con el contexto y (salvo si se alargó) con la fecha.
    fn refresh_on_fire(&self, extended: bool) -> bool {
        match self {
            Self::Value(TypedValue::Context(..)) => true,
            Self::Value(TypedValue::Date) => !extended,
            _ => false,
        }
    }
}

/// Un trozo de una plantilla mustache.
enum Part {
    Text(String),
    /// Una propiedad del mensaje; con `raw`, sin escapar como HTML.
    Var {
        path: String,
        raw: bool,
    },
}

/// Las plantillas de mustache.js que tienen sentido en un valor: variables
/// (`{{payload}}`, `{{{payload}}}`, `{{& payload}}`) y comentarios.
fn parse_template(text: &str) -> Result<Vec<Part>> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        if start > 0 {
            parts.push(Part::Text(rest[..start].to_string()));
        }
        let after = &rest[start + 2..];
        let (inner, raw, len) = if let Some(triple) = after.strip_prefix('{') {
            let end = triple
                .find("}}}")
                .ok_or_else(|| anyhow!("plantilla sin cerrar: «{text}»"))?;
            (&triple[..end], true, end + 4)
        } else {
            let end = after
                .find("}}")
                .ok_or_else(|| anyhow!("plantilla sin cerrar: «{text}»"))?;
            (&after[..end], false, end + 2)
        };
        let tag = inner.trim();
        match tag.chars().next() {
            Some('!') | None => {}
            Some('&') => parts.push(Part::Var {
                path: tag[1..].trim().to_string(),
                raw: true,
            }),
            Some(c @ ('#' | '^' | '/' | '>' | '=')) => {
                bail!("las etiquetas «{{{{{c}…}}}}» de mustache no están soportadas todavía")
            }
            _ => parts.push(Part::Var {
                path: tag.to_string(),
                raw,
            }),
        }
        rest = &after[len..];
    }
    if !rest.is_empty() {
        parts.push(Part::Text(rest.to_string()));
    }
    Ok(parts)
}

fn render(parts: &[Part], msg: &Msg) -> String {
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Text(text) => out.push_str(text),
            Part::Var { path, raw } => {
                let text = match msg.get(path) {
                    None | Some(Variant::Null) => String::new(),
                    Some(value) => js_string(value),
                };
                if *raw {
                    out.push_str(&text);
                } else {
                    escape_html(&text, &mut out);
                }
            }
        }
    }
    out
}

/// El escape de mustache.js.
fn escape_html(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '/' => out.push_str("&#x2F;"),
            '`' => out.push_str("&#x60;"),
            '=' => out.push_str("&#x3D;"),
            c => out.push(c),
        }
    }
}

/// `String(x)` de JavaScript: los arrays se unen con comas y los objetos
/// quedan en `[object Object]`.
pub(super) fn js_string(value: &Variant) -> String {
    match value {
        Variant::Array(items) => items
            .iter()
            .map(|item| match item {
                Variant::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Variant::Object(_) => "[object Object]".to_string(),
        other => to_js_string(other),
    }
}

/// La espera en curso de un topic.
struct Pending {
    /// Distingue esta espera de las anteriores del mismo topic.
    id: u64,
    /// Corta el temporizador o la repetición.
    cancel: CancellationToken,
    /// El segundo valor, calculado al disparar.
    second: Option<Variant>,
    /// El mensaje del que sale el segundo envío, con su payload cambiado.
    base: Msg,
    /// La espera se ha alargado con `extend`.
    extended: bool,
}

#[derive(Default)]
struct State {
    pending: HashMap<String, Pending>,
    /// El último mensaje de cada topic, para `payl`.
    latest: HashMap<String, Msg>,
    next_id: u64,
}

impl State {
    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }
}

/// Lo que comparten el nodo y sus temporizadores.
struct Shared {
    state: Mutex<State>,
    op1: Output,
    op2: Output,
    /// El segundo valor sale por la segunda salida.
    second_output: bool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Trigger {
    shared: Arc<Shared>,
    /// La espera, en milisegundos; 0 es «hasta el reset».
    duration_ms: f64,
    /// Duración negativa: se repite el primer valor.
    repeat: bool,
    extend: bool,
    override_delay: bool,
    /// El payload que, como texto, hace de reset (vacío: ninguno).
    reset: String,
    by_topic: bool,
    topic: String,
}

/// Clave de la espera cuando no se separa por topic o no hay topic.
const NO_TOPIC: &str = "_none";

/// Valida la configuración de un nodo `trigger` y lo construye.
pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let second_output = match c.outputs {
        None => false,
        Some(1.0) => false,
        Some(2.0) => true,
        Some(n) => bail!("un trigger tiene 1 o 2 salidas, no {n}"),
    };
    let op1 = Output::parse(&c.op1, &c.op1type, "1", false).context("op1")?;
    if matches!(op1, Output::Latest) {
        bail!("op1: el tipo «payl» solo vale para el segundo valor");
    }
    let op2 = Output::parse(&c.op2, &c.op2type, "0", true).context("op2")?;

    let mut duration = c.duration.unwrap_or(250.0);
    let mut extend = c.extend.unwrap_or(false);
    let repeat = duration < 0.0;
    if repeat {
        duration = -duration;
        extend = false;
    }
    let unit_ms = match c.units.as_str() {
        "" | "ms" => 1.0,
        "s" => 1000.0,
        "min" => 60_000.0,
        "hr" => 3_600_000.0,
        other => bail!("unidad de tiempo desconocida: «{other}»"),
    };
    let duration_ms = duration * unit_ms;
    to_duration(duration_ms)?;

    let by_topic = match c.bytopic.as_str() {
        "" | "all" => false,
        "topic" => true,
        other => bail!("valor de «bytopic» no válido: «{other}»"),
    };
    let topic = if c.topic.trim().is_empty() {
        "topic".to_string()
    } else {
        c.topic
    };
    parse_path(&topic)?;
    let reset = match &c.reset {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };

    Ok(Box::new(Trigger {
        shared: Arc::new(Shared {
            state: Mutex::new(State::default()),
            op1,
            op2,
            second_output,
        }),
        duration_ms,
        repeat,
        extend,
        override_delay: c.override_delay.unwrap_or(false),
        reset,
        by_topic,
        topic,
    }))
}

fn to_duration(ms: f64) -> Result<Duration> {
    Duration::try_from_secs_f64(ms.max(0.0) / 1000.0)
        .map_err(|_| anyhow!("duración no válida: {ms} ms"))
}

/// El estado que publica Node-RED: nada sin esperas, un punto azul con una
/// y, con varias, además cuántas.
fn status(count: usize) -> Variant {
    match count {
        0 => variant!({}),
        1 => variant!({"fill": "blue", "shape": "dot"}),
        n => variant!({"fill": "blue", "shape": "dot", "text": n}),
    }
}

fn now_ms() -> Variant {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Variant::from(ms)
}

impl Trigger {
    fn key(&self, msg: &Msg) -> String {
        if !self.by_topic {
            return NO_TOPIC.to_string();
        }
        match msg.get(&self.topic) {
            None | Some(Variant::Null) | Some(Variant::Bool(false)) => NO_TOPIC.to_string(),
            Some(Variant::String(s)) if s.is_empty() => NO_TOPIC.to_string(),
            Some(Variant::Number(n)) if n.as_f64().is_none_or(|f| f == 0.0) => NO_TOPIC.to_string(),
            Some(topic) => js_string(topic),
        }
    }

    /// La espera para este mensaje, en milisegundos: la del nodo o, si se
    /// permite, la de `msg.delay`.
    fn wait_ms(&self, msg: &Msg) -> f64 {
        let from_msg = match msg.get("delay") {
            Some(_) if !self.override_delay => None,
            Some(Variant::Number(n)) => n.as_f64(),
            Some(Variant::String(s)) => Some(parse_float(s)),
            _ => None,
        };
        from_msg
            .filter(|ms| !ms.is_nan())
            .unwrap_or(self.duration_ms)
    }

    fn is_reset(&self, msg: &Msg) -> bool {
        if msg.get("reset").is_some() {
            return true;
        }
        !self.reset.is_empty()
            && match msg.get("payload") {
                None | Some(Variant::Null) => false,
                Some(payload) => js_string(payload) == self.reset,
            }
    }

    /// Espera y envía el segundo valor, si la espera sigue siendo la misma.
    fn arm_timeout(
        &self,
        ctx: &NodeContext,
        key: String,
        id: u64,
        wait: Duration,
        cancel: CancellationToken,
    ) {
        let shared = self.shared.clone();
        let ctx2 = ctx.clone();
        ctx.spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = sleep(wait) => {}
            }
            fire(&shared, &ctx2, &key, id).await;
        });
    }

    /// Repite el primer mensaje cada `every` hasta que se cancele.
    fn arm_repeat(&self, ctx: &NodeContext, msg: Msg, every: Duration, cancel: CancellationToken) {
        let shared = self.shared.clone();
        let ctx2 = ctx.clone();
        ctx.spawn(async move {
            let mut ticks = interval_at(Instant::now() + every, every);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = ticks.tick() => {}
                }
                let mut out = msg.clone();
                if matches!(shared.op1, Output::Value(TypedValue::Date)) {
                    // Cada repetición lleva la hora del momento.
                    let _ = out.set("payload", now_ms());
                }
                ctx2.send(out).await;
            }
        });
    }
}

/// Fin de la espera de un topic: se olvida y sale el segundo valor.
async fn fire(shared: &Shared, ctx: &NodeContext, key: &str, id: u64) {
    let (result, count) = {
        let mut state = shared.lock();
        if state.pending.get(key).is_none_or(|p| p.id != id) {
            return;
        }
        let Some(pending) = state.pending.remove(key) else {
            return;
        };
        let result = match &shared.op2 {
            Output::Nothing => Ok(None),
            Output::Latest => Ok(state.latest.remove(key)),
            op2 => {
                let value = if op2.refresh_on_fire(pending.extended) {
                    op2.eval(&pending.base, ctx).map(Option::unwrap_or_default)
                } else {
                    Ok(pending.second.unwrap_or_default())
                };
                value.and_then(|value| {
                    let mut out = pending.base;
                    out.set("payload", value)?;
                    Ok(Some(out))
                })
            }
        };
        (result, state.pending.len())
    };
    match result {
        Ok(Some(out)) => {
            let port = usize::from(shared.second_output);
            ctx.send_to(port, out).await;
        }
        Ok(None) => {}
        Err(e) => ctx.error(&format!("{e:#}"), None).await,
    }
    ctx.status(status(count)).await;
}

#[async_trait]
impl Node for Trigger {
    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let key = self.key(&msg);
        let wait_ms = self.wait_ms(&msg);

        if self.is_reset(&msg) {
            let count = {
                let mut state = self.shared.lock();
                if let Some(pending) = state.pending.remove(&key) {
                    pending.cancel.cancel();
                }
                state.pending.len()
            };
            ctx.status(status(count)).await;
            return Ok(());
        }

        let running = {
            let mut state = self.shared.lock();
            if matches!(self.shared.op2, Output::Latest) {
                state.latest.insert(key.clone(), msg.clone());
            }
            state.pending.contains_key(&key)
        };

        if !running || self.repeat {
            // Primer mensaje: se calculan los dos valores y empieza la espera.
            let second = self.shared.op2.eval(&msg, ctx)?;
            match &self.shared.op1 {
                Output::Nothing | Output::Payload | Output::Latest => {}
                op1 => {
                    let value = op1.eval(&msg, ctx)?.unwrap_or_default();
                    msg.set("payload", value)?;
                }
            }
            let wait = to_duration(wait_ms)?;
            let cancel = CancellationToken::new();
            let (id, count) = {
                let mut state = self.shared.lock();
                let id = state.new_id();
                let pending = Pending {
                    id,
                    cancel: cancel.clone(),
                    second,
                    base: msg.clone(),
                    extended: false,
                };
                if let Some(old) = state.pending.insert(key.clone(), pending) {
                    old.cancel.cancel();
                }
                (id, state.pending.len())
            };
            let sends_first = !matches!(self.shared.op1, Output::Nothing);
            if wait_ms == 0.0 {
                // Espera indefinida: solo la termina un reset.
            } else if self.repeat {
                if sends_first {
                    self.arm_repeat(ctx, msg.clone(), wait, cancel);
                }
            } else {
                self.arm_timeout(ctx, key, id, wait, cancel);
            }
            ctx.status(status(count)).await;
            if sends_first {
                ctx.send(msg).await;
            }
        } else if self.extend && wait_ms > 0.0 {
            // Con `extend`, cada mensaje vuelve a empezar la espera, y el
            // segundo envío sale de este último mensaje.
            let wait = to_duration(wait_ms)?;
            let cancel = CancellationToken::new();
            let id = {
                let mut state = self.shared.lock();
                let id = state.new_id();
                let Some(pending) = state.pending.get_mut(&key) else {
                    // La espera acaba de terminar: este mensaje ya no la alarga.
                    return Ok(());
                };
                pending.cancel.cancel();
                pending.id = id;
                pending.cancel = cancel.clone();
                pending.base = msg;
                pending.extended = true;
                id
            };
            self.arm_timeout(ctx, key, id, wait, cancel);
        }
        Ok(())
    }

    async fn stop(&mut self, ctx: &NodeContext) -> Result<()> {
        let had_pending = {
            let mut state = self.shared.lock();
            let had = !state.pending.is_empty();
            for (_, pending) in state.pending.drain() {
                pending.cancel.cancel();
            }
            had
        };
        if had_pending {
            ctx.status(status(0)).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered(template: &str, msg: &Msg) -> String {
        render(&parse_template(template).unwrap(), msg)
    }

    #[test]
    fn renders_mustache_variables() {
        let mut msg = Msg::with_payload(variant!({"a": "<b>", "n": [1, null, 2]}));
        msg.set("topic", "t").unwrap();
        assert_eq!(rendered("{{topic}}: {{payload.a}}", &msg), "t: &lt;b&gt;");
        assert_eq!(rendered("{{{payload.a}}}{{& payload.a }}", &msg), "<b><b>");
        assert_eq!(
            rendered("{{payload.n}}|{{falta}}|{{! nota }}", &msg),
            "1,,2||"
        );
        assert_eq!(rendered("{{payload}}", &msg), "[object Object]");
        assert!(parse_template("{{#payload}}x{{/payload}}").is_err());
        assert!(parse_template("{{payload").is_err());
    }
}
