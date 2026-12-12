//! `function`: ejecuta JavaScript del usuario con QuickJS.
//!
//! Cada nodo tiene su propio motor, y una única tarea habla con él: ejecuta
//! los mensajes de uno en uno y, entre mensaje y mensaje, mantiene vivos los
//! temporizadores. Los valores cruzan la frontera Rust/JS convertidos
//! directamente (ver `convert`): los bytes son `Uint8Array` al otro lado.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use rquickjs::context::EvalOptions;
use rquickjs::function::Async;
use rquickjs::{
    AsyncContext, AsyncRuntime, CatchResultExt, CaughtError, Ctx, Exception,
    Function as JsFunction, Object as JsObject, Promise, TypedArray, Value as JsValue,
};
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, error, info, trace, warn};

use crate::context::Context;
use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::variant::Variant;

mod convert;
use convert::{from_js, object_from_js, object_to_js, to_js};

const PRELUDE: &str = include_str!("prelude.js");

/// Nombre de «fichero» con el que se compila el código del usuario, para
/// reconocer en las trazas de error qué líneas son suyas.
const USER_CODE: &str = "<function>";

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
    /// Módulos de npm que el nodo quiere importar.
    #[serde(default)]
    libs: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    outputs: Option<f64>,
    /// Segundos máximos por mensaje; 0 o ausente, sin límite.
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    timeout: Option<f64>,
}

struct Function {
    /// El código del usuario, ya envuelto en una función asíncrona.
    on_message: String,
    on_start: Option<String>,
    on_stop: Option<String>,
    outputs: usize,
    timeout: Option<Duration>,
    /// Vías hacia la tarea del motor y hacia la de reenvío; existen tras `start`.
    running: Option<Running>,
}

struct Running {
    jobs: mpsc::Sender<Job>,
    out: mpsc::UnboundedSender<Out>,
}

type Done = oneshot::Sender<Result<(), String>>;

/// Encargos para la tarea del motor.
enum Job {
    Run { msg: Msg, done: Done },
    /// Ejecutar el código «al parar»; después el motor no atiende nada más.
    Stop { done: Done },
}

/// Lo que sale del motor camino de los cables o de los nodos que escuchan.
enum Out {
    Msg(usize, Msg),
    /// `node.error(texto, msg)`.
    Error(String, Option<Msg>),
    /// `node.status(estado)`.
    Status(Variant),
    /// Marca de «todo lo anterior ya está entregado».
    Flush(oneshot::Sender<()>),
}

pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    if !c.libs.is_empty() {
        bail!("los módulos externos (npm) de function no están soportados");
    }

    let on_message = wrap("msg, node, context, flow, global, env, RED", &c.func);
    check_syntax(&on_message).context("error de sintaxis en la función")?;
    let on_start = (!c.initialize.trim().is_empty())
        .then(|| wrap("node, context, flow, global, env, RED", &c.initialize));
    if let Some(source) = &on_start {
        check_syntax(source).context("error de sintaxis en el código de arranque")?;
    }
    let on_stop = (!c.finalize.trim().is_empty())
        .then(|| wrap("node, context, flow, global, env, RED", &c.finalize));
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
        running: None,
    }))
}

/// El código del usuario es el cuerpo de una función asíncrona, así que puede
/// usar `return` y `await`. Va en la misma línea que la cabecera para que los
/// números de línea de los errores coincidan con los del editor.
fn wrap(params: &str, code: &str) -> String {
    format!("(async function ({params}) {{{code}\n}})")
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
    out: mpsc::UnboundedSender<Out>,
    node: Context,
    flow: Context,
    global: Context,
}

/// Registra las funciones nativas y deja en `globalThis.__ferrored` lo que
/// devuelve el preludio.
fn install<'js>(ctx: &Ctx<'js>, setup: Setup) -> rquickjs::Result<()> {
    let host = JsObject::new(ctx.clone())?;

    let out = setup.out.clone();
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
            for item in batch {
                let _ = out.send(item);
            }
            Ok(())
        })?,
    )?;

    let out = setup.out;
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
                let _ = out.send(Out::Error(text, msg));
                rquickjs::Result::Ok(())
            }
        })?,
    )?;
    host.set(
        "status",
        JsFunction::new(ctx.clone(), move |ctx: Ctx<'js>, status: JsValue<'js>| {
            let status = from_js(&ctx, status)?.unwrap_or_default();
            let _ = out.send(Out::Status(status));
            rquickjs::Result::Ok(())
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

    host.set(
        "env",
        JsFunction::new(ctx.clone(), |name: String| std::env::var(name).ok())?,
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
    let pick = move |scope: &str| match scope {
        "flow" => scopes.1.clone(),
        "global" => scopes.2.clone(),
        _ => scopes.0.clone(),
    };
    host.set(
        "ctxGet",
        JsFunction::new(ctx.clone(), {
            let pick = pick.clone();
            move |ctx: Ctx<'js>, scope: String, key: String| match pick(&scope).get(&key) {
                Some(value) => to_js(&ctx, &value),
                None => Ok(JsValue::new_undefined(ctx)),
            }
        })?,
    )?;
    host.set(
        "ctxSet",
        JsFunction::new(ctx.clone(), {
            let pick = pick.clone();
            move |ctx: Ctx<'js>, scope: String, key: String, value: JsValue<'js>| {
                let context = pick(&scope);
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
        JsFunction::new(ctx.clone(), move |scope: String| pick(&scope).keys())?,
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

    let info = JsObject::new(ctx.clone())?;
    info.set("id", setup.id)?;
    info.set("name", setup.name)?;
    info.set("outputs", setup.outputs)?;

    let prelude: JsFunction = ctx.eval(PRELUDE)?;
    let on_message = compile(ctx, &setup.on_message)?;
    let optional = |source: &Option<String>| match source {
        Some(source) => compile(ctx, source).map(Some),
        None => Ok(None),
    };
    let on_start = optional(&setup.on_start)?;
    let on_stop = optional(&setup.on_stop)?;
    let api: JsObject = prelude.call((host, info, on_message, on_start, on_stop))?;
    ctx.globals().set("__ferrored", api)
}

/// Llama a `__ferrored.<method>(msg)` y espera a que termine su promesa.
async fn invoke<'js>(ctx: &Ctx<'js>, method: &str, msg: Option<&Msg>) -> rquickjs::Result<()> {
    let api: JsObject = ctx.globals().get("__ferrored")?;
    let function: JsFunction = api.get(method)?;
    let arg = match msg {
        Some(msg) => Some(object_to_js(ctx, msg.as_object())?),
        None => None,
    };
    let promise: Promise = function.call((arg,))?;
    promise.into_future::<JsValue>().await?;
    Ok(())
}

/// El motor de un nodo. Solo lo usa la tarea que lo posee.
struct Engine {
    context: AsyncContext,
    runtime: AsyncRuntime,
    deadline: Deadline,
    timeout: Option<Duration>,
    has_start_code: bool,
    label: String,
}

impl Engine {
    async fn new(setup: Setup, timeout: Option<Duration>) -> Result<Self> {
        let runtime = AsyncRuntime::new().map_err(|e| anyhow!("{e}"))?;
        let deadline = Deadline::new();
        let watch = deadline.clone();
        runtime
            .set_interrupt_handler(Some(Box::new(move || watch.expired())))
            .await;
        let context = AsyncContext::full(&runtime).await.map_err(|e| anyhow!("{e}"))?;

        let has_start_code = setup.on_start.is_some();
        let label = setup.label.clone();
        context
            .with(move |ctx| install(&ctx, setup).catch(&ctx).map_err(describe))
            .await
            .map_err(|e| anyhow!(e))?;

        Ok(Engine { context, runtime, deadline, timeout, has_start_code, label })
    }

    /// Ejecuta una llamada hasta el final, respetando el tiempo máximo.
    async fn call(&self, method: &'static str, msg: Option<Msg>) -> Result<(), String> {
        self.deadline.arm(self.timeout);
        let invocation = self.context.async_with(async move |ctx| {
            invoke(&ctx, method, msg.as_ref()).await.catch(&ctx).map_err(describe)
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

    async fn run(self, mut jobs: mpsc::Receiver<Job>) {
        if self.has_start_code
            && let Err(e) = self.call("init", None).await
        {
            error!("[{}] error en el código de arranque: {e}", self.label);
        }
        loop {
            tokio::select! {
                biased;
                job = jobs.recv() => match job {
                    Some(Job::Run { msg, done }) => {
                        let _ = done.send(self.call("run", Some(msg)).await);
                    }
                    Some(Job::Stop { done }) => {
                        let _ = done.send(self.call("stop", None).await);
                        break;
                    }
                    None => break,
                },
                // Sin mensajes que atender, avanzan los temporizadores pendientes.
                driven = self.runtime.drive() => {
                    if let Err(e) = driven {
                        error!("[{}] {e}", self.label);
                    }
                }
            }
        }
    }
}

#[async_trait]
impl Node for Function {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        let (out_tx, mut out_rx) = mpsc::unbounded_channel();
        let (jobs_tx, jobs_rx) = mpsc::channel(1);

        let setup = Setup {
            id: ctx.id().to_string(),
            name: ctx.name().to_string(),
            label: ctx.label().to_string(),
            outputs: self.outputs,
            on_message: self.on_message.clone(),
            on_start: self.on_start.clone(),
            on_stop: self.on_stop.clone(),
            out: out_tx.clone(),
            node: ctx.node_context(),
            flow: ctx.flow_context(),
            global: ctx.global_context(),
        };
        let engine = Engine::new(setup, self.timeout).await?;
        ctx.spawn(engine.run(jobs_rx));

        // Una sola tarea entrega a los cables, en el orden en que salió del motor.
        let node = ctx.clone();
        ctx.spawn(async move {
            while let Some(item) = out_rx.recv().await {
                match item {
                    Out::Msg(port, msg) => node.send_to(port, msg).await,
                    Out::Error(text, msg) => node.error(&text, msg).await,
                    Out::Status(status) => node.status(status).await,
                    Out::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        });

        self.running = Some(Running { jobs: jobs_tx, out: out_tx });
        Ok(())
    }

    async fn on_msg(&mut self, msg: Msg, _ctx: &NodeContext) -> Result<()> {
        let stopped = || anyhow!("el motor de JavaScript está parado");
        let running = self.running.as_ref().ok_or_else(stopped)?;

        let (done_tx, done_rx) = oneshot::channel();
        running
            .jobs
            .send(Job::Run { msg, done: done_tx })
            .await
            .map_err(|_| stopped())?;
        let result = done_rx.await.map_err(|_| stopped())?;

        // No se acepta el siguiente mensaje hasta entregar lo que produjo este:
        // así un destino lento frena también a los nodos function.
        let (flushed_tx, flushed_rx) = oneshot::channel();
        if running.out.send(Out::Flush(flushed_tx)).is_ok() {
            let _ = flushed_rx.await;
        }

        result.map_err(|message| anyhow!(message))
    }

    async fn stop(&mut self, _ctx: &NodeContext) -> Result<()> {
        let (Some(running), Some(_)) = (&self.running, &self.on_stop) else {
            return Ok(());
        };
        // Se pone a la cola: si el motor aún está con un mensaje, lo termina antes.
        let (done_tx, done_rx) = oneshot::channel();
        if running.jobs.send(Job::Stop { done: done_tx }).await.is_err() {
            bail!("el motor de JavaScript ya estaba parado");
        }
        match done_rx.await {
            Ok(result) => result.map_err(|message| anyhow!("en el código de parada: {message}")),
            Err(_) => bail!("el motor de JavaScript se paró antes de terminar"),
        }
    }
}
