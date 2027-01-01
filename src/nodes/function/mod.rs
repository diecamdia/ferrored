//! `function`: ejecuta JavaScript del usuario con QuickJS.
//!
//! Cada nodo tiene su propio motor. Los mensajes se ejecutan en la propia
//! tarea del nodo, de uno en uno, sin saltar a otras tareas: cada salto entre
//! hilos cuesta más que ejecutar una función sencilla. Entre mensaje y
//! mensaje, una tarea aparte mantiene vivos los temporizadores. Los valores cruzan la frontera Rust/JS convertidos
//! directamente (ver `convert`): los bytes son `Buffer` al otro lado
//! (ver `buffer`).
//!
//! La memoria de cada motor tiene un límite (ver `memory`). Pasarlo es un error
//! del mensaje en curso, como cualquier otro; si después el motor se queda casi
//! lleno, se tira y se hace uno nuevo (ver `Function::recover`).
//!
//! Las llamadas a otros flujos (`node.linkcall`) están en `linkcall`; el módulo
//! `fs`, en `fs`, y las fechas con idioma y zona horaria, en `dates`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use rquickjs::context::EvalOptions;
use rquickjs::function::{Async, Rest};
use rquickjs::{
    AsyncContext, AsyncRuntime, qjs, CatchResultExt, CaughtError, Ctx, Exception, IntoJs,
    Function as JsFunction, Object as JsObject, TypedArray, Value as JsValue,
    promise::Promised, runtime::RejectionTracker,
};
use serde::Deserialize;
use tokio::sync::{Notify, oneshot};
use tracing::{debug, error, info, trace, warn};

use crate::context::Context;
use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext, Registry};
use crate::subflow::Env;
use crate::variant::Variant;

mod buffer;
mod convert;
mod dates;
#[cfg(unix)]
mod fs;
#[cfg(not(unix))]
#[path = "no_fs.rs"]
mod fs;
mod linkcall;
mod memory;
use convert::{from_js, object_from_js, object_to_js, to_js};
pub use fs::FsRoot;
use linkcall::Linker;
use memory::{Memory, Metered};

const PRELUDE: &str = include_str!("prelude.js");

/// Nombre de «fichero» con el que se compila el código del usuario, para
/// reconocer en las trazas de error qué líneas son suyas.
const USER_CODE: &str = "<function>";

/// Memoria que puede ocupar cada nodo `function` si no se indica otra cosa.
pub const DEFAULT_MEMORY_LIMIT: usize = 256 * 1024 * 1024;

/// Ajustes de los nodos `function`, comunes a todos los del despliegue. No
/// salen de flows.json: Node-RED no tiene nada parecido y su editor borraría
/// un campo que no conoce.
#[derive(Debug, Clone)]
pub struct FunctionSettings {
    /// Bytes que puede ocupar el motor de JavaScript de cada nodo; `None`, sin
    /// límite.
    pub memory_limit: Option<usize>,
    /// La carpeta en la que pueden leer y escribir las funciones que piden el
    /// módulo `fs`; `None`, ninguna: no se despliegan.
    pub fs: Option<FsRoot>,
}

impl Default for FunctionSettings {
    fn default() -> Self {
        FunctionSettings { memory_limit: Some(DEFAULT_MEMORY_LIMIT), fs: None }
    }
}

/// Registra el nodo `function` con estos ajustes; si ya estaba, lo sustituye.
pub fn register(registry: &mut Registry, settings: FunctionSettings) {
    registry.register("function", move |cfg| build(cfg, &settings));
}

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
    /// Módulos que el nodo quiere importar.
    #[serde(default)]
    libs: Vec<Lib>,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    outputs: Option<f64>,
    /// Segundos máximos por mensaje; 0 o ausente, sin límite.
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    timeout: Option<f64>,
}

/// Un módulo y la variable en la que lo espera el código.
#[derive(Deserialize)]
struct Lib {
    #[serde(default)]
    var: String,
    #[serde(default)]
    module: String,
}

struct Function {
    /// El código del usuario, ya envuelto en una función asíncrona.
    on_message: String,
    on_start: Option<String>,
    on_stop: Option<String>,
    outputs: usize,
    timeout: Option<Duration>,
    memory_limit: Option<usize>,
    /// La carpeta del módulo `fs` y en cuántas variables lo pide el nodo.
    fs: Option<(FsRoot, usize)>,
    /// Lo que va saliendo del motor; sigue siendo el mismo si se rehace.
    outbox: Arc<Outbox>,
    /// Las llamadas de `node.linkcall`; tampoco cambia si el motor se rehace.
    linker: Arc<Linker>,
    /// El motor en marcha; existe tras `start`.
    running: Option<Running>,
}

struct Running {
    engine: Engine,
    outbox: Arc<Outbox>,
    /// Avisa a la llamada en curso de que el motor ha superado el límite de
    /// memoria mientras lo movía la tarea de los temporizadores: lo que se ha
    /// parado puede ser la propia función, que ya no respondería.
    overrun: Arc<Notify>,
    /// Al soltarlo acaba la tarea que mueve los temporizadores.
    _alive: oneshot::Sender<()>,
}

/// Lo que sale del motor camino de los cables o de los nodos que escuchan.
enum Out {
    Msg(usize, Msg),
    /// `node.error(texto, msg)`.
    Error(String, Option<Msg>),
    /// `node.status(estado)`.
    Status(Variant),
}

/// Lo que va saliendo del motor, a la espera de entregarse en orden.
///
/// Lo que sale mientras se atiende un mensaje lo entrega la propia tarea del
/// nodo, sin esperar a que acabe la llamada. Lo que sale fuera de una llamada
/// (un temporizador) lo entrega una tarea de reenvío, a la que solo se
/// despierta en ese caso.
#[derive(Default)]
struct Outbox {
    queue: Mutex<VecDeque<Out>>,
    /// Hay una llamada en curso: quien la hizo entregará lo que salga.
    busy: AtomicBool,
    /// Avisa a la llamada en curso.
    inline: Notify,
    /// Avisa a la tarea de reenvío.
    wake: Notify,
    /// Una sola entrega a la vez, para que nada se adelante.
    delivery: tokio::sync::Mutex<()>,
}

impl Outbox {
    fn push(&self, item: Out) {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).push_back(item);
        if self.busy.load(Ordering::Acquire) {
            self.inline.notify_one();
        } else {
            self.wake.notify_one();
        }
    }

    fn pop(&self) -> Option<Out> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
    }

    /// Entrega todo lo pendiente, esperando si un destino está saturado.
    async fn deliver(&self, node: &NodeContext) {
        let _turn = self.delivery.lock().await;
        while let Some(item) = self.pop() {
            match item {
                Out::Msg(port, msg) => node.send_to(port, msg).await,
                Out::Error(text, msg) => node.error(&text, msg).await,
                Out::Status(status) => node.status(status).await,
            }
        }
    }
}

fn build(cfg: &NodeConfig, settings: &FunctionSettings) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let names = lib_names(&c.libs)?;
    let fs = match (names.is_empty(), &settings.fs) {
        (true, _) => None,
        (false, Some(root)) => Some(root.clone()),
        (false, None) => bail!(
            "la función pide el módulo «fs»: para permitirlo, arranca ferrored con --function-fs <carpeta>"
        ),
    };
    let wrap = |params: &str, code: &str, sync_if_possible: bool| {
        with_libs(&names, wrap(params, code, sync_if_possible))
    };

    let on_message = wrap("msg, node, context, flow, global, env, RED", &c.func, true);
    check_syntax(&on_message).context("error de sintaxis en la función")?;
    let on_start = (!c.initialize.trim().is_empty())
        .then(|| wrap("node, context, flow, global, env, RED", &c.initialize, false));
    if let Some(source) = &on_start {
        check_syntax(source).context("error de sintaxis en el código de arranque")?;
    }
    let on_stop = (!c.finalize.trim().is_empty())
        .then(|| wrap("node, context, flow, global, env, RED", &c.finalize, false));
    if let Some(source) = &on_stop {
        check_syntax(source).context("error de sintaxis en el código de parada")?;
    }

    let timeout = match c.timeout.filter(|secs| *secs > 0.0) {
        Some(secs) => Some(
            Duration::try_from_secs_f64(secs)
                .with_context(|| format!("tiempo máximo no válido: {secs} s"))?,
        ),
        None => None,
    };

    Ok(Box::new(Function {
        on_message,
        on_start,
        on_stop,
        outputs: c.outputs.map_or(1, |n| n as usize),
        timeout,
        memory_limit: settings.memory_limit,
        fs: fs.map(|root| (root, names.len())),
        outbox: Arc::default(),
        linker: Arc::new(Linker::new(cfg)),
        running: None,
    }))
}

/// Las variables en las que la función espera el módulo `fs`, el único que hay.
fn lib_names(libs: &[Lib]) -> Result<Vec<&str>> {
    let mut names: Vec<&str> = Vec::new();
    for lib in libs {
        let (name, module) = (lib.var.trim(), lib.module.trim());
        if !matches!(module, "fs" | "node:fs") {
            bail!(
                "el módulo «{module}» no está soportado: de Node.js solo hay «fs», y de npm, ninguno"
            );
        }
        let valid = name.chars().enumerate().all(|(i, c)| {
            c == '_' || c == '$' || c.is_alphabetic() || (i > 0 && c.is_alphanumeric())
        });
        if name.is_empty() || !valid {
            bail!("«{name}» no vale como variable para el módulo «{module}»");
        }
        let taken = ["msg", "node", "context", "flow", "global", "env", "RED"];
        if taken.contains(&name) || names.contains(&name) {
            bail!("la variable «{name}» del módulo «{module}» ya está en uso");
        }
        names.push(name);
    }
    Ok(names)
}

/// El código del usuario es el cuerpo de una función asíncrona, así que puede
/// usar `return` y `await`. Va en la misma línea que la cabecera para que los
/// números de línea de los errores coincidan con los del editor.
///
/// Con `sync_if_possible`, si el código no menciona `await` en ningún sitio se
/// envuelve en una función normal: se comporta igual (un `return` de una
/// promesa se sigue esperando) y se ahorra crear y resolver promesas en cada
/// mensaje, que en QuickJS es buena parte del coste de una función sencilla.
fn wrap(params: &str, code: &str, sync_if_possible: bool) -> String {
    let kind = if sync_if_possible && !code.contains("await") { "function" } else { "async function" };
    format!("({kind} ({params}) {{{code}\n}})")
}

/// Con módulos, la función va dentro de otra que recibe cada uno en su variable
/// y la devuelve: así solo se pasan una vez, y no con cada mensaje.
fn with_libs(names: &[&str], function: String) -> String {
    if names.is_empty() {
        return function;
    }
    format!("(function ({}) {{ return {function} }})", names.join(", "))
}

/// Evalúa la expresión de función sin llamarla. En modo no estricto, como
/// Node-RED, para que el código existente se comporte igual.
fn compile<'js>(ctx: &Ctx<'js>, source: &str) -> rquickjs::Result<JsFunction<'js>> {
    let mut options = EvalOptions::default();
    options.strict = false;
    options.filename = Some(USER_CODE.to_string());
    ctx.eval_with_options(source, options)
}

/// Compila en un motor desechable para rechazar el despliegue si no es válido.
fn check_syntax(source: &str) -> Result<()> {
    let runtime = rquickjs::Runtime::new().map_err(|e| anyhow!("{e}"))?;
    let context = rquickjs::Context::full(&runtime).map_err(|e| anyhow!("{e}"))?;
    context.with(|ctx| {
        compile(&ctx, source)
            .map(drop)
            .catch(&ctx)
            .map_err(|e| anyhow!(describe(e)))
    })
}

/// Mensaje legible de una excepción de JavaScript: `TypeError: … (línea 3)`.
fn describe(err: CaughtError<'_>) -> String {
    match err {
        CaughtError::Exception(ex) => {
            let name: String = ex.get("name").unwrap_or_else(|_| "Error".to_string());
            let message = ex.message().unwrap_or_default();
            // La traza empieza por `at … (fichero:línea:columna)`. La línea solo
            // se muestra si es del código del usuario y no de nuestro preludio.
            let line = ex.stack().and_then(|stack| {
                let first = stack.lines().next()?.trim_end_matches(')');
                let mut parts = first.rsplitn(3, ':');
                let _column = parts.next()?;
                let line = parts.next()?.parse::<u32>().ok()?;
                parts.next()?.ends_with(USER_CODE).then_some(line)
            });
            match line {
                Some(line) => format!("{name}: {message} (línea {line})"),
                None => format!("{name}: {message}"),
            }
        }
        CaughtError::Value(value) => format!("{value:?}"),
        CaughtError::Error(e) => e.to_string(),
    }
}

/// Hora límite de la ejecución en curso, consultada por el motor mientras
/// ejecuta. Es lo único que puede cortar un bucle infinito síncrono.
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

    fn arm(&self, limit: Option<Duration>) {
        let at = limit.map_or(0, |limit| {
            ((self.origin.elapsed() + limit).as_millis() as u64).max(1)
        });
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

/// Todo lo que el entorno JS necesita del nodo.
struct Setup {
    id: String,
    name: String,
    label: String,
    outputs: usize,
    on_message: String,
    on_start: Option<String>,
    on_stop: Option<String>,
    fs: Option<(FsRoot, usize)>,
    memory_limit: Option<usize>,
    out: Arc<Outbox>,
    memory: Arc<Memory>,
    linker: Arc<Linker>,
    /// Para que `linker` llegue a los demás nodos.
    ctx: NodeContext,
    node: Context,
    flow: Context,
    global: Context,
    env: Env,
}

/// Cómo acaba una llamada: resuelve la promesa con el mensaje o la rechaza.
struct Answer(Result<Msg>);

impl<'js> IntoJs<'js> for Answer {
    fn into_js(self, ctx: &Ctx<'js>) -> rquickjs::Result<JsValue<'js>> {
        match self.0 {
            Ok(msg) => Ok(object_to_js(ctx, msg.as_object())?.into_value()),
            Err(e) => Err(Exception::throw_message(ctx, &format!("{e:#}"))),
        }
    }
}

/// Si el motor ocupa más de lo permitido, sin contar la basura.
fn over_limit(ctx: &Ctx<'_>, memory: &Memory) -> bool {
    if !memory.is_over() {
        return false;
    }
    ctx.run_gc();
    // Si solo era basura, aquí no ha pasado nada.
    memory.clear();
    memory.is_over()
}

/// Cuenta al preludio las promesas que se rechazan sin que nadie las escuche y
/// las que alguien captura después; él decide de cuáles se avisa.
fn rejection_tracker() -> RejectionTracker {
    Box::new(|ctx, promise, reason, handled| {
        let tell = || -> rquickjs::Result<()> {
            let api: JsObject = ctx.globals().get("__ferrored")?;
            api.get::<_, JsFunction>("rejected")?.call((promise, reason, handled))
        };
        // Solo falla si el motor está parando el código (tiempo o memoria), y
        // eso ya da su propio error.
        if tell().is_err() {
            ctx.catch();
        }
    })
}

/// Registra las funciones nativas y deja en `globalThis.__ferrored` lo que
/// devuelve el preludio.
fn install<'js>(ctx: &Ctx<'js>, setup: Setup) -> rquickjs::Result<()> {
    let host = JsObject::new(ctx.clone())?;

    let out = setup.out.clone();
    let memory = setup.memory.clone();
    host.set(
        "send",
        JsFunction::new(ctx.clone(), move |ctx: Ctx<'js>, ports: Vec<usize>, messages: JsValue<'js>| {
            // Primero se convierte todo: si un mensaje no vale, no sale ninguno.
            let Some(Variant::Array(messages)) = from_js(&ctx, messages)? else {
                return Err(Exception::throw_type(&ctx, "se esperaba la lista de mensajes"));
            };
            let mut batch = Vec::with_capacity(messages.len());
            for (port, message) in ports.into_iter().zip(messages) {
                let Variant::Object(object) = message else {
                    return Err(Exception::throw_type(
                        &ctx,
                        "la función ha intentado enviar algo que no es un mensaje",
                    ));
                };
                batch.push(Out::Msg(port, Msg::from_object(object)));
            }
            // El intérprete solo consulta el límite de vez en cuando: aquí se
            // para lo que se ha pasado en pocas instrucciones.
            if over_limit(&ctx, &memory) {
                return Err(Exception::throw_message(&ctx, &memory.error()));
            }
            for item in batch {
                out.push(item);
            }
            Ok(())
        })?,
    )?;

    let out = setup.out;
    let memory = setup.memory.clone();
    host.set(
        "uncaught",
        JsFunction::new(ctx.clone(), {
            let out = out.clone();
            move |error: Exception<'js>| {
                // Pasarse del límite de memoria ya da su propio error.
                if !memory.exceeded() {
                    let text = describe(CaughtError::Exception(error));
                    out.push(Out::Error(format!("promesa rechazada sin capturar: {text}"), None));
                }
            }
        })?,
    )?;
    host.set(
        "error",
        JsFunction::new(ctx.clone(), {
            let out = out.clone();
            move |ctx: Ctx<'js>, text: String, message: JsValue<'js>| {
                let msg = if message.is_null() || message.is_undefined() {
                    None
                } else {
                    Some(Msg::from_object(object_from_js(&ctx, message)?))
                };
                out.push(Out::Error(text, msg));
                rquickjs::Result::Ok(())
            }
        })?,
    )?;
    host.set(
        "status",
        JsFunction::new(ctx.clone(), move |ctx: Ctx<'js>, status: JsValue<'js>| {
            let status = from_js(&ctx, status)?.unwrap_or_default();
            out.push(Out::Status(status));
            rquickjs::Result::Ok(())
        })?,
    )?;

    let (linker, node, memory) = (setup.linker, setup.ctx, setup.memory);
    host.set(
        "linkcall",
        JsFunction::new(ctx.clone(), move |ctx: Ctx<'js>, target: String, message: JsValue<'js>, ms: f64| {
            // La copia se hace ya: lo que la función cambie después no cuenta.
            let msg = Msg::from_object(object_from_js(&ctx, message)?);
            if over_limit(&ctx, &memory) {
                return Err(Exception::throw_message(&ctx, &memory.error()));
            }
            let call = linker.clone().call(node.clone(), target, msg, linkcall::time_limit(ms));
            Ok(Promised(async move { Answer(call.await) }))
        })?,
    )?;

    let label = setup.label;
    host.set(
        "log",
        JsFunction::new(ctx.clone(), move |level: String, text: String| match level.as_str() {
            "error" => error!("[{label}] {text}"),
            "warn" => warn!("[{label}] {text}"),
            "debug" => debug!("[{label}] {text}"),
            "trace" => trace!("[{label}] {text}"),
            _ => info!("[{label}] {text}"),
        })?,
    )?;

    // Si hay microtareas en cola: el preludio lo pregunta para saber si puede
    // entregar el resultado sin pasar por una promesa.
    host.set(
        "jobsPending",
        JsFunction::new(ctx.clone(), |ctx: Ctx<'js>| {
            // SAFETY: el contexto está vivo y bloqueado mientras dura la llamada,
            // y la consulta solo lee la cola de trabajos de su runtime.
            unsafe { qjs::JS_IsJobPending(qjs::JS_GetRuntime(ctx.as_raw().as_ptr())) }
        })?,
    )?;
    // Encola una función como microtarea.
    host.set("defer", JsFunction::new(ctx.clone(), |callback: JsFunction<'js>| callback.defer(()))?)?;

    let env = setup.env;
    host.set(
        "env",
        JsFunction::new(ctx.clone(), move |ctx: Ctx<'js>, name: String| match env.get(&name) {
            Some(value) => to_js(&ctx, &value),
            None => Ok(JsValue::new_undefined(ctx)),
        })?,
    )?;

    host.set(
        "sleep",
        JsFunction::new(
            ctx.clone(),
            Async(|ms: f64| async move {
                let wait = Duration::try_from_secs_f64(ms / 1000.0).unwrap_or(Duration::ZERO);
                tokio::time::sleep(wait).await;
            }),
        )?,
    )?;

    let scopes = (setup.node, setup.flow, setup.global);
    let pick = move |ctx: &Ctx<'js>, scope: &str, store: Option<String>| {
        let context = match scope {
            "flow" => &scopes.1,
            "global" => &scopes.2,
            _ => &scopes.0,
        };
        context
            .store(store.as_deref())
            .map_err(|e| Exception::throw_message(ctx, &format!("{e:#}")))
    };
    host.set(
        "ctxGet",
        JsFunction::new(ctx.clone(), {
            let pick = pick.clone();
            move |ctx: Ctx<'js>, scope: String, store: Option<String>, key: String| {
                match pick(&ctx, &scope, store)?.get(&key) {
                    Some(value) => to_js(&ctx, &value),
                    None => Ok(JsValue::new_undefined(ctx)),
                }
            }
        })?,
    )?;
    host.set(
        "ctxSet",
        JsFunction::new(ctx.clone(), {
            let pick = pick.clone();
            move |ctx: Ctx<'js>, scope: String, store: Option<String>, key: String, value: JsValue<'js>| {
                let context = pick(&ctx, &scope, store)?;
                match from_js(&ctx, value)? {
                    Some(value) => context
                        .set(&key, value)
                        .map_err(|e| Exception::throw_message(&ctx, &format!("{e:#}"))),
                    None => {
                        context.remove(&key);
                        Ok(())
                    }
                }
            }
        })?,
    )?;
    host.set(
        "ctxKeys",
        JsFunction::new(ctx.clone(), move |ctx: Ctx<'js>, scope: String, store: Option<String>| {
            pick(&ctx, &scope, store).map(|context| context.keys())
        })?,
    )?;

    // Copia profunda: ida y vuelta por el tipo de Rust.
    host.set(
        "clone",
        JsFunction::new(ctx.clone(), |ctx: Ctx<'js>, value: JsValue<'js>| {
            match from_js(&ctx, value)? {
                Some(value) => to_js(&ctx, &value),
                None => Ok(JsValue::new_undefined(ctx)),
            }
        })?,
    )?;

    // Lo mínimo para pasar de texto a bytes y al revés (`TextEncoder`/`TextDecoder`).
    host.set(
        "utf8Encode",
        JsFunction::new(ctx.clone(), |ctx: Ctx<'js>, text: String| {
            TypedArray::<u8>::new_copy(ctx, text.as_bytes())
        })?,
    )?;
    host.set(
        "utf8Decode",
        JsFunction::new(ctx.clone(), |ctx: Ctx<'js>, data: JsValue<'js>| {
            match from_js(&ctx, data)? {
                Some(Variant::Bytes(bytes)) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
                _ => Err(Exception::throw_type(&ctx, "se esperaba un Uint8Array o un ArrayBuffer")),
            }
        })?,
    )?;

    buffer::install(ctx, &host)?;
    dates::install(ctx, &host)?;

    let info = JsObject::new(ctx.clone())?;
    info.set("id", setup.id)?;
    info.set("name", setup.name)?;
    info.set("outputs", setup.outputs)?;

    let prelude: JsFunction = ctx.eval(PRELUDE)?;
    let libs = match &setup.fs {
        Some((root, count)) => vec![fs::module(ctx, root, setup.memory_limit)?; *count],
        None => Vec::new(),
    };
    let load = |source: &str| {
        let function = compile(ctx, source)?;
        // Ver `with_libs`.
        if libs.is_empty() { Ok(function) } else { function.call((Rest(libs.clone()),)) }
    };
    let on_message = load(&setup.on_message)?;
    let optional = |source: &Option<String>| match source {
        Some(source) => load(source).map(Some),
        None => Ok(None),
    };
    let on_start = optional(&setup.on_start)?;
    let on_stop = optional(&setup.on_stop)?;
    let api: JsObject = prelude.call((host, info, on_message, on_start, on_stop))?;
    ctx.globals().set("__ferrored", api)
}

/// Llama a `__ferrored.<method>(msg)` y, si devuelve una promesa, espera a
/// que termine.
async fn invoke<'js>(ctx: &Ctx<'js>, method: &str, msg: Option<&Msg>) -> rquickjs::Result<()> {
    let api: JsObject = ctx.globals().get("__ferrored")?;
    let function: JsFunction = api.get(method)?;
    let arg = match msg {
        Some(msg) => Some(object_to_js(ctx, msg.as_object())?),
        None => None,
    };
    let result: JsValue = function.call((arg,))?;
    // Si terminó en el acto, el preludio ya ha entregado el resultado: solo
    // lo hace así cuando no quedan microtareas pendientes.
    if let Some(promise) = result.into_promise() {
        promise.into_future::<JsValue>().await?;
    }
    Ok(())
}

/// El motor de un nodo. Solo lo usa la tarea del nodo.
struct Engine {
    context: AsyncContext,
    runtime: AsyncRuntime,
    deadline: Deadline,
    timeout: Option<Duration>,
    memory: Arc<Memory>,
}

impl Engine {
    async fn new(setup: Setup, timeout: Option<Duration>, memory_limit: Option<usize>) -> Result<Self> {
        let memory = setup.memory.clone();
        let runtime = AsyncRuntime::new_with_alloc(Metered(memory.clone())).map_err(|e| anyhow!("{e}"))?;
        let deadline = Deadline::new();
        let watch = deadline.clone();
        let meter = memory.clone();
        runtime
            .set_interrupt_handler(Some(Box::new(move || watch.expired() || meter.is_over())))
            .await;
        let context = AsyncContext::full(&runtime).await.map_err(|e| anyhow!("{e}"))?;

        context
            .with(move |ctx| install(&ctx, setup).catch(&ctx).map_err(describe))
            .await
            .map_err(|e| anyhow!(e))?;
        runtime.set_host_promise_rejection_tracker(Some(rejection_tracker())).await;
        // El límite empieza aquí: lo anterior depende solo del código del nodo.
        memory.set_limit(memory_limit);

        Ok(Engine { context, runtime, deadline, timeout, memory })
    }

    /// Ejecuta una llamada hasta el final, respetando el tiempo máximo.
    async fn call(&self, method: &'static str, msg: Option<Msg>) -> Result<(), String> {
        self.deadline.arm(self.timeout);
        let memory = self.memory.clone();
        let invocation = self.context.async_with(async move |ctx| {
            invoke(&ctx, method, msg.as_ref()).await.catch(&ctx).map_err(describe)?;
            // Lo que la función deja guardado también cuenta, aunque acabe bien.
            if over_limit(&ctx, &memory) { Err(memory.error()) } else { Ok(()) }
        });
        let outcome = match self.timeout {
            // Corta las esperas asíncronas; los bucles síncronos los corta `Deadline`.
            Some(limit) => tokio::time::timeout(limit, invocation).await.ok(),
            None => Some(invocation.await),
        };
        let expired = self.deadline.expired();
        self.deadline.disarm();

        let failure = match outcome {
            Some(Ok(Ok(()))) => return Ok(()),
            // Sea cual sea el error con el que ha acabado, la causa es esta.
            _ if self.memory.exceeded() => return Err(self.memory.error()),
            Some(Ok(Err(message))) => Some(message),
            Some(Err(job_error)) => Some(job_error.to_string()),
            None => None,
        };
        match failure {
            Some(message) if !expired => Err(message),
            _ => Err(format!(
                "la función ha superado el tiempo máximo de {} s",
                self.timeout.unwrap_or_default().as_secs_f64()
            )),
        }
    }
}

impl Running {
    /// Ejecuta una llamada en el motor y entrega lo que va produciendo. No se
    /// vuelve hasta entregarlo todo: así un destino lento frena también al nodo.
    async fn call(&self, method: &'static str, msg: Option<Msg>, node: &NodeContext) -> Result<(), String> {
        self.outbox.busy.store(true, Ordering::Release);
        let overrun = self.overrun.notified();
        tokio::pin!(overrun);
        let call = self.engine.call(method, msg);
        tokio::pin!(call);
        let result = loop {
            tokio::select! {
                biased;
                result = &mut call => break result,
                _ = &mut overrun => {
                    // La llamada se abandona sin llegar a quitar su hora límite.
                    self.engine.deadline.disarm();
                    break Err(self.engine.memory.error());
                }
                // `node.send` a mitad de la función sale en el acto.
                _ = self.outbox.inline.notified() => self.outbox.deliver(node).await,
            }
        };
        // Se baja la marca antes de entregar: lo que salga a partir de aquí
        // despierta a la tarea de reenvío, y lo anterior se entrega ahora.
        self.outbox.busy.store(false, Ordering::Release);
        self.outbox.deliver(node).await;
        result
    }
}

impl Function {
    /// Pone en marcha un motor nuevo y ejecuta el código de arranque.
    async fn launch(&mut self, ctx: &NodeContext) -> Result<()> {
        let setup = Setup {
            id: ctx.id().to_string(),
            name: ctx.name().to_string(),
            label: ctx.label().to_string(),
            outputs: self.outputs,
            on_message: self.on_message.clone(),
            on_start: self.on_start.clone(),
            on_stop: self.on_stop.clone(),
            fs: self.fs.clone(),
            memory_limit: self.memory_limit,
            out: self.outbox.clone(),
            memory: Memory::new(),
            linker: self.linker.clone(),
            ctx: ctx.clone(),
            node: ctx.node_context(),
            flow: ctx.flow_context(),
            global: ctx.global_context(),
            env: ctx.scopes().env.clone(),
        };
        let engine = Engine::new(setup, self.timeout, self.memory_limit).await?;

        // Entre mensaje y mensaje, avanzan los temporizadores pendientes. La
        // tarea no acaba sola: hay que avisarla de que el motor se ha ido.
        let (alive, gone) = oneshot::channel::<()>();
        let runtime = engine.runtime.clone();
        let memory = engine.memory.clone();
        let overrun = Arc::new(Notify::new());
        let cut = overrun.clone();
        let label = ctx.label().to_string();
        ctx.spawn(async move {
            let drive = async {
                while let Err(e) = runtime.drive().await {
                    if memory.exceeded() {
                        error!("[{label}] {}", memory.error());
                        cut.notify_waiters();
                    } else {
                        error!("[{label}] {e}");
                    }
                }
            };
            tokio::select! {
                _ = gone => {}
                _ = drive => {}
            }
        });

        let running = Running { engine, outbox: self.outbox.clone(), overrun, _alive: alive };
        if self.on_start.is_some()
            && let Err(e) = running.call("init", None, ctx).await
        {
            error!("[{}] error en el código de arranque: {e}", ctx.label());
            // Rehacerlo otra vez llevaría al mismo sitio.
            running.engine.memory.clear();
        }
        self.running = Some(running);
        Ok(())
    }

    /// Si se ha superado el límite de memoria y, aun recogida la basura, el
    /// motor sigue casi lleno, lo cambia por uno nuevo: se pierden las
    /// variables globales de JavaScript y los temporizadores vivos, y se vuelve
    /// a ejecutar el código de arranque. El contexto vive fuera del motor.
    async fn recover(&mut self, ctx: &NodeContext) -> Result<()> {
        if let Some(Running { engine, .. }) = &self.running
            && engine.memory.exceeded()
        {
            engine.runtime.run_gc().await;
            if engine.memory.is_clogged() {
                warn!(
                    "[{}] el motor de JavaScript se ha llenado: se rehace y se pierden sus temporizadores",
                    ctx.label()
                );
                self.running = None;
            } else {
                engine.memory.clear();
            }
        }
        if self.running.is_none() {
            self.launch(ctx).await.context("no se pudo rehacer el motor de JavaScript")?;
        }
        Ok(())
    }
}

#[async_trait]
impl Node for Function {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        // Lo que salga del motor fuera de una llamada se entrega desde aquí.
        let node = ctx.clone();
        let forward = self.outbox.clone();
        ctx.spawn(async move {
            loop {
                forward.wake.notified().await;
                forward.deliver(&node).await;
            }
        });
        self.launch(ctx).await
    }

    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        // Por si se ha llenado en un temporizador desde el último mensaje.
        self.recover(ctx).await?;
        let running = self
            .running
            .as_ref()
            .ok_or_else(|| anyhow!("el motor de JavaScript está parado"))?;
        let result = running.call("run", Some(msg), ctx).await;
        // Ya, sin esperar al siguiente mensaje: así se devuelve la memoria.
        if let Err(e) = self.recover(ctx).await {
            error!("[{}] {e:#}", ctx.label());
        }
        result.map_err(|message| anyhow!(message))
    }

    async fn stop(&mut self, ctx: &NodeContext) -> Result<()> {
        let (Some(running), Some(_)) = (&self.running, &self.on_stop) else {
            // El motor se va con el nodo, y con él las llamadas pendientes.
            return Ok(());
        };
        // Los demás nodos también paran: esperar su respuesta no tiene sentido,
        // y el código de parada podría estar esperándola.
        self.linker.close();
        running
            .call("stop", None, ctx)
            .await
            .map_err(|message| anyhow!("en el código de parada: {message}"))
    }
}
