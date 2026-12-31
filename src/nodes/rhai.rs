//! `rhai`: como `function`, pero el código del usuario es [Rhai], un lenguaje
//! de scripting hecho en Rust.
//!
//! Es un experimento para comparar con el nodo `function`: no es compatible
//! con el JavaScript de Node-RED, pero se ahorra el motor de JS y el paso de
//! los valores a objetos de JavaScript. Los valores se convierten directamente
//! entre [`Variant`] y los tipos de Rhai (los bytes son un `Blob`).
//!
//! El código ve las variables `msg`, `node`, `context`, `flow`, `global` y
//! `env`. Lo que devuelve (con `return` o como última expresión) se envía
//! igual que en `function`: un mensaje, `()` para no enviar nada, o un array
//! con una posición por salida. Hay dos diferencias que conviene saber: los
//! enteros son enteros (`7 / 2` da 3) y las claves de los objetos se ordenan
//! alfabéticamente.
//!
//! [Rhai]: https://rhai.rs

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use rhai::{AST, Array, Dynamic, Engine, EvalAltResult, ImmutableString, Map, Scope};
use serde::Deserialize;
use tracing::{debug, error, info, trace, warn};

use crate::context::Context;
use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::variant::{Number, Object, Variant};

type RhaiResult<T> = Result<T, Box<EvalAltResult>>;

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    func: String,
    /// Código que se ejecuta una vez al arrancar.
    #[serde(default)]
    initialize: String,
    /// Código que se ejecuta una vez al parar.
    #[serde(default)]
    finalize: String,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    outputs: Option<f64>,
    /// Segundos máximos por mensaje; 0 o ausente, sin límite.
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    timeout: Option<f64>,
}

struct RhaiNode {
    on_message: AST,
    on_start: Option<AST>,
    on_stop: Option<AST>,
    outputs: usize,
    timeout: Option<Duration>,
    running: Option<Running>,
}

pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    // El motor de verdad se crea al arrancar; para compilar vale cualquiera.
    let engine = Engine::new();
    let compile = |code: &str, what: &str| {
        engine
            .compile(code)
            .map_err(|e| anyhow!("error de sintaxis en {what}: {e}"))
    };
    let on_message = compile(&c.func, "el código")?;
    let optional = |code: &str, what: &str| {
        (!code.trim().is_empty()).then(|| compile(code, what)).transpose()
    };
    let on_start = optional(&c.initialize, "el código de arranque")?;
    let on_stop = optional(&c.finalize, "el código de parada")?;

    let timeout = match c.timeout.filter(|secs| *secs > 0.0) {
        Some(secs) => Some(
            Duration::try_from_secs_f64(secs)
                .with_context(|| format!("tiempo máximo no válido: {secs} s"))?,
        ),
        None => None,
    };
    let outputs = c.outputs.map_or(1, |n| n as usize);
    if outputs > i64::MAX as usize {
        bail!("demasiadas salidas: {outputs}");
    }

    Ok(Box::new(RhaiNode { on_message, on_start, on_stop, outputs, timeout, running: None }))
}

/// Lo que sale del código camino de los cables o de los nodos que escuchan.
enum Out {
    Msg(usize, Msg),
    /// `node.error(texto, msg)`.
    Error(String, Option<Msg>),
    /// `node.status(estado)`.
    Status(Variant),
}

/// Lo que va saliendo durante una ejecución; se entrega al terminarla.
type Outbox = Arc<Mutex<Vec<Out>>>;

fn push(outbox: &Outbox, items: impl IntoIterator<Item = Out>) {
    outbox.lock().unwrap_or_else(|e| e.into_inner()).extend(items);
}

/// Hora límite de la ejecución en curso; el motor la consulta mientras
/// ejecuta, así que corta también los bucles infinitos.
#[derive(Clone)]
struct Deadline {
    origin: Instant,
    /// Milisegundos desde `origin`; 0 si no hay límite activo.
    at_ms: Arc<AtomicU64>,
}

impl Deadline {
    fn new() -> Self {
        Deadline { origin: Instant::now(), at_ms: Arc::new(AtomicU64::new(0)) }
    }

    fn arm(&self, limit: Duration) {
        let at = ((self.origin.elapsed() + limit).as_millis() as u64).max(1);
        self.at_ms.store(at, Ordering::Relaxed);
    }

    fn disarm(&self) {
        self.at_ms.store(0, Ordering::Relaxed);
    }

    fn expired(&self) -> bool {
        let at = self.at_ms.load(Ordering::Relaxed);
        at != 0 && self.origin.elapsed().as_millis() as u64 >= at
    }
}

// ---------------------------------------------------------------------------
// Conversión entre `Variant` y los valores de Rhai.

fn to_dynamic(value: Variant) -> Dynamic {
    match value {
        Variant::Null => Dynamic::UNIT,
        Variant::Bool(b) => b.into(),
        Variant::Number(n) => match n.as_i64() {
            Some(i) => i.into(),
            None => n.as_f64().unwrap_or(f64::NAN).into(),
        },
        Variant::String(s) => s.into(),
        Variant::Bytes(bytes) => Dynamic::from_blob(Vec::from(bytes)),
        Variant::Array(items) => {
            Dynamic::from_array(items.into_iter().map(to_dynamic).collect())
        }
        Variant::Object(map) => Dynamic::from_map(object_to_map(map)),
    }
}

fn object_to_map(object: Object) -> Map {
    object.into_iter().map(|(k, v)| (k.into(), to_dynamic(v))).collect()
}

fn from_dynamic(value: Dynamic) -> Result<Variant, String> {
    if value.is_unit() {
        return Ok(Variant::Null);
    }
    if let Some(b) = value.clone().try_cast::<bool>() {
        return Ok(Variant::Bool(b));
    }
    if value.is_int() {
        let i = value.as_int().unwrap_or_default();
        return Ok(Variant::Number(Number::from(i)));
    }
    if value.is_float() {
        let f = value.as_float().unwrap_or_default();
        return Ok(Variant::from(f));
    }
    if value.is_string() {
        return Ok(Variant::String(value.into_string().unwrap_or_default()));
    }
    if value.is_char() {
        return Ok(Variant::String(value.as_char().unwrap_or_default().to_string()));
    }
    if value.is_blob() {
        return Ok(Variant::bytes(value.into_blob().unwrap_or_default()));
    }
    if value.is_array() {
        let items = value.into_array().unwrap_or_default();
        return items.into_iter().map(from_dynamic).collect::<Result<_, _>>().map(Variant::Array);
    }
    if value.is_map() {
        return map_to_object(value.cast::<Map>()).map(Variant::Object);
    }
    Err(format!("no se puede guardar ni enviar un valor de tipo {}", value.type_name()))
}

fn map_to_object(map: Map) -> Result<Object, String> {
    map.into_iter()
        .map(|(k, v)| Ok((k.to_string(), from_dynamic(v)?)))
        .collect()
}

/// Texto para los logs: las cadenas tal cual y el resto como JSON.
fn show(value: Dynamic) -> String {
    if value.is_string() {
        return value.into_string().unwrap_or_default();
    }
    match from_dynamic(value.clone()) {
        Ok(variant) => variant.to_string(),
        Err(_) => value.to_string(),
    }
}

fn runtime_error(text: impl Into<String>) -> Box<EvalAltResult> {
    let text: String = text.into();
    text.into()
}

/// Convierte lo que devuelve el código (o lo que recibe `node.send`) en
/// mensajes por puerto. Si algo no vale, no sale nada.
fn messages(output: Dynamic, msgid: Option<&Variant>) -> Result<Vec<Out>, String> {
    let mut batch = Vec::new();
    let mut add = |port: usize, message: Dynamic| -> Result<(), String> {
        if message.is_unit() {
            return Ok(());
        }
        if !message.is_map() {
            return Err(format!(
                "la función ha intentado enviar un mensaje de tipo {}",
                message.type_name()
            ));
        }
        let mut object = map_to_object(message.cast::<Map>())?;
        // Como en Node-RED, un mensaje nuevo hereda el id del que lo provocó.
        if let Some(id) = msgid
            && !object.contains_key("_msgid")
        {
            object.insert("_msgid".into(), id.clone());
        }
        batch.push(Out::Msg(port, Msg::from_object(object)));
        Ok(())
    };

    if output.is_array() {
        for (port, slot) in output.into_array().unwrap_or_default().into_iter().enumerate() {
            if slot.is_array() {
                for message in slot.into_array().unwrap_or_default() {
                    add(port, message)?;
                }
            } else {
                add(port, slot)?;
            }
        }
    } else {
        add(0, output)?;
    }
    Ok(batch)
}

// ---------------------------------------------------------------------------
// Lo que ve el código: `node`, `context` (con `flow` y `global`) y `env`.

#[derive(Clone)]
struct NodeApi {
    id: ImmutableString,
    name: ImmutableString,
    outputs: i64,
    label: Arc<str>,
    outbox: Outbox,
    /// `_msgid` del mensaje en curso, para los que se envían con `node.send`.
    msgid: Arc<Mutex<Option<Variant>>>,
}

impl NodeApi {
    fn send(&mut self, output: Dynamic) -> RhaiResult<()> {
        let msgid = self.msgid.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let batch = messages(output, msgid.as_ref()).map_err(runtime_error)?;
        push(&self.outbox, batch);
        Ok(())
    }

    fn error(&mut self, text: Dynamic, msg: Dynamic) -> RhaiResult<()> {
        let msg = if msg.is_unit() {
            None
        } else if msg.is_map() {
            Some(Msg::from_object(map_to_object(msg.cast::<Map>()).map_err(runtime_error)?))
        } else {
            return Err(runtime_error("node.error espera un mensaje como segundo argumento"));
        };
        push(&self.outbox, [Out::Error(show(text), msg)]);
        Ok(())
    }

    fn status(&mut self, status: Dynamic) -> RhaiResult<()> {
        let status = if status.is_map() {
            from_dynamic(status).map_err(runtime_error)?
        } else {
            let mut object = Object::new();
            object.insert("text".into(), Variant::String(show(status)));
            Variant::Object(object)
        };
        push(&self.outbox, [Out::Status(status)]);
        Ok(())
    }
}

/// Un ámbito de contexto. `context` es el del nodo y da acceso a los otros.
#[derive(Clone)]
struct Store {
    scopes: Arc<[Context; 3]>,
    which: usize,
}

impl Store {
    fn context(&self) -> &Context {
        &self.scopes[self.which]
    }

    /// El ámbito en el almacén indicado (`()`: el predeterminado).
    fn in_store(&self, store: Option<&str>) -> RhaiResult<Context> {
        self.context().store(store).map_err(|e| runtime_error(format!("{e:#}")))
    }

    fn get(&mut self, key: &str) -> Dynamic {
        self.context().get(key).map_or(Dynamic::UNIT, to_dynamic)
    }

    fn get_from(&mut self, key: &str, store: &str) -> RhaiResult<Dynamic> {
        Ok(self.in_store(Some(store))?.get(key).map_or(Dynamic::UNIT, to_dynamic))
    }

    /// Guardar `()` borra la clave.
    fn set(&mut self, key: &str, value: Dynamic) -> RhaiResult<()> {
        Self::write(self.context(), key, value)
    }

    fn set_in(&mut self, key: &str, value: Dynamic, store: &str) -> RhaiResult<()> {
        Self::write(&self.in_store(Some(store))?, key, value)
    }

    fn write(context: &Context, key: &str, value: Dynamic) -> RhaiResult<()> {
        let value = from_dynamic(value).map_err(runtime_error)?;
        if value.is_null() {
            context.remove(key);
            return Ok(());
        }
        context.set(key, value).map_err(|e| runtime_error(format!("{e:#}")))
    }

    fn keys(&mut self) -> Array {
        self.context().keys().into_iter().map(Dynamic::from).collect()
    }

    fn keys_in(&mut self, store: &str) -> RhaiResult<Array> {
        Ok(self.in_store(Some(store))?.keys().into_iter().map(Dynamic::from).collect())
    }

    fn scope(&self, which: usize) -> Store {
        Store { scopes: self.scopes.clone(), which }
    }
}

#[derive(Clone)]
struct Env(crate::subflow::Env);

fn engine(label: Arc<str>, deadline: Option<Deadline>) -> Engine {
    let mut engine = Engine::new();

    let printed = label.clone();
    engine.on_print(move |text| info!("[{printed}] {text}"));
    engine.on_debug(move |text, _source, _pos| debug!("[{label}] {text}"));
    if let Some(deadline) = deadline {
        // Mirar el reloj en cada operación sale caro: basta cada tanto.
        engine.on_progress(move |ops| {
            (ops % 512 == 0 && deadline.expired()).then_some(Dynamic::UNIT)
        });
    }

    engine
        .register_type_with_name::<NodeApi>("Node")
        .register_get("id", |node: &mut NodeApi| node.id.clone())
        .register_get("name", |node: &mut NodeApi| node.name.clone())
        .register_get("outputCount", |node: &mut NodeApi| node.outputs)
        .register_fn("send", NodeApi::send)
        .register_fn("error", NodeApi::error)
        .register_fn("error", |node: &mut NodeApi, text: Dynamic| node.error(text, Dynamic::UNIT))
        .register_fn("status", NodeApi::status)
        .register_fn("done", |_: &mut NodeApi| ())
        .register_fn("log", |node: &mut NodeApi, v: Dynamic| info!("[{}] {}", node.label, show(v)))
        .register_fn("warn", |node: &mut NodeApi, v: Dynamic| warn!("[{}] {}", node.label, show(v)))
        .register_fn("debug", |node: &mut NodeApi, v: Dynamic| debug!("[{}] {}", node.label, show(v)))
        .register_fn("trace", |node: &mut NodeApi, v: Dynamic| trace!("[{}] {}", node.label, show(v)));

    engine
        .register_type_with_name::<Store>("Context")
        .register_fn("get", Store::get)
        .register_fn("get", Store::get_from)
        .register_fn("set", Store::set)
        .register_fn("set", Store::set_in)
        .register_fn("keys", Store::keys)
        .register_fn("keys", Store::keys_in)
        .register_get("flow", |store: &mut Store| store.scope(1))
        .register_get("global", |store: &mut Store| store.scope(2));

    engine
        .register_type_with_name::<Env>("Env")
        .register_fn("get", |env: &mut Env, name: &str| {
            env.0.get(name).map_or(Dynamic::UNIT, to_dynamic)
        });

    engine
}

// ---------------------------------------------------------------------------
// El nodo.

struct Running {
    engine: Engine,
    /// Las variables fijas (`node`, `context`…); `msg` se añade en cada mensaje.
    scope: Scope<'static>,
    node: NodeApi,
    deadline: Option<Deadline>,
    timeout: Option<Duration>,
}

impl Running {
    /// Ejecuta un trozo de código y entrega lo que haya producido, aunque
    /// termine con error. Con `msg`, también lo que devuelva.
    async fn run(&mut self, ast: &AST, msg: Option<Msg>, ctx: &NodeContext) -> Result<()> {
        let base = self.scope.len();
        let is_message = msg.is_some();
        let msgid = msg.as_ref().and_then(|m| m.get("_msgid").cloned());
        *self.node.msgid.lock().unwrap_or_else(|e| e.into_inner()) = msgid.clone();
        if let Some(msg) = msg {
            self.scope.push_dynamic("msg", Dynamic::from_map(object_to_map(msg.into_object())));
        }
        if let (Some(deadline), Some(limit)) = (&self.deadline, self.timeout) {
            deadline.arm(limit);
        }

        let result = self.engine.eval_ast_with_scope::<Dynamic>(&mut self.scope, ast);

        if let Some(deadline) = &self.deadline {
            deadline.disarm();
        }
        self.scope.rewind(base);

        let outcome = match result {
            Ok(output) if is_message => match messages(output, msgid.as_ref()) {
                Ok(batch) => {
                    push(&self.node.outbox, batch);
                    Ok(())
                }
                Err(e) => Err(anyhow!(e)),
            },
            Ok(_) => Ok(()),
            Err(e) if matches!(*e, EvalAltResult::ErrorTerminated(..)) => Err(anyhow!(
                "la función ha superado el tiempo máximo de {} s",
                self.timeout.unwrap_or_default().as_secs_f64()
            )),
            Err(e) => Err(anyhow!("{e}")),
        };

        let pending = std::mem::take(&mut *self.node.outbox.lock().unwrap_or_else(|e| e.into_inner()));
        for item in pending {
            match item {
                Out::Msg(port, msg) => ctx.send_to(port, msg).await,
                Out::Error(text, msg) => ctx.error(&text, msg).await,
                Out::Status(status) => ctx.status(status).await,
            }
        }
        outcome
    }
}

#[async_trait]
impl Node for RhaiNode {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        let label: Arc<str> = ctx.label().into();
        let deadline = self.timeout.map(|_| Deadline::new());
        let node = NodeApi {
            id: ctx.id().into(),
            name: ctx.name().into(),
            outputs: self.outputs as i64,
            label: label.clone(),
            outbox: Outbox::default(),
            msgid: Arc::default(),
        };
        let context = Store {
            scopes: Arc::new([ctx.node_context(), ctx.flow_context(), ctx.global_context()]),
            which: 0,
        };
        let mut scope = Scope::new();
        scope
            .push("node", node.clone())
            .push("flow", context.scope(1))
            .push("global", context.scope(2))
            .push("context", context)
            .push("env", Env(ctx.scopes().env.clone()));

        let mut running = Running {
            engine: engine(label, deadline.clone()),
            scope,
            node,
            deadline,
            timeout: self.timeout,
        };
        if let Some(ast) = &self.on_start
            && let Err(e) = running.run(ast, None, ctx).await
        {
            error!("[{}] error en el código de arranque: {e:#}", ctx.label());
        }
        self.running = Some(running);
        Ok(())
    }

    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        let running = self.running.as_mut().ok_or_else(|| anyhow!("el motor de Rhai está parado"))?;
        running.run(&self.on_message, Some(msg), ctx).await
    }

    async fn stop(&mut self, ctx: &NodeContext) -> Result<()> {
        let (Some(running), Some(ast)) = (self.running.as_mut(), &self.on_stop) else {
            return Ok(());
        };
        running.run(ast, None, ctx).await.context("en el código de parada")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant;

    #[test]
    fn converts_back_and_forth() {
        let mut value = variant!({"a": [1, 2.5, null, true], "b": {"c": "texto"}, "grande": 18446744073709551615u64});
        value.as_object_mut().unwrap().insert("bin".into(), Variant::bytes(vec![0, 255]));
        let back = from_dynamic(to_dynamic(value.clone())).unwrap();
        // El entero que no cabe en i64 vuelve como decimal.
        let mut expected = value;
        expected.as_object_mut().unwrap().insert("grande".into(), Variant::from(18446744073709551615u64 as f64));
        assert_eq!(back, expected);
    }

    #[test]
    fn rejects_values_that_are_not_data() {
        let engine = Engine::new();
        let f: Dynamic = engine.eval("|x| x").unwrap();
        assert!(from_dynamic(f).unwrap_err().contains("Fn"));
    }
}
