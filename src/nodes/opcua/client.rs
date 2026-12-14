//! `OpcUa-Client`: habla con un servidor OPC UA. Cada nodo abre su propia
//! sesión al desplegar y la mantiene (si se cae, reconecta y recrea las
//! suscripciones). La acción del nodo (`read`, `write`, `subscribe`,
//! `unsubscribe`, `deletesubscription`, `browse`) se puede cambiar mensaje a
//! mensaje con `msg.action`; el NodeId va en `msg.topic`.
//!
//! Salidas, como en node-red-contrib-opcua: la 1 lleva los datos; la 2, los
//! errores (`{error, endpoint, status}`); la 3 no se usa todavía.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use opcua::client::{DataChangeCallback, Session};
use opcua::types::{
    AttributeId, BrowseDescription, BrowseDirection, BrowseResultMask, ByteString, DataValue,
    ExpandedNodeId, MonitoredItemCreateRequest, MonitoringMode, MonitoringParameters, NodeId,
    NumericRange, ReadValueId, ReferenceDescription, TimestampsToReturn, WriteValue,
};
use serde::Deserialize;
use tokio::sync::{mpsc, watch};
use tokio::time::{sleep, timeout};
use tracing::warn;

use super::convert::{
    DataType, date_to_variant, from_variant, localized_text, parse_node_id, status_to_variant,
    to_variant,
};
use super::endpoint::Endpoint;
use super::item::item_id;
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
}

fn read() -> String {
    "read".to_string()
}

const ACTIONS: &[&str] = &[
    "read",
    "write",
    "subscribe",
    "unsubscribe",
    "deletesubscription",
    "deletesubscribtion",
    "browse",
];

/// Lo que espera un mensaje a que haya sesión antes de darse por fallido.
const SESSION_WAIT: Duration = Duration::from_secs(5);

/// Cambios que llegan de una suscripción: el identificador que le dimos al
/// elemento vigilado y el valor nuevo.
type Notification = (u32, DataValue);

struct Client {
    endpoint: Arc<Endpoint>,
    action: String,
    interval: Duration,
    application_name: String,
    session: watch::Receiver<Option<Arc<Session>>>,
    session_tx: Option<watch::Sender<Option<Arc<Session>>>>,
    subscription: Option<Subscription>,
    /// Por cada elemento vigilado, el mensaje que pidió la suscripción: de
    /// él salen los mensajes con los cambios.
    templates: Arc<Mutex<HashMap<u32, Msg>>>,
    next_handle: u32,
    changes_tx: mpsc::UnboundedSender<Notification>,
    changes_rx: Option<mpsc::UnboundedReceiver<Notification>>,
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
    let (session_tx, session) = watch::channel(None);
    let (changes_tx, changes_rx) = mpsc::unbounded_channel();
    Ok(Box::new(Client {
        endpoint: Arc::new(endpoint),
        action: c.action,
        interval,
        application_name: c.application_name,
        session,
        session_tx: Some(session_tx),
        subscription: None,
        templates: Arc::default(),
        next_handle: 1,
        changes_tx,
        changes_rx: Some(changes_rx),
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
        if let Some(tx) = self.session_tx.take() {
            ctx.spawn(connect(
                self.endpoint.clone(),
                self.application_name.clone(),
                tx,
                ctx.clone(),
            ));
        }
        if let Some(mut rx) = self.changes_rx.take() {
            let (templates, out) = (self.templates.clone(), ctx.clone());
            ctx.spawn(async move {
                while let Some((handle, dv)) = rx.recv().await {
                    let template = templates.lock().unwrap().get(&handle).cloned();
                    if let Some(mut msg) = template {
                        set_data_value(&mut msg, &dv);
                        out.send(msg).await;
                    }
                }
            });
        }
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let action = match msg.get("action").and_then(Variant::as_str) {
            Some(a) if !a.is_empty() => a.to_string(),
            _ => self.action.clone(),
        };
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
        let session = self.session.borrow().clone();
        if let Some(session) = session {
            let _ = timeout(Duration::from_secs(3), session.disconnect()).await;
        }
        Ok(())
    }
}

/// Abre la sesión, reintentando si el servidor no responde, y la publica.
async fn connect(
    endpoint: Arc<Endpoint>,
    name: String,
    tx: watch::Sender<Option<Arc<Session>>>,
    ctx: NodeContext,
) {
    let mut delay = Duration::from_secs(1);
    loop {
        ctx.status(variant!({"fill": "yellow", "shape": "ring", "text": "connecting"}))
            .await;
        match endpoint.connect(&name).await {
            Ok((session, event_loop)) => {
                let label = ctx.label().to_string();
                ctx.spawn(async move {
                    let code = event_loop.run().await;
                    if code.is_bad() {
                        warn!("[{label}] sesión OPC UA terminada: {code}");
                    }
                });
                if session.wait_for_connection().await {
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
    async fn session(&self) -> Result<Arc<Session>> {
        let mut rx = self.session.clone();
        match timeout(SESSION_WAIT, rx.wait_for(Option::is_some)).await {
            Ok(Ok(session)) => Ok(session.clone().expect("comprobado por wait_for")),
            _ => bail!("no hay sesión con {}", self.endpoint.url),
        }
    }

    async fn run(&mut self, action: &str, msg: &mut Msg, ctx: &NodeContext) -> Result<()> {
        let session = self.session().await?;
        match action {
            "read" => read_value(&session, msg).await?,
            "write" => write_value(&session, msg).await?,
            "subscribe" => return self.subscribe(&session, msg, ctx).await,
            "unsubscribe" => return self.unsubscribe(&session, msg).await,
            "deletesubscription" | "deletesubscribtion" => {
                return self.delete_subscription(&session).await;
            }
            "browse" => browse(&session, msg, ctx).await?,
            other => bail!("la acción «{other}» no está soportada todavía"),
        }
        ctx.send(std::mem::take(msg)).await;
        Ok(())
    }

    async fn subscribe(&mut self, session: &Session, msg: &Msg, ctx: &NodeContext) -> Result<()> {
        let (node_id, _) = target(msg)?;
        let millis = |key: &str| {
            msg.get(key)
                .and_then(Variant::as_f64)
                .filter(|ms| *ms > 0.0)
        };
        let sampling = millis("interval").unwrap_or(self.interval.as_secs_f64() * 1000.0);

        if self.subscription.is_none() {
            let tx = self.changes_tx.clone();
            let callback = DataChangeCallback::new(move |dv, item| {
                let _ = tx.send((item.client_handle(), dv));
            });
            let publishing = Duration::from_secs_f64(sampling / 1000.0);
            let id = session
                .create_subscription(publishing, 60, 10, 0, 0, true, callback)
                .await
                .map_err(|e| anyhow!("no se pudo crear la suscripción: {e}"))?;
            self.subscription = Some(Subscription {
                id,
                items: HashMap::new(),
            });
            let mut notice = Msg::with_payload(id);
            notice.set("topic", "subscriptionId")?;
            ctx.send(notice).await;
        }
        let subscription = self.subscription.as_mut().expect("recién creada");

        let key = node_id.to_string();
        if subscription.items.contains_key(&key) {
            return Ok(());
        }
        let handle = self.next_handle;
        self.next_handle += 1;
        let queue_size = msg.get("queueSize").and_then(Variant::as_u64).unwrap_or(10);
        let request = MonitoredItemCreateRequest::new(
            ReadValueId::from(node_id),
            MonitoringMode::Reporting,
            MonitoringParameters {
                client_handle: handle,
                sampling_interval: sampling,
                queue_size: u32::try_from(queue_size).unwrap_or(u32::MAX),
                discard_oldest: true,
                ..Default::default()
            },
        );
        // Se apunta antes de crearlo: el primer valor puede llegar enseguida.
        self.templates.lock().unwrap().insert(handle, msg.clone());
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
                self.templates.lock().unwrap().remove(&handle);
                Err(e)
            }
        }
    }

    async fn unsubscribe(&mut self, session: &Session, msg: &Msg) -> Result<()> {
        let (node_id, _) = target(msg)?;
        let key = node_id.to_string();
        let subscription = self
            .subscription
            .as_mut()
            .context("no hay ninguna suscripción")?;
        let (item_id, handle) = subscription
            .items
            .remove(&key)
            .with_context(|| format!("{key} no está suscrito"))?;
        self.templates.lock().unwrap().remove(&handle);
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
            let mut templates = self.templates.lock().unwrap();
            for (_, handle) in subscription.items.values() {
                templates.remove(handle);
            }
        }
        session
            .delete_subscription(subscription.id)
            .await
            .map_err(|e| anyhow!("no se pudo borrar la suscripción: {e}"))?;
        Ok(())
    }
}

/// El NodeId de `msg.topic` y el tipo de dato, de `msg.datatype` o del
/// sufijo `;datatype=…` del topic.
fn target(msg: &Msg) -> Result<(NodeId, Option<DataType>)> {
    let topic = msg
        .get("topic")
        .and_then(Variant::as_str)
        .unwrap_or_default();
    if topic.is_empty() {
        bail!("falta el NodeId en msg.topic");
    }
    if topic.starts_with("br=") {
        bail!("las rutas de navegación (br=…) no están soportadas todavía");
    }
    let node_id = parse_node_id(item_id(topic))?;
    let from_msg = msg
        .get("datatype")
        .and_then(Variant::as_str)
        .filter(|d| !d.is_empty());
    let from_topic = topic
        .find(";datatype=")
        .map(|i| &topic[i + ";datatype=".len()..]);
    let datatype = from_msg.or(from_topic).map(DataType::parse).transpose()?;
    Ok((node_id, datatype))
}

/// Lee el atributo Value de un nodo.
async fn read_one(session: &Session, node_id: &NodeId) -> Result<DataValue> {
    let values = session
        .read(
            &[ReadValueId::from(node_id.clone())],
            TimestampsToReturn::Both,
            0.0,
        )
        .await
        .map_err(|e| anyhow!("no se pudo leer {node_id}: {e}"))?;
    values.into_iter().next().context("respuesta vacía")
}

fn set_data_value(msg: &mut Msg, dv: &DataValue) {
    let payload = dv.value.as_ref().map_or(Variant::Null, to_variant);
    let _ = msg.set("payload", payload);
    let _ = msg.set(
        "statusCode",
        status_to_variant(dv.status.unwrap_or_default()),
    );
    if let Some(ts) = &dv.source_timestamp {
        let _ = msg.set("sourceTimestamp", date_to_variant(ts));
    }
    if let Some(ts) = &dv.server_timestamp {
        let _ = msg.set("serverTimestamp", date_to_variant(ts));
    }
}

async fn read_value(session: &Session, msg: &mut Msg) -> Result<()> {
    let (node_id, _) = target(msg)?;
    let dv = read_one(session, &node_id).await?;
    if let Some(status) = dv.status.filter(|s| s.is_bad()) {
        bail!("no se pudo leer {node_id}: {status}");
    }
    set_data_value(msg, &dv);
    Ok(())
}

/// Escribe `msg.payload`. Sin tipo de dato, se lee antes el valor actual y
/// se escribe uno del mismo tipo. Devuelve el código de estado en el payload.
async fn write_value(session: &Session, msg: &mut Msg) -> Result<()> {
    let (node_id, datatype) = target(msg)?;
    let datatype = match datatype {
        Some(t) => t,
        None => {
            let current = read_one(session, &node_id).await?;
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
    let value = from_variant(&payload, datatype)?;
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
async fn browse(session: &Session, msg: &mut Msg, ctx: &NodeContext) -> Result<()> {
    let node_id = match msg
        .get("topic")
        .and_then(Variant::as_str)
        .filter(|t| !t.is_empty())
    {
        Some(topic) => parse_node_id(item_id(topic))?,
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
            item.insert("value".into(), value.map_or(Variant::Null, to_variant));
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
