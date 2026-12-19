//! `OpcUa-Client`: habla con un servidor OPC UA. Cada nodo abre su propia
//! sesión al desplegar y la mantiene (si se cae, reconecta y recrea las
//! suscripciones). La acción del nodo (`read`, `write`, `subscribe`,
//! `monitor`, `events`, `browse`, `readmultiple`, `writemultiple`, `info`,
//! `method`, `history`, `register`, `acknowledge`, `readfile`, `writefile`,
//! `build`…) se puede cambiar mensaje a mensaje con
//! `msg.action` (o `msg.payload.action`); el NodeId va en `msg.topic`.
//!
//! Salidas, como en node-red-contrib-opcua: la 1 lleva los datos; la 2, los
//! errores (`{error, endpoint, status}`); la 3, todos los valores de
//! `readmultiple` en un solo mensaje.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use opcua::client::{MonitoredItem, OnSubscriptionNotification, Session};
use opcua::types::{
    AttributeId, BrowseDescription, BrowseDirection, BrowseResultMask, ByteString,
    DataChangeFilter, DataChangeTrigger, DataValue, ExpandedNodeId, ExtensionObject,
    MonitoredItemCreateRequest, MonitoringMode, MonitoringParameters, NodeId, NumericRange,
    QualifiedName, ReadValueId, ReferenceDescription, TimestampsToReturn, Variant as Ua,
    WriteValue,
};
use serde::Deserialize;
use tokio::sync::{mpsc, watch};
use tokio::time::{sleep, timeout};
use tracing::warn;

use super::alarms::{self, Acknowledged};
use super::convert::{
    DataType, byte_vec, from_variant, has_structure, localized_text, parse_node_id,
    status_to_variant,
};
use super::endpoint::{ClientOptions, Endpoint};
use super::files;
use super::item::{datatype_suffix, item_id, type_id_suffix};
use super::services::{self, ReadItems, WriteItems, resolve_node_id, set_data_value};
use super::structures::{Decoder, TypeCache, data_type_of};
use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::variant;
use crate::variant::{Object, Variant};

#[derive(Deserialize)]
struct Config {
    /// Id del nodo OpcUa-Endpoint.
    endpoint: String,
    #[serde(default = "read")]
    action: String,
    /// Intervalo de muestreo de las suscripciones.
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    time: Option<f64>,
    #[serde(default, rename = "timeUnit")]
    time_unit: Option<String>,
    #[serde(default, rename = "applicationName")]
    application_name: String,
    /// Banda muerta de `monitor`: `a` (absoluta) o `p` (porcentaje).
    #[serde(default)]
    deadbandtype: String,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    deadbandvalue: Option<f64>,
    /// Certificado del cliente: `n` (generado) o `l` (ficheros locales).
    #[serde(default)]
    certificate: String,
    #[serde(default)]
    localfile: String,
    #[serde(default)]
    localkeyfile: String,
    /// Ajustes de transporte propios.
    #[serde(default, rename = "useTransport", deserialize_with = "lenient::opt_bool")]
    use_transport: Option<bool>,
    #[serde(default, rename = "maxChunkCount", deserialize_with = "lenient::opt_f64")]
    max_chunk_count: Option<f64>,
    #[serde(default, rename = "maxMessageSize", deserialize_with = "lenient::opt_f64")]
    max_message_size: Option<f64>,
    #[serde(default, rename = "receiveBufferSize", deserialize_with = "lenient::opt_f64")]
    receive_buffer_size: Option<f64>,
    #[serde(default, rename = "sendBufferSize", deserialize_with = "lenient::opt_f64")]
    send_buffer_size: Option<f64>,
}

fn read() -> String {
    "read".to_string()
}

const ACTIONS: &[&str] = &[
    "read",
    "write",
    "subscribe",
    "monitor",
    "unsubscribe",
    "deletesubscription",
    "deletesubscribtion",
    "browse",
    "events",
    "readmultiple",
    "writemultiple",
    "info",
    "method",
    "history",
    "register",
    "unregister",
    "acknowledge",
    "readfile",
    "writefile",
    "build",
    "connect",
    "disconnect",
    "reconnect",
];

/// Lo que espera un mensaje a que haya sesión antes de darse por fallido.
const SESSION_WAIT: Duration = Duration::from_secs(5);

/// Lo que llega de una suscripción, con el identificador que le dimos al
/// elemento vigilado: un valor nuevo o los campos de un evento.
enum Notification {
    Data(u32, DataValue),
    Event(u32, Vec<Ua>),
}

/// Pasa lo que llega de la suscripción a la tarea que envía los mensajes.
struct Notifier(mpsc::UnboundedSender<Notification>);

impl OnSubscriptionNotification for Notifier {
    fn on_data_value(&mut self, dv: DataValue, item: &MonitoredItem) {
        let _ = self.0.send(Notification::Data(item.client_handle(), dv));
    }

    fn on_event(&mut self, fields: Option<Vec<Ua>>, item: &MonitoredItem) {
        let fields = fields.unwrap_or_default();
        let _ = self.0.send(Notification::Event(item.client_handle(), fields));
    }
}

/// Qué mensaje sale por cada aviso de un elemento vigilado.
#[derive(Clone)]
enum Delivery {
    /// Una copia de este mensaje con el valor, como en `read`.
    Value(Msg),
    /// `{topic, payload}` con el DataValue entero: `subscribe` con
    /// `msg.topic = "multiple"`.
    DataValue(String),
    /// Un mensaje con estos campos del evento.
    Event(Vec<String>),
}

/// La banda muerta de `monitor`.
#[derive(Clone, Copy)]
struct Deadband {
    percent: bool,
    value: f64,
}

struct Client {
    endpoint: Arc<Endpoint>,
    options: Arc<ClientOptions>,
    action: String,
    interval: Duration,
    deadband: Deadband,
    session: watch::Receiver<Option<Arc<Session>>>,
    session_tx: Arc<watch::Sender<Option<Arc<Session>>>>,
    /// Cada intento de conexión lleva un número; uno que ya no es el último
    /// (porque llegó `disconnect` o `reconnect`) se abandona.
    attempt: Arc<AtomicU64>,
    started: bool,
    subscription: Option<Subscription>,
    /// Por cada elemento vigilado, qué hay que enviar cuando avise.
    deliveries: Arc<Mutex<HashMap<u32, Delivery>>>,
    next_handle: u32,
    changes_tx: mpsc::UnboundedSender<Notification>,
    changes_rx: Option<mpsc::UnboundedReceiver<Notification>>,
    read_items: ReadItems,
    write_items: WriteItems,
    /// Los tipos de datos del servidor, para las estructuras.
    types: TypeCache,
}

struct Subscription {
    id: u32,
    /// Por NodeId: el id del elemento vigilado en el servidor y el nuestro.
    items: HashMap<String, (u32, u32)>,
}

pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let endpoint = Endpoint::from_flow(cfg, &c.endpoint)?;
    if !ACTIONS.contains(&c.action.as_str()) {
        bail!("la acción «{}» no está soportada todavía", c.action);
    }
    let interval = interval(
        c.time.unwrap_or(10.0),
        c.time_unit.as_deref().unwrap_or("s"),
    )?;
    let deadband = Deadband {
        percent: match c.deadbandtype.as_str() {
            "" | "a" => false,
            "p" => true,
            other => bail!("tipo de banda muerta desconocido: «{other}»"),
        },
        value: c.deadbandvalue.unwrap_or(1.0),
    };
    let certificate = match c.certificate.as_str() {
        "" | "n" => None,
        "l" => {
            if c.localfile.is_empty() || c.localkeyfile.is_empty() {
                bail!("con certificate = \"l\" hacen falta localfile y localkeyfile");
            }
            Some((PathBuf::from(c.localfile), PathBuf::from(c.localkeyfile)))
        }
        other => bail!("tipo de certificado desconocido: «{other}»"),
    };
    let size = |v: Option<f64>| v.filter(|n| *n >= 0.0).map(|n| n as usize);
    let transport = c.use_transport.unwrap_or(false);
    let options = ClientOptions {
        application_name: c.application_name,
        certificate,
        max_chunk_count: size(c.max_chunk_count).filter(|_| transport),
        max_message_size: size(c.max_message_size).filter(|_| transport),
        max_incoming_chunk_size: size(c.receive_buffer_size).filter(|_| transport),
        max_chunk_size: size(c.send_buffer_size).filter(|_| transport),
    };
    let (session_tx, session) = watch::channel(None);
    let (changes_tx, changes_rx) = mpsc::unbounded_channel();
    Ok(Box::new(Client {
        endpoint: Arc::new(endpoint),
        options: Arc::new(options),
        action: c.action,
        interval,
        deadband,
        session,
        session_tx: Arc::new(session_tx),
        attempt: Arc::default(),
        started: false,
        subscription: None,
        deliveries: Arc::default(),
        next_handle: 1,
        changes_tx,
        changes_rx: Some(changes_rx),
        read_items: ReadItems::default(),
        write_items: WriteItems::default(),
        types: TypeCache::default(),
    }))
}

fn interval(time: f64, unit: &str) -> Result<Duration> {
    let factor = match unit {
        "ms" => 0.001,
        "s" => 1.0,
        "m" => 60.0,
        "h" => 3600.0,
        other => bail!("unidad de tiempo desconocida: «{other}»"),
    };
    Duration::try_from_secs_f64(time * factor)
        .with_context(|| format!("intervalo no válido: {time} {unit}"))
}

#[async_trait]
impl Node for Client {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        if !self.started {
            self.started = true;
            self.connect(ctx);
        }
        if let Some(mut rx) = self.changes_rx.take() {
            let (deliveries, out) = (self.deliveries.clone(), ctx.clone());
            let (session, types) = (self.session.clone(), self.types.clone());
            ctx.spawn(async move {
                while let Some(notification) = rx.recv().await {
                    let handle = match &notification {
                        Notification::Data(handle, _) | Notification::Event(handle, _) => *handle,
                    };
                    let delivery = deliveries.lock().unwrap().get(&handle).cloned();
                    let decoder = match &notification {
                        Notification::Data(_, dv) if dv.value.as_ref().is_some_and(has_structure) => {
                            let current = session.borrow().clone();
                            match current {
                                Some(session) => types.decoder(&session, true).await,
                                None => Decoder::plain(),
                            }
                        }
                        _ => Decoder::plain(),
                    };
                    let msg = match (delivery, notification) {
                        (Some(Delivery::Value(mut msg)), Notification::Data(_, dv)) => {
                            set_data_value(&mut msg, &dv, false, &decoder);
                            msg
                        }
                        (Some(Delivery::DataValue(topic)), Notification::Data(_, dv)) => {
                            let mut msg = Msg::with_payload(decoder.data_value(&dv));
                            let _ = msg.set("topic", topic);
                            msg
                        }
                        (Some(Delivery::Event(fields)), Notification::Event(_, values)) => {
                            services::event_msg(&fields, &values)
                        }
                        _ => continue,
                    };
                    out.send(msg).await;
                }
            });
        }
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let action = [msg.get("action"), msg.get("payload").and_then(|p| p.get("action"))]
            .into_iter()
            .flatten()
            .filter_map(Variant::as_str)
            .filter(|a| !a.is_empty())
            .last()
            .map_or_else(|| self.action.clone(), str::to_string);
        let result = self.run(&action, &mut msg, ctx).await;
        if let Err(e) = &result {
            let status = if self.session.borrow().is_some() {
                "connected"
            } else {
                "disconnected"
            };
            let error = variant!({"error": format!("{e:#}"), "endpoint": self.endpoint.url, "status": status});
            if let Variant::Object(map) = error {
                ctx.send_to(1, Msg::from_object(map)).await;
            }
        }
        result
    }

    async fn stop(&mut self, _ctx: &NodeContext) -> Result<()> {
        self.attempt.fetch_add(1, Ordering::SeqCst);
        let session = self.session_tx.send_replace(None);
        if let Some(session) = session {
            let _ = timeout(Duration::from_secs(3), session.disconnect()).await;
        }
        Ok(())
    }
}

/// Abre la sesión, reintentando si el servidor no responde, y la publica.
/// Si mientras tanto empieza otro intento (`attempt` deja de ser `mine`),
/// lo deja.
async fn connect(
    endpoint: Arc<Endpoint>,
    options: Arc<ClientOptions>,
    tx: Arc<watch::Sender<Option<Arc<Session>>>>,
    attempt: Arc<AtomicU64>,
    mine: u64,
    ctx: NodeContext,
) {
    let current = || attempt.load(Ordering::SeqCst) == mine;
    let mut delay = Duration::from_secs(1);
    while current() {
        ctx.status(variant!({"fill": "yellow", "shape": "ring", "text": "connecting"}))
            .await;
        match endpoint.connect(&options).await {
            Ok((session, event_loop)) => {
                let label = ctx.label().to_string();
                ctx.spawn(async move {
                    let code = event_loop.run().await;
                    if code.is_bad() {
                        warn!("[{label}] sesión OPC UA terminada: {code}");
                    }
                });
                if session.wait_for_connection().await {
                    if !current() {
                        let _ = timeout(Duration::from_secs(3), session.disconnect()).await;
                        return;
                    }
                    // Primero la sesión y luego el estado: quien vea
                    // «connected» ya puede usarla.
                    let _ = tx.send(Some(session));
                    ctx.status(variant!({"fill": "green", "shape": "dot", "text": "connected"}))
                        .await;
                }
                return;
            }
            Err(e) => {
                warn!(
                    "[{}] {e:#}; reintento en {} s",
                    ctx.label(),
                    delay.as_secs()
                );
                ctx.status(variant!({"fill": "red", "shape": "ring", "text": "disconnected"}))
                    .await;
                sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(30));
            }
        }
    }
}

impl Client {
    /// Empieza un intento de conexión nuevo; el anterior, si lo hay, se
    /// abandona.
    fn connect(&self, ctx: &NodeContext) {
        let mine = self.attempt.fetch_add(1, Ordering::SeqCst) + 1;
        ctx.spawn(connect(
            self.endpoint.clone(),
            self.options.clone(),
            self.session_tx.clone(),
            self.attempt.clone(),
            mine,
            ctx.clone(),
        ));
    }

    /// Cierra la sesión (y con ella las suscripciones) y no reconecta.
    async fn disconnect(&mut self, ctx: &NodeContext) {
        self.attempt.fetch_add(1, Ordering::SeqCst);
        let session = self.session_tx.send_replace(None);
        self.subscription = None;
        self.deliveries.lock().unwrap().clear();
        if let Some(session) = session {
            let _ = timeout(Duration::from_secs(3), session.disconnect()).await;
        }
        ctx.status(variant!({"fill": "red", "shape": "ring", "text": "disconnected"}))
            .await;
    }

    async fn session(&self) -> Result<Arc<Session>> {
        let mut rx = self.session.clone();
        match timeout(SESSION_WAIT, rx.wait_for(Option::is_some)).await {
            Ok(Ok(session)) => Ok(session.clone().expect("comprobado por wait_for")),
            _ => bail!("no hay sesión con {}", self.endpoint.url),
        }
    }

    async fn run(&mut self, action: &str, msg: &mut Msg, ctx: &NodeContext) -> Result<()> {
        if matches!(action, "connect" | "disconnect" | "reconnect") {
            if msg.get("OpcUaEndpoint").is_some_and(|e| !e.is_null()) {
                bail!("cambiar de servidor con msg.OpcUaEndpoint no está soportado todavía");
            }
            if action != "connect" {
                self.disconnect(ctx).await;
            }
            if action != "disconnect" && self.session.borrow().is_none() {
                self.connect(ctx);
            }
            return Ok(());
        }
        let session = self.session().await?;
        match action {
            "read" => read_value(&session, &self.types, msg).await?,
            "write" => write_value(&session, &self.types, msg).await?,
            "subscribe" => return self.subscribe(&session, msg, ctx).await,
            "monitor" => return self.monitor(&session, msg).await,
            "events" => return self.events(&session, msg).await,
            "unsubscribe" => return self.unsubscribe(&session, msg).await,
            "deletesubscription" | "deletesubscribtion" => {
                return self.delete_subscription(&session).await;
            }
            "browse" => browse(&session, &self.types, msg, ctx).await?,
            "readmultiple" => {
                let (status, out) = self
                    .read_items
                    .handle(&session, &self.types, std::mem::take(msg))
                    .await?;
                status_text(ctx, status).await;
                for (port, msg) in out {
                    ctx.send_to(port, msg).await;
                }
                return Ok(());
            }
            "writemultiple" => {
                let (status, out) = self
                    .write_items
                    .handle(&session, std::mem::take(msg))
                    .await?;
                status_text(ctx, status).await;
                if let Some(msg) = out {
                    ctx.send(msg).await;
                }
                return Ok(());
            }
            "info" => {
                let (node_id, _) = target(&session, msg).await?;
                let attributes =
                    services::read_all_attributes(&session, &self.types, &node_id).await?;
                for (key, value) in attributes {
                    msg.set(&key, value)?;
                }
            }
            "method" => {
                services::call_method(&session, &self.types, msg).await?;
                status_text(ctx, "Method executed").await;
            }
            "history" => {
                let (node_id, _) = target(&session, msg).await?;
                let history =
                    services::read_history(&session, &self.types, &node_id, msg).await?;
                msg.set("payload", history)?;
            }
            "register" | "unregister" => {
                let ids = services::payload_node_ids(msg)?;
                if action == "register" {
                    session
                        .register_nodes(&ids)
                        .await
                        .map_err(|e| anyhow!("no se pudieron registrar los nodos: {e}"))?;
                } else {
                    session
                        .unregister_nodes(&ids)
                        .await
                        .map_err(|e| anyhow!("no se pudieron anular los registros: {e}"))?;
                }
                // Como node-red-contrib-opcua, no envía nada.
                return Ok(());
            }
            "acknowledge" => {
                let topic = msg.get("topic").cloned().unwrap_or_default();
                let topic = topic.as_str().unwrap_or_default();
                // Como node-red-contrib-opcua, solo cambia el estado.
                let status = match alarms::acknowledge(&session, msg).await? {
                    Acknowledged::Now => {
                        variant!({"fill": "green", "shape": "dot", "text": format!("Event: {topic} acknowledged")})
                    }
                    Acknowledged::Already => {
                        variant!({"fill": "yellow", "shape": "dot", "text": format!("Event: {topic} already acknowledged")})
                    }
                };
                ctx.status(status).await;
                return Ok(());
            }
            "readfile" => {
                let (node_id, _) = target(&session, msg).await?;
                let data = files::read_file(&session, &node_id).await?;
                msg.set("payload", Variant::bytes(data))?;
            }
            "writefile" => {
                let (node_id, _) = target(&session, msg).await?;
                let data = file_data(msg).await?;
                files::write_file(&session, &node_id, &data).await?;
                // Como node-red-contrib-opcua, no envía nada.
                status_text(ctx, "File written").await;
                return Ok(());
            }
            "build" => {
                let topic = msg
                    .get("topic")
                    .and_then(Variant::as_str)
                    .unwrap_or_default()
                    .to_string();
                let payload = build_structure(&session, &self.types, &topic).await?;
                // Un mensaje nuevo con solo el topic y la estructura.
                let mut built = Msg::with_payload(payload);
                built.set("topic", item_id(&topic))?;
                ctx.send(built).await;
                return Ok(());
            }
            other => bail!("la acción «{other}» no está soportada todavía"),
        }
        ctx.send(std::mem::take(msg)).await;
        Ok(())
    }

    /// La suscripción del nodo; se crea con el primer elemento vigilado.
    /// Con `announce`, al crearla envía `{topic: "subscriptionId"}`.
    async fn subscription_id(
        &mut self,
        session: &Session,
        publishing_ms: f64,
        announce: Option<&NodeContext>,
    ) -> Result<u32> {
        if let Some(subscription) = &self.subscription {
            return Ok(subscription.id);
        }
        let publishing = Duration::try_from_secs_f64(publishing_ms / 1000.0)
            .unwrap_or(Duration::from_millis(100));
        let id = session
            .create_subscription(
                publishing,
                60,
                10,
                0,
                0,
                true,
                Notifier(self.changes_tx.clone()),
            )
            .await
            .map_err(|e| anyhow!("no se pudo crear la suscripción: {e}"))?;
        self.subscription = Some(Subscription {
            id,
            items: HashMap::new(),
        });
        if let Some(ctx) = announce {
            let mut notice = Msg::with_payload(id);
            notice.set("topic", "subscriptionId")?;
            ctx.send(notice).await;
        }
        Ok(id)
    }

    /// Vigila un nodo en la suscripción (que ya tiene que existir). Si ya se
    /// vigilaba con esa clave, no hace nada.
    async fn watch(
        &mut self,
        session: &Session,
        key: String,
        item: ReadValueId,
        mut parameters: MonitoringParameters,
        delivery: Delivery,
    ) -> Result<()> {
        let subscription = self
            .subscription
            .as_mut()
            .context("no hay ninguna suscripción")?;
        if subscription.items.contains_key(&key) {
            return Ok(());
        }
        let handle = self.next_handle;
        self.next_handle += 1;
        parameters.client_handle = handle;
        let request = MonitoredItemCreateRequest::new(item, MonitoringMode::Reporting, parameters);
        // Se apunta antes de crearlo: el primer valor puede llegar enseguida.
        self.deliveries.lock().unwrap().insert(handle, delivery);
        let created = session
            .create_monitored_items(subscription.id, TimestampsToReturn::Both, vec![request])
            .await
            .map_err(|e| anyhow!("no se pudo suscribir a {key}: {e}"))
            .and_then(|items| {
                let result = items.into_iter().next().context("respuesta vacía")?.result;
                if result.status_code.is_bad() {
                    bail!("no se pudo suscribir a {key}: {}", result.status_code);
                }
                Ok(result.monitored_item_id)
            });
        match created {
            Ok(item_id) => {
                subscription.items.insert(key, (item_id, handle));
                Ok(())
            }
            Err(e) => {
                self.deliveries.lock().unwrap().remove(&handle);
                Err(e)
            }
        }
    }

    async fn subscribe(&mut self, session: &Session, msg: &Msg, ctx: &NodeContext) -> Result<()> {
        let millis = |key: &str| {
            msg.get(key)
                .and_then(Variant::as_f64)
                .filter(|ms| *ms > 0.0)
        };
        let sampling = millis("interval").unwrap_or(self.interval.as_secs_f64() * 1000.0);
        let multiple = msg.get("topic").and_then(Variant::as_str) == Some("multiple");
        let nodes = if multiple {
            let Some(Variant::Array(items)) = msg.get("payload") else {
                bail!("con msg.topic = \"multiple\", msg.payload debe ser un array de {{nodeId}}");
            };
            let mut nodes = Vec::with_capacity(items.len());
            for item in items {
                let text = item
                    .get("nodeId")
                    .and_then(Variant::as_str)
                    .with_context(|| format!("al elemento {item} le falta nodeId"))?;
                nodes.push((text.to_string(), resolve_node_id(session, text).await?));
            }
            nodes
        } else {
            vec![(String::new(), target(session, msg).await?.0)]
        };
        self.subscription_id(session, sampling, Some(ctx)).await?;
        for (text, node_id) in nodes {
            let (queue_size, delivery) = if multiple {
                (1, Delivery::DataValue(text))
            } else {
                let queue_size = msg.get("queueSize").and_then(Variant::as_u64).unwrap_or(10);
                (queue_size, Delivery::Value(msg.clone()))
            };
            let parameters = MonitoringParameters {
                sampling_interval: sampling,
                queue_size: u32::try_from(queue_size).unwrap_or(u32::MAX),
                discard_oldest: true,
                ..Default::default()
            };
            let key = node_id.to_string();
            self.watch(session, key, ReadValueId::from(node_id), parameters, delivery)
                .await?;
        }
        Ok(())
    }

    /// Como `subscribe`, pero con banda muerta y con mensajes nuevos
    /// (`{topic, payload, statusCode, …}`) en vez de copias del de entrada.
    async fn monitor(&mut self, session: &Session, msg: &Msg) -> Result<()> {
        let (node_id, _) = target(session, msg).await?;
        let number = |key: &str| match msg.get(key) {
            Some(Variant::String(s)) => s.trim().parse::<f64>().ok(),
            Some(v) => v.as_f64(),
            None => None,
        };
        let sampling = number("interval")
            .or_else(|| number("payload"))
            .filter(|ms| *ms > 100.0)
            .unwrap_or(100.0);
        let queue_size = number("queueSize").filter(|n| *n > 0.0).unwrap_or(10.0);
        let percent = match msg.get("deadbandType").and_then(Variant::as_str) {
            Some("a") => false,
            Some("p") => true,
            _ => self.deadband.percent,
        };
        let deadband = number("deadbandValue")
            .filter(|v| *v != 0.0)
            .unwrap_or(self.deadband.value);
        let filter = DataChangeFilter {
            trigger: DataChangeTrigger::StatusValue,
            deadband_type: if percent { 2 } else { 1 },
            deadband_value: deadband,
        };
        let parameters = MonitoringParameters {
            sampling_interval: sampling,
            queue_size: queue_size as u32,
            discard_oldest: true,
            filter: ExtensionObject::from_message(filter),
            ..Default::default()
        };
        let publishing = self.interval.as_secs_f64() * 1000.0;
        self.subscription_id(session, publishing, None).await?;
        let mut template = Msg::new();
        template.set("topic", msg.get("topic").cloned().unwrap_or_default())?;
        let key = node_id.to_string();
        let delivery = Delivery::Value(template);
        self.watch(session, key, ReadValueId::from(node_id), parameters, delivery)
            .await
    }

    /// Vigila los eventos del nodo de `msg.topic` (normalmente el objeto
    /// Server, `i=2253`) del tipo `msg.eventTypeIds`, con los campos de ese
    /// tipo y los de `msg.customEventFields`.
    async fn events(&mut self, session: &Session, msg: &Msg) -> Result<()> {
        let (node_id, _) = target(session, msg).await?;
        let event_type = match msg.get("eventTypeIds") {
            Some(Variant::String(s)) if !s.is_empty() => Some(resolve_node_id(session, s).await?),
            None | Some(Variant::Null) | Some(Variant::String(_)) => None,
            Some(other) => bail!("msg.eventTypeIds debe ser un NodeId en texto, no {other}"),
        };
        let base = NodeId::new(0, 2041_u32);
        let mut fields =
            services::event_fields(session, event_type.as_ref().unwrap_or(&base)).await?;
        match msg.get("customEventFields") {
            Some(Variant::Array(extra)) => {
                fields.extend(extra.iter().filter_map(Variant::as_str).map(str::to_string));
            }
            None | Some(Variant::Null) => {}
            Some(other) => bail!("msg.customEventFields debe ser un array, no {other}"),
        }
        let sampling = msg
            .get("payload")
            .and_then(Variant::as_f64)
            .unwrap_or(100.0);
        let parameters = MonitoringParameters {
            sampling_interval: sampling,
            queue_size: 100_000,
            discard_oldest: true,
            filter: services::event_filter(&fields, event_type.as_ref()),
            ..Default::default()
        };
        let publishing = self.interval.as_secs_f64() * 1000.0;
        self.subscription_id(session, publishing, None).await?;
        let item = ReadValueId {
            node_id: node_id.clone(),
            attribute_id: AttributeId::EventNotifier as u32,
            index_range: NumericRange::None,
            data_encoding: QualifiedName::null(),
        };
        let key = node_id.to_string();
        self.watch(session, key, item, parameters, Delivery::Event(fields))
            .await
    }

    async fn unsubscribe(&mut self, session: &Session, msg: &Msg) -> Result<()> {
        let (node_id, _) = target(session, msg).await?;
        let key = node_id.to_string();
        let subscription = self
            .subscription
            .as_mut()
            .context("no hay ninguna suscripción")?;
        let (item_id, handle) = subscription
            .items
            .remove(&key)
            .with_context(|| format!("{key} no está suscrito"))?;
        self.deliveries.lock().unwrap().remove(&handle);
        session
            .delete_monitored_items(subscription.id, &[item_id])
            .await
            .map_err(|e| anyhow!("no se pudo anular la suscripción a {key}: {e}"))?;
        Ok(())
    }

    async fn delete_subscription(&mut self, session: &Session) -> Result<()> {
        let subscription = self
            .subscription
            .take()
            .context("no hay ninguna suscripción")?;
        {
            let mut deliveries = self.deliveries.lock().unwrap();
            for (_, handle) in subscription.items.values() {
                deliveries.remove(handle);
            }
        }
        session
            .delete_subscription(subscription.id)
            .await
            .map_err(|e| anyhow!("no se pudo borrar la suscripción: {e}"))?;
        Ok(())
    }
}

/// Un estado verde con texto, como `set_node_status_to` del original.
async fn status_text(ctx: &NodeContext, text: &str) {
    ctx.status(variant!({"fill": "green", "shape": "dot", "text": text}))
        .await;
}

/// El NodeId de `msg.topic` (un NodeId o una ruta `br=/Objects/…`) y el tipo
/// de dato, de `msg.datatype` o del sufijo `;datatype=…` del topic.
async fn target(session: &Session, msg: &Msg) -> Result<(NodeId, Option<DataType>)> {
    let topic = msg
        .get("topic")
        .and_then(Variant::as_str)
        .unwrap_or_default();
    if topic.is_empty() {
        bail!("falta el NodeId en msg.topic");
    }
    let node_id = resolve_node_id(session, topic).await?;
    let from_msg = msg
        .get("datatype")
        .and_then(Variant::as_str)
        .filter(|d| !d.is_empty());
    let datatype = from_msg
        .or_else(|| datatype_suffix(topic))
        .map(DataType::parse)
        .transpose()?;
    Ok((node_id, datatype))
}

/// Lee el atributo Value de un nodo (o solo los elementos `range` de un array).
async fn read_one(session: &Session, node_id: &NodeId, range: NumericRange) -> Result<DataValue> {
    let mut item = ReadValueId::from(node_id.clone());
    item.index_range = range;
    let values = session
        .read(&[item], TimestampsToReturn::Both, 0.0)
        .await
        .map_err(|e| anyhow!("no se pudo leer {node_id}: {e}"))?;
    values.into_iter().next().context("respuesta vacía")
}

/// Lee el valor de `msg.topic`; con `msg.payload.range` (`"2"`, `"2:5"`),
/// solo esos elementos del array.
async fn read_value(session: &Arc<Session>, types: &TypeCache, msg: &mut Msg) -> Result<()> {
    let (node_id, _) = target(session, msg).await?;
    let range = match msg.get("payload").and_then(|p| p.get("range")) {
        None | Some(Variant::Null) => NumericRange::None,
        Some(range) => {
            let text = match range {
                Variant::String(s) => s.clone(),
                other => other.to_string(),
            };
            text.parse()
                .map_err(|_| anyhow!("msg.payload.range no válido: «{text}»"))?
        }
    };
    let dv = read_one(session, &node_id, range).await?;
    if let Some(status) = dv.status.filter(|s| s.is_bad()) {
        bail!("no se pudo leer {node_id}: {status}");
    }
    let needed = dv.value.as_ref().is_some_and(has_structure);
    let decoder = types.decoder(session, needed).await;
    set_data_value(msg, &dv, false, &decoder);
    Ok(())
}

/// Escribe `msg.payload`. Sin tipo de dato, se lee antes el valor actual y
/// se escribe uno del mismo tipo. Devuelve el código de estado en el payload.
///
/// Las estructuras (`ExtensionObject`) se escriben desde un objeto con sus
/// campos; el tipo sale del sufijo `;typeId=…` del topic o, si no, del
/// atributo DataType de la variable.
async fn write_value(session: &Arc<Session>, types: &TypeCache, msg: &mut Msg) -> Result<()> {
    let (node_id, datatype) = target(session, msg).await?;
    let datatype = match datatype {
        Some(t) => t,
        None => {
            let current = read_one(session, &node_id, NumericRange::None).await?;
            current
                .value
                .as_ref()
                .and_then(DataType::of)
                .with_context(|| {
                    format!("no se sabe de qué tipo es {node_id}: indícalo en msg.datatype")
                })?
        }
    };
    let payload = msg.get("payload").cloned().unwrap_or_default();
    let value = if datatype.scalar == opcua::types::VariantScalarTypeId::ExtensionObject {
        let topic = msg
            .get("topic")
            .and_then(Variant::as_str)
            .unwrap_or_default();
        let type_id = match type_id_suffix(topic) {
            Some(text) => parse_node_id(text)?,
            None => data_type_of(session, &node_id).await?,
        };
        types
            .get(session)
            .await?
            .encode(&type_id, &payload, datatype.array)?
    } else {
        from_variant(&payload, datatype)?
    };
    let write = WriteValue {
        node_id: node_id.clone(),
        attribute_id: AttributeId::Value as u32,
        index_range: NumericRange::None,
        value: DataValue::value_only(value),
    };
    let status = session
        .write(&[write])
        .await
        .map_err(|e| anyhow!("no se pudo escribir en {node_id}: {e}"))?
        .into_iter()
        .next()
        .context("respuesta vacía")?;
    if status.is_bad() {
        bail!("no se pudo escribir en {node_id}: {status}");
    }
    msg.set("payload", status_to_variant(status))?;
    Ok(())
}

/// Las referencias de un nodo (por defecto, la carpeta Objects) con el
/// valor de cada destino, como node-red-contrib-opcua:
/// `msg.payload = [{item: {nodeId, browseName, displayName, …, value, dataType}}]`.
async fn browse(
    session: &Arc<Session>,
    types: &TypeCache,
    msg: &mut Msg,
    ctx: &NodeContext,
) -> Result<()> {
    let node_id = match msg
        .get("topic")
        .and_then(Variant::as_str)
        .filter(|t| !t.is_empty())
    {
        Some(topic) => resolve_node_id(session, topic).await?,
        None => NodeId::objects_folder_id(),
    };
    let description = BrowseDescription {
        node_id: node_id.clone(),
        browse_direction: BrowseDirection::Forward,
        reference_type_id: NodeId::null(),
        include_subtypes: true,
        node_class_mask: 0,
        result_mask: BrowseResultMask::All as u32,
    };
    let browse_error = |e| anyhow!("no se pudo explorar {node_id}: {e}");
    let mut result = session
        .browse(&[description], 0, None)
        .await
        .map_err(browse_error)?;
    let mut references: Vec<ReferenceDescription> = Vec::new();
    loop {
        let first = result.into_iter().next().context("respuesta vacía")?;
        if first.status_code.is_bad() {
            bail!("no se pudo explorar {node_id}: {}", first.status_code);
        }
        references.extend(first.references.unwrap_or_default());
        let more: ByteString = first.continuation_point;
        if more.is_null_or_empty() {
            break;
        }
        result = session
            .browse_next(false, &[more])
            .await
            .map_err(browse_error)?;
    }

    let to_read: Vec<ReadValueId> = references
        .iter()
        .map(|r| ReadValueId::from(r.node_id.node_id.clone()))
        .collect();
    let values = if to_read.is_empty() {
        Vec::new()
    } else {
        session
            .read(&to_read, TimestampsToReturn::Neither, 0.0)
            .await
            .map_err(|e| anyhow!("no se pudieron leer los valores: {e}"))?
    };

    let needed = values
        .iter()
        .any(|dv| dv.value.as_ref().is_some_and(has_structure));
    let decoder = types.decoder(session, needed).await;
    let items: Vec<Variant> = references
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let value = values.get(i).and_then(|dv| dv.value.as_ref());
            let data_type = value
                .and_then(|v| v.scalar_type_id())
                .map_or_else(|| "Null".to_string(), |t| format!("{t:?}"));
            let mut item = Object::new();
            item.insert("referenceTypeId".into(), r.reference_type_id.to_string().into());
            item.insert("isForward".into(), r.is_forward.into());
            item.insert("nodeId".into(), expanded(&r.node_id).into());
            item.insert(
                "browseName".into(),
                variant!({"namespaceIndex": r.browse_name.namespace_index, "name": r.browse_name.name.value().clone()}),
            );
            item.insert("displayName".into(), localized_text(&r.display_name));
            item.insert("nodeClass".into(), (r.node_class as i32).into());
            item.insert("typeDefinition".into(), expanded(&r.type_definition).into());
            item.insert(
                "value".into(),
                value.map_or(Variant::Null, |v| decoder.to_variant(v)),
            );
            item.insert("dataType".into(), data_type.into());
            Variant::Object(Object::from_iter([("item".to_string(), Variant::Object(item))]))
        })
        .collect();
    ctx.status(
        variant!({"fill": "green", "shape": "dot", "text": format!("Items: {}", items.len())}),
    )
    .await;
    msg.set("payload", Variant::Array(items))?;
    Ok(())
}

/// Un ExpandedNodeId de este mismo servidor se escribe como un NodeId normal.
fn expanded(id: &ExpandedNodeId) -> String {
    if id.server_index == 0 && id.namespace_uri.is_null() {
        id.node_id.to_string()
    } else {
        id.to_string()
    }
}

/// Lo que escribe `writefile`: `msg.payload` (bytes o texto) o, si está
/// `msg.fileName`, el contenido de ese fichero local.
async fn file_data(msg: &Msg) -> Result<Vec<u8>> {
    if let Some(name) = msg
        .get("fileName")
        .and_then(Variant::as_str)
        .filter(|n| !n.is_empty())
    {
        return tokio::fs::read(name)
            .await
            .with_context(|| format!("no se pudo leer el fichero local {name}"));
    }
    match msg.get("payload").and_then(byte_vec) {
        Some(data) if !data.is_empty() => Ok(data),
        _ => bail!("no hay nada que escribir: msg.payload está vacío y falta msg.fileName"),
    }
}

/// `build`: una estructura del tipo de `topic` (el NodeId de un tipo de
/// datos) con los valores por defecto, como `constructExtensionObject` de
/// node-opcua.
async fn build_structure(session: &Arc<Session>, types: &TypeCache, topic: &str) -> Result<Variant> {
    if topic.is_empty() {
        bail!("falta en msg.topic el NodeId del tipo de la estructura");
    }
    let data_type = resolve_node_id(session, topic).await?;
    let item = ReadValueId {
        node_id: data_type.clone(),
        attribute_id: AttributeId::DataTypeDefinition as u32,
        index_range: NumericRange::None,
        data_encoding: QualifiedName::null(),
    };
    let dv = session
        .read(&[item], TimestampsToReturn::Neither, 0.0)
        .await
        .map_err(|e| anyhow!("no se pudo leer la definición de {data_type}: {e}"))?
        .into_iter()
        .next()
        .context("respuesta vacía")?;
    if let Some(status) = dv.status.filter(|s| !s.is_good()) {
        bail!("no se encontró la definición del tipo {data_type}: {status}");
    }
    types.get(session).await?.defaults(session, &data_type)
}
