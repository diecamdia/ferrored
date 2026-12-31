//! El motor: una tarea de tokio por nodo y un canal acotado por entrada.

use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::{error, warn};

use crate::context::{Context, ContextStores, Scopes};
use crate::flow::{Flow, NodeConfig};
use crate::listeners::{self, Listeners};
use crate::msg::Msg;
use crate::nodes;
use crate::subflow::{self, Role};
use crate::value::to_js_string;
use crate::variant::{Object, Variant};
use crate::variant;

/// Mensajes que puede acumular la entrada de un nodo antes de frenar a quien
/// le envía. Ojo: con canales acotados, un bucle en el flujo que multiplique
/// mensajes puede bloquearse; Node-RED, en cambio, encola sin límite.
const CHANNEL_CAPACITY: usize = 256;

/// Mensajes que un nodo saca de su entrada de una vez, para atenderlos después
/// de uno en uno. Con la entrada llena, sacarlos de uno en uno deja un hueco
/// por mensaje, y cada hueco despierta a quien estaba esperando para enviar,
/// casi siempre en otro hilo: costaba más que el trabajo de un nodo sencillo.
const BATCH: usize = 64;

/// Tiempo que se le da a cada nodo para terminar su parada.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// Veces que un mismo mensaje puede fallar en un mismo nodo y volver a él a
/// través de un `catch` antes de cortar el bucle.
const MAX_CATCHES: u64 = 10;

/// Cada cuánto se guardan los almacenes de contexto persistentes.
const FLUSH_INTERVAL: Duration = Duration::from_secs(30);

/// Lo que implementa cada tipo de nodo.
#[async_trait]
pub trait Node: Send + 'static {
    /// Se llama una vez al desplegar, antes de recibir ningún mensaje. Aquí se
    /// lanzan temporizadores o tareas propias con [`NodeContext::spawn`].
    async fn start(&mut self, _ctx: &NodeContext) -> Result<()> {
        Ok(())
    }

    /// Se llama con cada mensaje que entra, de uno en uno y en orden. Un error
    /// descarta el mensaje y llega a los nodos `catch` que escuchen a este.
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()>;

    /// Se llama una vez al parar el runtime, cuando el nodo ya no recibe
    /// mensajes. Sus tareas auxiliares siguen vivas hasta que termina.
    async fn stop(&mut self, _ctx: &NodeContext) -> Result<()> {
        Ok(())
    }

    /// El mensaje no está terminado cuando [`on_msg`](Self::on_msg) acaba
    /// bien: el nodo avisa él mismo después, con [`NodeContext::complete`].
    fn completes_later(&self) -> bool {
        false
    }
}

/// Lo que un nodo necesita del runtime: su identidad y sus salidas.
#[derive(Clone)]
pub struct NodeContext {
    inner: Arc<ContextInner>,
}

struct ContextInner {
    id: String,
    kind: String,
    name: String,
    label: String,
    /// Por cada puerto de salida, las entradas de los nodos conectados.
    outputs: Vec<Vec<mpsc::Sender<Msg>>>,
    /// La entrada de cada nodo en marcha, por id.
    inputs: Arc<HashMap<String, mpsc::Sender<Msg>>>,
    cancel: CancellationToken,
    /// Su contexto propio, el de su pestaña y el global.
    scopes: Scopes,
    /// Los `catch`, `status` y `complete` que escuchan a este nodo.
    listeners: Listeners,
    shared: Arc<Shared>,
    events: Option<Events>,
    /// En un subflujo: su id en la plantilla, la instancia y cómo se llega a ella.
    place: Option<(String, String, String)>,
}

/// Quien observa el runtime desde fuera, como el editor de Node-RED: recibe
/// cada evento con su tema (`status/<id>`, `debug`) y sus datos.
pub type Events = Arc<dyn Fn(&str, Variant) + Send + Sync>;

/// Recursos que comparten varios nodos de un mismo despliegue, como la
/// conexión a un broker MQTT o las sesiones TCP abiertas.
type Shared = Mutex<HashMap<String, Arc<dyn Any + Send + Sync>>>;

impl NodeContext {
    pub fn id(&self) -> &str {
        &self.inner.id
    }

    /// Nombre que se le dio al nodo en el editor; vacío si no tiene.
    pub fn name(&self) -> &str {
        &self.inner.name
    }

    /// Nombre del nodo o, si no tiene, `tipo:id`.
    pub fn label(&self) -> &str {
        &self.inner.label
    }

    /// Los tres ámbitos de contexto del nodo.
    pub fn scopes(&self) -> &Scopes {
        &self.inner.scopes
    }

    /// Datos privados del nodo, que sobreviven de un mensaje a otro.
    pub fn node_context(&self) -> Context {
        self.inner.scopes.node.clone()
    }

    /// Datos compartidos por los nodos de la misma pestaña.
    pub fn flow_context(&self) -> Context {
        self.inner.scopes.flow.clone()
    }

    /// Datos compartidos por todos los nodos.
    pub fn global_context(&self) -> Context {
        self.inner.scopes.global.clone()
    }

    /// Envía por el primer puerto de salida.
    pub async fn send(&self, msg: Msg) {
        self.send_to(0, msg).await;
    }

    /// Envía por un puerto a todos los nodos conectados a él. Cada destino
    /// recibe su propia copia; si el destino está saturado, espera.
    pub async fn send_to(&self, port: usize, msg: Msg) {
        let Some((last, rest)) = self.inner.outputs.get(port).and_then(|t| t.split_last()) else {
            return;
        };
        for tx in rest {
            let _ = tx.send(msg.clone()).await;
        }
        let _ = last.send(msg).await;
    }

    /// Hay un nodo en marcha con ese id.
    pub fn is_running(&self, node_id: &str) -> bool {
        self.inner.inputs.contains_key(node_id)
    }

    /// Entrega un mensaje en la entrada de otro nodo sin que haya un cable,
    /// como `RED.nodes.getNode(id).receive(msg)`. Si está saturado, espera.
    /// Devuelve `false` si no hay ningún nodo en marcha con ese id.
    pub async fn deliver(&self, node_id: &str, msg: Msg) -> bool {
        match self.inner.inputs.get(node_id) {
            Some(tx) => tx.send(msg).await.is_ok(),
            None => false,
        }
    }

    /// Informa de un error, como `node.error()` en Node-RED. Si se indica el
    /// mensaje que lo provocó, lo reciben los `catch` que escuchan a este nodo;
    /// si no hay mensaje o nadie lo recoge, queda en el log.
    pub async fn error(&self, text: &str, msg: Option<Msg>) {
        let caught = match msg {
            Some(msg) => self.send_to_catchers(text, msg).await,
            None => false,
        };
        if !caught {
            error!("[{}] {text}", self.label());
        }
        // Como el log de errores de Node-RED, que acaba en la barra de depuración.
        self.publish("debug", || {
            variant!({"id": self.id(), "name": self.name(), "level": 20, "msg": text})
        });
    }

    async fn send_to_catchers(&self, text: &str, mut msg: Msg) -> bool {
        let catchers = &self.inner.listeners.catch;
        if catchers.is_empty() {
            return false;
        }

        let mut count = 1;
        if let Some(source) = msg.get("error.source")
            && source.get("id").and_then(Variant::as_str) == Some(self.id())
        {
            count = source.get("count").and_then(Variant::as_u64).unwrap_or(0) + 1;
            if count >= MAX_CATCHES {
                warn!("[{}] el mensaje ha superado el máximo de capturas", self.label());
                return false;
            }
        }

        // Un error anterior que viajara en el mensaje se conserva en `_error`.
        let previous = msg.remove("error");
        let error = variant!({
            "message": text,
            "source": {"id": self.id(), "type": self.inner.kind, "name": self.name(), "count": count},
        });
        if let Some(previous) = previous {
            let _ = msg.set("_error", previous);
        }
        let _ = msg.set("error", error);

        let mut caught = false;
        for catcher in catchers {
            if catcher.uncaught && caught {
                continue;
            }
            let _ = catcher.tx.send(msg.clone()).await;
            caught = true;
        }
        caught
    }

    /// Publica un evento para quien observe el runtime (ver [`Events`]). Si
    /// nadie observa, no hace nada.
    pub fn publish(&self, topic: &str, data: impl FnOnce() -> Variant) {
        let Some(events) = &self.inner.events else {
            return;
        };
        let mut data = data();
        // Lo que se ve en la depuración dice de qué subflujo viene, con los
        // campos de Node-RED: el editor no conoce los ids de las copias.
        if topic == "debug"
            && let Some((alias, z, path)) = &self.inner.place
            && let Variant::Object(data) = &mut data
        {
            for (key, value) in [("_alias", alias), ("z", z), ("path", path)] {
                data.insert(key.to_string(), Variant::from(value.as_str()));
            }
        }
        events(topic, data);
    }

    /// Hay alguien observando el runtime desde fuera.
    pub fn observed(&self) -> bool {
        self.inner.events.is_some()
    }

    /// Publica el estado del nodo, como `node.status()` en Node-RED: un objeto
    /// `{fill, shape, text}`, o un valor suelto que hace de texto. Lo reciben
    /// los nodos `status` que escuchan a este y, como evento `status/<id>`,
    /// quien observe el runtime.
    pub async fn status(&self, status: impl Into<Variant>) {
        let targets = &self.inner.listeners.status;
        if targets.is_empty() && !self.observed() {
            return;
        }
        let mut status = match status.into() {
            Variant::Object(map) => map,
            Variant::Null => Object::new(),
            other => Object::from_iter([("text".to_string(), other)]),
        };
        if let Some(text) = status.get_mut("text")
            && !text.is_string()
        {
            *text = Variant::String(to_js_string(text));
        }
        self.publish(&format!("status/{}", self.id()), || Variant::Object(status.clone()));
        if targets.is_empty() {
            return;
        }
        status.insert(
            "source".to_string(),
            variant!({"id": self.id(), "type": self.inner.kind, "name": self.name()}),
        );
        let msg = Msg::from_object(Object::from_iter([("status".to_string(), Variant::Object(status))]));
        for target in targets {
            let _ = target.send(msg.clone()).await;
        }
    }

    /// Hay alguien a quien entregar después el mensaje que entra.
    fn keeps_input(&self) -> bool {
        let listeners = &self.inner.listeners;
        !listeners.catch.is_empty() || !listeners.complete.is_empty()
    }

    /// Hay algún nodo `complete` que escucha a este.
    pub fn completion_observed(&self) -> bool {
        !self.inner.listeners.complete.is_empty()
    }

    /// Da por terminado un mensaje: lo reciben los `complete` que escuchan a
    /// este nodo, con `msg.complete.source` diciendo cuál es. Lo hace el
    /// runtime cuando acaba `on_msg`, salvo en los nodos que terminan más tarde
    /// (ver [`Node::completes_later`]).
    pub async fn complete(&self, mut msg: Msg) {
        let Some((last, rest)) = self.inner.listeners.complete.split_last() else {
            return;
        };
        // Un `msg.complete` anterior, como el que cierra un `join`, se pierde.
        let _ = msg.set(
            "complete",
            variant!({"source": {"id": self.id(), "type": self.inner.kind, "name": self.name()}}),
        );
        for target in rest {
            let _ = target.send(msg.clone()).await;
        }
        let _ = last.send(msg).await;
    }

    /// Un recurso compartido por todos los nodos del despliegue: el primero
    /// que lo pide con una clave lo crea con `init` y los demás reciben el
    /// mismo. Si la clave ya existe con otro tipo, se sustituye.
    pub fn shared<T, F>(&self, key: &str, init: F) -> Arc<T>
    where
        T: Any + Send + Sync,
        F: FnOnce() -> T,
    {
        let mut map = self.inner.shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(found) = map.get(key).cloned().and_then(|any| any.downcast::<T>().ok()) {
            return found;
        }
        let value = Arc::new(init());
        map.insert(key.to_string(), value.clone());
        value
    }

    /// Lanza una tarea auxiliar del nodo, que se cancela al parar el runtime.
    pub fn spawn<F>(&self, fut: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let cancel = self.inner.cancel.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => {}
                _ = fut => {}
            }
        });
    }
}

type Factory = Box<dyn Fn(&NodeConfig) -> Result<Box<dyn Node>> + Send + Sync>;

/// Catálogo de tipos de nodo: asocia el `type` de flows.json con su constructor.
#[derive(Default)]
pub struct Registry {
    factories: HashMap<String, Factory>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_builtins() -> Self {
        let mut registry = Self::new();
        crate::nodes::register_builtins(&mut registry);
        registry
    }

    /// El constructor valida la configuración: si falla, falla el despliegue.
    pub fn register<F>(&mut self, kind: &str, factory: F)
    where
        F: Fn(&NodeConfig) -> Result<Box<dyn Node>> + Send + Sync + 'static,
    {
        self.factories.insert(kind.to_string(), Box::new(factory));
    }

    /// Los tipos de nodo registrados, en orden alfabético.
    pub fn kinds(&self) -> Vec<&str> {
        let mut kinds: Vec<&str> = self.factories.keys().map(String::as_str).collect();
        kinds.sort_unstable();
        kinds
    }
}

/// Qué nodo ha impedido un despliegue. Acompaña al error que devuelve
/// [`Runtime::start`]: `error.downcast_ref::<NodeFailure>()`.
#[derive(Debug, Clone)]
pub struct NodeFailure {
    /// El nodo como está en flows.json. Si está dentro de un subflujo, el de la
    /// instancia que lo usa en una pestaña.
    pub id: String,
    text: String,
}

impl NodeFailure {
    pub(crate) fn of(cfg: &NodeConfig) -> Self {
        if cfg.kind == "tab" {
            let label = cfg.props.get("label").and_then(serde_json::Value::as_str).unwrap_or_default();
            return NodeFailure {
                id: cfg.id.clone(),
                text: format!("pestaña «{label}» (id {})", cfg.id),
            };
        }
        let own = cfg.alias.as_deref().unwrap_or(&cfg.id);
        NodeFailure {
            id: cfg.env.drawn_instance().unwrap_or(&cfg.id).to_string(),
            text: format!("nodo «{}» (id {own}){}", cfg.label(), cfg.env.describe()),
        }
    }
}

impl std::fmt::Display for NodeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

/// Un flujo desplegado y en marcha.
pub struct Runtime {
    inputs: Arc<HashMap<String, mpsc::Sender<Msg>>>,
    stores: Arc<ContextStores>,
    /// Primera fase de la parada: los nodos dejan de recibir y hacen su `stop`.
    stopping: CancellationToken,
    /// Segunda fase, o parada en seco: se cortan las tareas auxiliares.
    cancel: CancellationToken,
    tasks: JoinSet<()>,
}

impl Runtime {
    /// Construye los nodos, los cablea y los arranca. Debe llamarse dentro de
    /// un runtime de tokio. Los tipos de nodo desconocidos se ignoran con un
    /// aviso; una configuración inválida en un nodo conocido es un error.
    /// El contexto vive en memoria.
    pub fn start(flow: &Flow, registry: &Registry) -> Result<Self> {
        Self::start_with_context(flow, registry, ContextStores::default())
    }

    /// Como [`start`](Self::start), con los almacenes de contexto indicados.
    /// Los persistentes se guardan cada 30 s y en la parada ordenada.
    pub fn start_with_context(
        flow: &Flow,
        registry: &Registry,
        stores: ContextStores,
    ) -> Result<Self> {
        Self::start_with_events(flow, registry, stores, None)
    }

    /// Como [`start_with_context`](Self::start_with_context), y además los
    /// nodos publican sus eventos (estado, depuración) en `events`.
    pub fn start_with_events(
        flow: &Flow,
        registry: &Registry,
        stores: ContextStores,
        events: Option<Events>,
    ) -> Result<Self> {
        let flow = &subflow::expand(flow)?;
        let mut built = Vec::new();
        let mut unknown: BTreeMap<&str, usize> = BTreeMap::new();
        for cfg in flow.runnable() {
            match cfg.role {
                Role::Plain => {}
                Role::Instance => {
                    built.push((cfg, nodes::subflow::entry()));
                    continue;
                }
                Role::InstanceStatus => {
                    built.push((cfg, nodes::subflow::status()));
                    continue;
                }
            }
            match registry.factories.get(&cfg.kind) {
                Some(factory) => {
                    let node = factory(cfg)
                        .with_context(|| NodeFailure::of(cfg))?;
                    built.push((cfg, node));
                }
                None => *unknown.entry(&cfg.kind).or_default() += 1,
            }
        }
        for (kind, count) in unknown {
            warn!("tipo de nodo no soportado «{kind}»: {count} nodo(s) ignorado(s)");
        }

        // Primero todas las entradas, para poder cablear en cualquier orden.
        let mut inputs = HashMap::new();
        let mut receivers = Vec::new();
        for (cfg, _) in &built {
            let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
            inputs.insert(cfg.id.clone(), tx);
            receivers.push(rx);
        }
        let inputs = Arc::new(inputs);

        let running: Vec<&NodeConfig> = built.iter().map(|(cfg, _)| *cfg).collect();
        let listeners = listeners::resolve(flow, &running, &inputs)?;

        let stopping = CancellationToken::new();
        let cancel = CancellationToken::new();
        let stores = Arc::new(stores);
        spawn_flusher(stores.clone(), cancel.clone());
        let shared = Arc::new(Shared::default());
        let mut tasks = JoinSet::new();
        for ((cfg, node), rx) in built.into_iter().zip(receivers) {
            // Los cables hacia nodos que no están en marcha se quedan sin conectar.
            let outputs = cfg
                .wires
                .iter()
                .map(|port| port.iter().filter_map(|id| inputs.get(id).cloned()).collect())
                .collect();
            // La salida de estado de un subflujo habla en nombre de la instancia.
            let id = match cfg.role {
                Role::InstanceStatus => cfg.id.trim_end_matches(":status"),
                _ => &cfg.id,
            };
            let z = cfg.z.as_deref().unwrap_or_default();
            let ctx = NodeContext {
                inner: Arc::new(ContextInner {
                    id: id.to_string(),
                    kind: cfg.kind.clone(),
                    name: cfg.name.clone(),
                    label: cfg.label(),
                    outputs,
                    inputs: inputs.clone(),
                    cancel: cancel.clone(),
                    scopes: Scopes::new(&stores, id, z).with_env(&cfg.env),
                    listeners: listeners.get(id).cloned().unwrap_or_default(),
                    shared: shared.clone(),
                    events: events.clone(),
                    place: cfg.alias.as_ref().zip(cfg.env.path()).map(|(alias, path)| {
                        (alias.clone(), z.to_string(), path.to_string())
                    }),
                }),
            };
            tasks.spawn(run_node(node, rx, ctx, stopping.clone()));
        }

        Ok(Runtime { inputs, stores, stopping, cancel, tasks })
    }

    /// El contexto global, el mismo que ven los nodos.
    pub fn global_context(&self) -> Context {
        self.stores.scope("global")
    }

    /// El contexto de flujo de una pestaña.
    pub fn flow_context(&self, flow_id: &str) -> Context {
        self.stores.scope(format!("flow:{flow_id}"))
    }

    pub fn node_count(&self) -> usize {
        self.inputs.len()
    }

    /// Entrega un mensaje directamente a la entrada de un nodo, como si
    /// llegara por un cable. En un `inject` equivale a pulsar su botón.
    pub async fn send(&self, node_id: &str, msg: Msg) -> Result<()> {
        let tx = self
            .inputs
            .get(node_id)
            .ok_or_else(|| anyhow!("no hay ningún nodo en marcha con id «{node_id}»"))?;
        tx.send(msg)
            .await
            .map_err(|_| anyhow!("el nodo «{node_id}» ya no está en marcha"))
    }

    /// Parada ordenada: los nodos dejan de recibir mensajes, cada uno ejecuta
    /// su `stop` y, cuando han terminado todos, se cortan sus tareas auxiliares.
    pub async fn shutdown(mut self) {
        self.stopping.cancel();
        while self.tasks.join_next().await.is_some() {}
        self.cancel.cancel();
        if let Err(e) = self.stores.flush() {
            error!("no se pudo guardar el contexto: {e:#}");
        }
    }
}

impl Drop for Runtime {
    /// Soltar el runtime sin `shutdown` lo para en seco, sin llamar a `stop`.
    fn drop(&mut self) {
        self.cancel.cancel();
        self.stopping.cancel();
    }
}

/// Guarda cada cierto tiempo los almacenes de contexto persistentes.
fn spawn_flusher(stores: Arc<ContextStores>, cancel: CancellationToken) {
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(FLUSH_INTERVAL);
        ticks.tick().await;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = ticks.tick() => {}
            }
            let stores = stores.clone();
            // Escribir un fichero bloquea: fuera de los hilos del runtime.
            match tokio::task::spawn_blocking(move || stores.flush()).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => error!("no se pudo guardar el contexto: {e:#}"),
                Err(e) => error!("no se pudo guardar el contexto: {e}"),
            }
        }
    });
}

async fn run_node(
    mut node: Box<dyn Node>,
    mut rx: mpsc::Receiver<Msg>,
    ctx: NodeContext,
    stopping: CancellationToken,
) {
    if let Err(e) = node.start(&ctx).await {
        error!("[{}] no pudo arrancar: {e:#}", ctx.label());
        return;
    }
    // Una sola espera para todo el bucle: el aviso de parada es común a todos
    // los nodos, y apuntarse a él con cada mensaje los hace chocar entre hilos.
    let stop = stopping.cancelled();
    tokio::pin!(stop);
    // Los mensajes ya sacados de la entrada, del último al primero.
    let mut batch = Vec::new();
    loop {
        if batch.is_empty() {
            tokio::select! {
                _ = &mut stop => break,
                received = rx.recv_many(&mut batch, BATCH) => if received == 0 { break },
            }
            batch.reverse();
        } else {
            // Como si viniera del canal: cada mensaje gasta su turno, para que
            // el nodo no acapare el hilo.
            tokio::task::consume_budget().await;
        }
        let Some(msg) = batch.pop() else { continue };
        // Solo se guarda copia de la entrada si alguien la va a querer después.
        let input = ctx.keeps_input().then(|| msg.clone());
        let handle = async {
            match node.on_msg(msg, &ctx).await {
                Ok(()) => {
                    if let Some(input) = input
                        && !node.completes_later()
                    {
                        ctx.complete(input).await;
                    }
                }
                Err(e) => ctx.error(&format!("{e:#}"), input).await,
            }
        };
        // La parada también corta un envío bloqueado por un destino saturado.
        tokio::select! {
            _ = &mut stop => break,
            _ = handle => {}
        }
    }

    if ctx.inner.cancel.is_cancelled() {
        return;
    }
    match tokio::time::timeout(STOP_TIMEOUT, node.stop(&ctx)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => error!("[{}] error al parar: {e:#}", ctx.label()),
        Err(_) => warn!(
            "[{}] no terminó de parar en {} s",
            ctx.label(),
            STOP_TIMEOUT.as_secs()
        ),
    }
}
