//! `link in`, `link out` y `link call`: enlaces entre pestañas, como los nodos
//! del núcleo de Node-RED (`60-link.js`).
//!
//! Un `link out` en modo enlace es un cable más: `Flow` ya le ha puesto en
//! `wires` los `link in` con los que está enlazado, y `link in` solo reenvía.
//!
//! `link call` manda el mensaje a un `link in` y espera a que un `link out` en
//! modo «return» lo devuelva. Quién llamó va en el propio mensaje, en la pila
//! `msg._linkSource`, así que las llamadas se pueden anidar. La respuesta no la
//! envía el `link out`: la deja en la cola del `link call`, que la entrega
//! desde su propia tarea. Si la enviara él, dos llamadas seguidas al mismo
//! flujo podrían bloquearse entre sí con las entradas llenas.
//!
//! El `function` también llama, con `node.linkcall`: usa los mismos destinos y
//! la misma pila (ver `function/linkcall.rs`).

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value as Json;
use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;
use tracing::warn;

use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::to_js_string;
use crate::variant;
use crate::variant::Variant;

/// Segundos que espera un `link call` si no se dice otra cosa.
const DEFAULT_TIMEOUT: f64 = 30.0;

/// El mayor tiempo que admite un temporizador de Node.js (2³¹−1 ms).
const MAX_TIMEOUT: f64 = 2_147_483.647;

/// Respuestas sin entregar con las que un `link call` deja de aceptar
/// mensajes, para que un destino lento frene también a quien le envía.
const MAX_READY: usize = 256;

/// Un nodo que llama a un `link in` y al que un `link out` devuelve el mensaje.
pub(super) trait Returns: Send + Sync {
    /// Recibe la respuesta a la llamada `event`. No puede esperar: quien
    /// responde es la tarea del `link out`.
    fn respond(&self, event: &str, msg: Msg);

    /// Cuántas llamadas esperan respuesta.
    #[cfg(test)]
    fn pending(&self) -> usize;
}

/// Los nodos que hacen llamadas, por id: así los encuentra un `link out`.
type Callers = Mutex<HashMap<String, Arc<dyn Returns>>>;

pub(super) fn callers(ctx: &NodeContext) -> Arc<Callers> {
    ctx.shared("link call", Callers::default)
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Deserialize)]
struct OutConfig {
    #[serde(default)]
    mode: Option<String>,
}

struct LinkOut {
    /// Devuelve la respuesta a quien llamó, en vez de seguir los enlaces.
    returns: bool,
    /// Lo que Node-RED deja en `msg._event`.
    event: String,
}

/// Construye un `link out`.
pub fn build_out(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: OutConfig = cfg.parse()?;
    let returns = match c.mode.as_deref() {
        None | Some("" | "link") => false,
        Some("return") => true,
        Some(other) => bail!("modo de link out no soportado: «{other}»"),
    };
    Ok(Box::new(LinkOut {
        returns,
        event: format!("node:{}", cfg.id),
    }))
}

#[async_trait]
impl Node for LinkOut {
    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        msg.set("_event", self.event.as_str())?;
        if !self.returns {
            ctx.send(msg).await;
            return Ok(());
        }
        if let Some((caller, event)) = pop_caller(&mut msg, ctx) {
            caller.respond(&event, msg);
        } else {
            let text = "no se sabe a qué link call devolver el mensaje: no viene de ninguno";
            warn!("[{}] {text}", ctx.label());
            ctx.publish(
                "debug",
                || variant!({"id": ctx.id(), "name": ctx.name(), "level": 30, "msg": text}),
            );
        }
        Ok(())
    }
}

/// Apunta en la pila del mensaje una llamada nueva: el nodo que la hace y el id
/// que le pone.
pub(super) fn push_caller(msg: &mut Msg, node: &str, event: &str) -> Result<()> {
    let source = variant!({"id": event, "node": node});
    let stack = match msg.remove("_linkSource") {
        Some(Variant::Array(mut stack)) => {
            stack.push(source);
            stack
        }
        None | Some(Variant::Null) => vec![source],
        Some(other) => bail!("msg._linkSource debe ser un array, no {other}"),
    };
    msg.set("_linkSource", Variant::Array(stack))
}

/// Saca de la pila del mensaje la última llamada: el nodo que la hizo, si
/// sigue en marcha, y el id que le puso.
fn pop_caller(msg: &mut Msg, ctx: &NodeContext) -> Option<(Arc<dyn Returns>, String)> {
    let mut stack = match msg.remove("_linkSource")? {
        Variant::Array(stack) => stack,
        other => {
            let _ = msg.set("_linkSource", other);
            return None;
        }
    };
    let last = stack.pop();
    if !stack.is_empty() {
        let _ = msg.set("_linkSource", Variant::Array(stack));
    }
    let last = last?;
    let node = last.get("node")?.as_str()?;
    let event = last.get("id")?.as_str()?.to_string();
    let caller = lock(&callers(ctx)).get(node).cloned()?;
    Some((caller, event))
}

#[derive(Deserialize)]
struct CallConfig {
    /// Un id o una lista con uno.
    #[serde(default)]
    links: Json,
    #[serde(default, rename = "linkType")]
    link_type: Option<String>,
    #[serde(default)]
    timeout: Json,
}

/// Un `link in` al que se puede llamar.
struct Target {
    id: String,
    /// Su nombre o, si no tiene, su id.
    name: String,
    /// Está en la misma pestaña, o en la misma instancia de un subflujo, que
    /// quien llama.
    near: bool,
    /// Está en un subflujo: desde fuera no se encuentra por su nombre.
    nested: bool,
}

/// Los `link in` a los que puede llamar un nodo.
pub(super) struct Targets(Vec<Target>);

impl Targets {
    /// Todos los del flujo, vistos desde el nodo `cfg`.
    pub(super) fn of(cfg: &NodeConfig) -> Self {
        let targets = cfg
            .flow_nodes()
            .filter(|node| node.kind == "link in")
            .map(|node| Target {
                id: node.id.clone(),
                name: if node.name.is_empty() {
                    node.id.clone()
                } else {
                    node.name.clone()
                },
                near: node.z == cfg.z,
                nested: node.alias.is_some(),
            })
            .collect();
        Targets(targets)
    }

    /// Quita los deshabilitados: no cuentan, ni para dudar entre dos nombres.
    pub(super) fn retain_running(&mut self, ctx: &NodeContext) {
        self.0.retain(|target| ctx.is_running(&target.id));
    }

    /// Busca un destino como Node-RED: por id y, si se pide, por nombre,
    /// primero en la pestaña de quien llama y luego en todas. Solo vale si no
    /// hay duda.
    pub(super) fn find(&self, wanted: &str, by_name: bool) -> Result<&str> {
        if let Some(target) = self.0.iter().find(|t| t.id == wanted) {
            return Ok(&target.id);
        }
        if by_name && !wanted.is_empty() {
            let named = || self.0.iter().filter(|t| t.name == wanted);
            let mut near = named().filter(|t| t.near);
            if let (Some(target), None) = (near.next(), near.next()) {
                return Ok(&target.id);
            }
            let mut all = named().filter(|t| !t.nested);
            match (all.next(), all.next()) {
                (Some(target), None) => return Ok(&target.id),
                (Some(_), Some(_)) => bail!("hay varios nodos link in con el nombre «{wanted}»"),
                _ => {}
            }
        }
        bail!("no se encuentra el nodo link in «{wanted}»")
    }
}

struct LinkCall {
    /// El id del `link in` elegido; `None` si se lee de `msg.target`.
    fixed: Option<String>,
    timeout: Duration,
    targets: Targets,
    calls: u64,
    caller: Option<Arc<Caller>>,
}

/// Valida la configuración de un `link call` y lo construye.
pub fn build_call(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: CallConfig = cfg.parse()?;
    let fixed = match c.link_type.as_deref() {
        Some("dynamic") => None,
        None | Some("" | "static") => {
            let id = c.links.get(0).unwrap_or(&c.links).as_str();
            Some(id.unwrap_or_default().to_string())
        }
        Some(other) => bail!("tipo de enlace no soportado: «{other}»"),
    };
    Ok(Box::new(LinkCall {
        fixed,
        timeout: parse_timeout(&c.timeout)?,
        targets: Targets::of(cfg),
        calls: 0,
        caller: None,
    }))
}

/// Los segundos del campo `timeout`; vacío o el número 0, el valor por defecto.
fn parse_timeout(raw: &Json) -> Result<Duration> {
    let secs = match raw {
        Json::Null => DEFAULT_TIMEOUT,
        Json::Number(n) if n.as_f64() == Some(0.0) => DEFAULT_TIMEOUT,
        Json::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Json::String(s) if s.trim().is_empty() => DEFAULT_TIMEOUT,
        Json::String(s) => s.trim().parse().unwrap_or(f64::NAN),
        _ => f64::NAN,
    };
    if !(0.0..=MAX_TIMEOUT).contains(&secs) {
        bail!("tiempo máximo no válido: {raw}");
    }
    Duration::try_from_secs_f64(secs).with_context(|| format!("tiempo máximo no válido: {raw}"))
}

impl LinkCall {
    /// El destino de un mensaje: el elegido o, si es dinámico, el que diga.
    fn find(&self, msg: &Msg) -> Result<&str> {
        if let Some(id) = &self.fixed {
            return self.targets.find(id, false);
        }
        let wanted = match msg.get("target") {
            Some(target @ (Variant::String(_) | Variant::Number(_))) => to_js_string(target),
            _ => String::new(),
        };
        self.targets.find(&wanted, true)
    }
}

/// Una llamada que espera su respuesta.
struct Pending {
    event: String,
    deadline: Instant,
    /// El mensaje como entró, para el error si no hay respuesta.
    msg: Msg,
}

/// Una respuesta por entregar.
struct Response {
    msg: Msg,
    /// Es la de una llamada pendiente, y no una tardía o repetida.
    completes: bool,
}

/// La parte de un `link call` que ven los `link out`.
struct Caller {
    /// Por número de llamada. Como todas esperan lo mismo, la primera es
    /// también la primera en caducar.
    pending: Mutex<BTreeMap<u64, Pending>>,
    /// Hay una llamada pendiente donde no había ninguna.
    called: Notify,
    responses: mpsc::UnboundedSender<Response>,
    /// Cuántas respuestas hay sin entregar.
    ready: AtomicUsize,
    delivered: Notify,
}

impl Returns for Caller {
    /// Encola la respuesta. Como en Node-RED, una que llega tarde o repetida
    /// sale igualmente, pero ya no completa nada.
    fn respond(&self, event: &str, msg: Msg) {
        let completes = self.forget(event).is_some();
        self.ready.fetch_add(1, Ordering::Relaxed);
        // Solo falla durante la parada, cuando ya no hay a quién entregarla.
        let _ = self.responses.send(Response { msg, completes });
    }

    #[cfg(test)]
    fn pending(&self) -> usize {
        lock(&self.pending).len()
    }
}

impl Caller {
    /// Quita una llamada de las pendientes, si lo estaba.
    fn forget(&self, event: &str) -> Option<Pending> {
        let number = event.get(event.len().checked_sub(16)?..)?;
        let number = u64::from_str_radix(number, 16).ok()?;
        let mut pending = lock(&self.pending);
        if pending.get(&number)?.event != event {
            return None;
        }
        pending.remove(&number)
    }

    fn add(&self, number: u64, call: Pending) {
        let mut pending = lock(&self.pending);
        if pending.is_empty() {
            self.called.notify_one();
        }
        pending.insert(number, call);
    }

    /// Cuándo caduca la primera llamada pendiente.
    fn next_deadline(&self) -> Option<Instant> {
        let pending = lock(&self.pending);
        pending.first_key_value().map(|(_, call)| call.deadline)
    }

    /// Saca una llamada caducada, si la hay.
    fn pop_expired(&self) -> Option<Pending> {
        let mut pending = lock(&self.pending);
        let first = pending.first_entry()?;
        (first.get().deadline <= Instant::now()).then(|| first.remove())
    }

    /// Da por fallidas las llamadas que agotan su tiempo.
    async fn expire(&self, ctx: &NodeContext) {
        loop {
            match self.next_deadline() {
                None => self.called.notified().await,
                Some(deadline) => tokio::time::sleep_until(deadline).await,
            }
            while let Some(call) = self.pop_expired() {
                // El texto es el de Node-RED: hay flujos que lo comparan.
                ctx.error("timeout", Some(call.msg)).await;
            }
        }
    }

    /// Entrega las respuestas, en el orden en que llegaron.
    async fn deliver(&self, mut responses: mpsc::UnboundedReceiver<Response>, ctx: &NodeContext) {
        while let Some(Response { msg, completes }) = responses.recv().await {
            let done = (completes && ctx.completion_observed()).then(|| msg.clone());
            ctx.send(msg).await;
            if let Some(msg) = done {
                ctx.complete(msg).await;
            }
            self.ready.fetch_sub(1, Ordering::Relaxed);
            self.delivered.notify_one();
        }
    }
}

#[async_trait]
impl Node for LinkCall {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        self.targets.retain_running(ctx);

        let (responses, queue) = mpsc::unbounded_channel();
        let caller = Arc::new(Caller {
            pending: Mutex::default(),
            called: Notify::new(),
            responses,
            ready: AtomicUsize::new(0),
            delivered: Notify::new(),
        });
        lock(&callers(ctx)).insert(ctx.id().to_string(), caller.clone());
        self.caller = Some(caller.clone());

        let (node, timer) = (ctx.clone(), caller.clone());
        ctx.spawn(async move { timer.expire(&node).await });
        let node = ctx.clone();
        ctx.spawn(async move { caller.deliver(queue, &node).await });
        Ok(())
    }

    fn completes_later(&self) -> bool {
        true
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let target = self.find(&msg)?.to_string();
        let caller = self.caller.as_ref().context("el nodo no ha arrancado")?;
        while caller.ready.load(Ordering::Relaxed) >= MAX_READY {
            caller.delivered.notified().await;
        }

        let original = msg.clone();
        let event = format!("{:012x}{:016x}", fastrand::u64(..1 << 48), self.calls);
        push_caller(&mut msg, ctx.id(), &event)?;

        // Antes de enviar: la respuesta puede llegar mientras tanto.
        let deadline = Instant::now() + self.timeout;
        let call = Pending {
            event: event.clone(),
            deadline,
            msg: original,
        };
        caller.add(self.calls, call);
        self.calls += 1;

        // El tiempo máximo cuenta también para entrar en el destino: así, un
        // flujo que se llama a sí mismo no se queda bloqueado para siempre. Si
        // se agota, el error lo da `expire`, como el de cualquier otra llamada.
        let sent = tokio::time::timeout_at(deadline, ctx.deliver(&target, msg)).await;
        if sent == Ok(false) && caller.forget(&event).is_some() {
            bail!("no se encuentra el nodo link in «{target}»");
        }
        Ok(())
    }

    async fn stop(&mut self, _ctx: &NodeContext) -> Result<()> {
        // Parar no es agotar el tiempo: lo pendiente se olvida sin más.
        if let Some(caller) = &self.caller {
            lock(&caller.pending).clear();
        }
        Ok(())
    }
}
