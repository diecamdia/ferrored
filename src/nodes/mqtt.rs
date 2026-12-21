//! Nodos MQTT: `mqtt in` (suscribirse) y `mqtt out` (publicar), con la
//! conexión descrita en un nodo de configuración `mqtt-broker`. Como en
//! Node-RED, todos los nodos que usan el mismo broker comparten una conexión.
//!
//! MQTT 3.1.1 y MQTT 5 (con sus propiedades: `msg.userProperties`,
//! `msg.contentType`…, y alias de tema) sobre TCP, con TLS (feature `tls`, nodo `tls-config`)
//! y, con la feature `websocket`, sobre websockets (`ws://` o `wss://` en el
//! broker). El cliente es `rumqttc`.

mod proto;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use rumqttc::mqttbytes::{matches, valid_filter, valid_topic};
use rumqttc::QoS;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::to_js_string;
use crate::variant::{Object, Variant};
use proto::{Client, Ev, Events, Props, Received, SubOptions};

/// Espera entre reintentos de conexión (`mqttReconnectTime`).
const RECONNECT: Duration = Duration::from_secs(5);
/// Tiempo para despedirse del broker al parar.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// Peticiones que se pueden encolar para el broker antes de frenar al nodo.
const REQUEST_CAPACITY: usize = 256;
/// Tamaño máximo de paquete (rumqttc trae 10 KB por defecto).
const MAX_PACKET: usize = 256 * 1024 * 1024;

// ---------------------------------------------------------------------------
// mqtt-broker

/// Un mensaje fijo de la configuración del broker: nacimiento, cierre o
/// última voluntad.
#[derive(Clone)]
struct Fixed {
    topic: String,
    payload: Bytes,
    qos: QoS,
    retain: bool,
    /// Con MQTT 5, sus propiedades (`birthMsg`, `closeMsg`, `willMsg`).
    props: Props,
}

/// La configuración TLS del cliente; sin la feature `tls` no puede haberla.
#[cfg(feature = "tls")]
type TlsClient = Arc<rustls::ClientConfig>;
#[cfg(not(feature = "tls"))]
type TlsClient = std::convert::Infallible;

#[derive(Clone)]
struct BrokerSettings {
    id: String,
    host: String,
    port: u16,
    /// Sobre websockets (`ws://…` o `wss://…` en `broker`), la URL entera.
    ws: Option<String>,
    /// Con TLS, la configuración del cliente.
    tls: Option<TlsClient>,
    /// MQTT 5 (`protocolVersion` 5) en vez de 3.1.1.
    v5: bool,
    /// MQTT 5: propiedades de usuario de la conexión (`userProps`).
    user_properties: Vec<(String, String)>,
    /// MQTT 5: duración de la sesión en segundos (`sessionExpiry`).
    session_expiry: Option<u32>,
    /// MQTT 5: cuántos alias de tema se admiten en lo que envía el broker
    /// (`topicAliasMaximum`); sin él, ninguno.
    topic_alias_max: Option<u16>,
    client_id: String,
    keepalive: u64,
    clean_session: bool,
    credentials: Option<(String, String)>,
    birth: Option<Fixed>,
    close: Option<Fixed>,
    will: Option<Fixed>,
}

#[derive(Deserialize)]
struct BrokerConfig {
    #[serde(default)]
    broker: String,
    #[serde(default)]
    port: Value,
    #[serde(default)]
    clientid: String,
    #[serde(default, rename = "autoConnect")]
    auto_connect: Option<Value>,
    #[serde(default)]
    usetls: Value,
    /// Id del nodo `tls-config`, que solo cuenta con `usetls`.
    #[serde(default)]
    tls: Option<String>,
    /// De configuraciones antiguas: si el `tls-config` no lo dice, si se
    /// verifica el certificado del broker.
    #[serde(default)]
    verifyservercert: Value,
    #[serde(default, rename = "protocolVersion")]
    protocol_version: Value,
    #[serde(default)]
    compatmode: Value,
    #[serde(default)]
    keepalive: Value,
    #[serde(default)]
    cleansession: Option<Value>,
    /// Node-RED guarda usuario y contraseña aparte (flows_cred.json), pero
    /// se aceptan aquí si vienen en el propio nodo.
    #[serde(default)]
    credentials: Option<Credentials>,
    #[serde(default, rename = "birthTopic")]
    birth_topic: String,
    #[serde(default, rename = "birthPayload")]
    birth_payload: String,
    #[serde(default, rename = "birthQos")]
    birth_qos: Value,
    #[serde(default, rename = "birthRetain")]
    birth_retain: Value,
    #[serde(default, rename = "closeTopic")]
    close_topic: String,
    #[serde(default, rename = "closePayload")]
    close_payload: String,
    #[serde(default, rename = "closeQos")]
    close_qos: Value,
    #[serde(default, rename = "closeRetain")]
    close_retain: Value,
    #[serde(default, rename = "willTopic")]
    will_topic: String,
    #[serde(default, rename = "willPayload")]
    will_payload: String,
    #[serde(default, rename = "willQos")]
    will_qos: Value,
    #[serde(default, rename = "willRetain")]
    will_retain: Value,
    /// MQTT 5: propiedades de los mensajes de nacimiento, cierre y última
    /// voluntad.
    #[serde(default, rename = "birthMsg")]
    birth_msg: Value,
    #[serde(default, rename = "closeMsg")]
    close_msg: Value,
    #[serde(default, rename = "willMsg")]
    will_msg: Value,
    #[serde(default, rename = "userProps")]
    user_props: Value,
    #[serde(default, rename = "sessionExpiry")]
    session_expiry: Value,
    #[serde(default, rename = "topicAliasMaximum")]
    topic_alias_maximum: Value,
}

#[derive(Deserialize)]
struct Credentials {
    #[serde(default)]
    user: String,
    #[serde(default)]
    password: String,
}

fn truthy(value: &Value) -> bool {
    matches!(value, Value::Bool(true)) || value == "true"
}

/// QoS como número o cadena; vacío es `None`.
fn qos(value: &Value) -> Result<Option<QoS>> {
    let n = match value {
        Value::Null => return Ok(None),
        Value::String(s) if s.trim().is_empty() => return Ok(None),
        Value::String(s) => s.trim().parse::<u8>().map_err(|_| anyhow!("QoS no válido: «{s}»"))?,
        Value::Number(n) => n.as_u64().and_then(|n| u8::try_from(n).ok()).unwrap_or(u8::MAX),
        other => bail!("QoS no válido: {other}"),
    };
    Ok(Some(qos_from(n).ok_or_else(|| anyhow!("QoS no válido: {n}"))?))
}

fn qos_from(n: u8) -> Option<QoS> {
    match n {
        0 => Some(QoS::AtMostOnce),
        1 => Some(QoS::AtLeastOnce),
        2 => Some(QoS::ExactlyOnce),
        _ => None,
    }
}

fn number(value: &Value) -> Option<u64> {
    match value {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Un mensaje fijo; `props` solo cuenta con MQTT 5.
fn fixed(topic: String, payload: String, q: &Value, retain: &Value, props: Option<&Value>) -> Result<Option<Fixed>> {
    if topic.is_empty() {
        return Ok(None);
    }
    Ok(Some(Fixed {
        topic,
        payload: Bytes::from(payload),
        qos: qos(q)?.unwrap_or(QoS::AtMostOnce),
        retain: truthy(retain),
        props: props.map(Props::from_config).unwrap_or_default(),
    }))
}

/// La configuración TLS del broker, si `secure`: la del `tls-config`
/// indicado o, sin él, la de por defecto (CA del sistema). Si el
/// `tls-config` no dice si se verifica el servidor, manda el
/// `verifyservercert` del broker, que por defecto es que no, como en Node-RED.
#[cfg(feature = "tls")]
fn broker_tls(cfg: &NodeConfig, secure: bool, tls: Option<&str>, verify: bool) -> Result<Option<TlsClient>> {
    if !secure {
        return Ok(None);
    }
    let tls = match tls {
        Some(id) => crate::tls::TlsConfig::resolve(cfg, id)?,
        None => crate::tls::TlsConfig::system(),
    };
    tls.or_verify(verify).client_config().map(Some)
}

#[cfg(not(feature = "tls"))]
fn broker_tls(_cfg: &NodeConfig, secure: bool, _tls: Option<&str>, _verify: bool) -> Result<Option<TlsClient>> {
    if secure {
        bail!("MQTT con TLS necesita compilar ferrored con la feature «tls» (cargo build --features tls)");
    }
    Ok(None)
}

/// La configuración del broker `cfg`. Su `tls-config` se busca desde `user`,
/// el nodo que usa el broker (los nodos de configuración que devuelve
/// `config_node` no resuelven otros).
fn broker_settings(cfg: &NodeConfig, user: &NodeConfig) -> Result<BrokerSettings> {
    let c: BrokerConfig = cfg.parse()?;
    let usetls = truthy(&c.usetls);
    // Sin esquema en la dirección, `usetls` decide si se usa TLS.
    let mut secure = usetls;
    if c.auto_connect.as_ref().is_some_and(|v| matches!(v, Value::Bool(false)) || v == "false") {
        bail!("la conexión manual (autoConnect desactivado) no está soportada todavía");
    }
    if truthy(&c.compatmode) || number(&c.protocol_version) == Some(3) {
        bail!("MQTT 3.1 (modo de compatibilidad) no está soportado todavía; solo MQTT 3.1.1 y 5");
    }
    let v5 = match number(&c.protocol_version) {
        None | Some(4) => false,
        Some(5) => true,
        Some(v) => bail!("versión de MQTT desconocida (protocolVersion {v}); se admiten 4 (3.1.1) y 5"),
    };

    let (mut host, mut port) = (c.broker.trim().to_string(), number(&c.port));
    let mut ws = None;
    if let Some((ws_host, ws_port, ws_secure)) = ws_url(&host)? {
        // Sobre websockets, como en Node-RED, la URL se usa tal cual.
        secure = ws_secure;
        ws = Some(host.clone());
        port = Some(u64::from(ws_port));
        host = ws_host;
    } else if let Some((scheme, rest)) = host.split_once("://") {
        // Con esquema, como en Node-RED, lo decide el esquema.
        secure = match scheme {
            "mqtt" | "tcp" => false,
            "mqtts" | "ssl" | "tls" => true,
            _ => bail!("esquema de broker no soportado «{scheme}://»"),
        };
        let rest = rest.trim_end_matches('/').to_string();
        match rest.rsplit_once(':') {
            Some((h, p)) if !h.ends_with(':') => {
                port = Some(p.parse().map_err(|_| anyhow!("puerto no válido en «{}»", c.broker))?);
                host = h.trim_matches(['[', ']']).to_string();
            }
            _ => host = rest,
        }
    }
    if host.is_empty() {
        host = "localhost".to_string();
    }
    let port = match port {
        None | Some(0) => 1883,
        Some(p) => u16::try_from(p).map_err(|_| anyhow!("puerto no válido: {p}"))?,
    };
    let mut clean_session = c.cleansession.as_ref().is_none_or(truthy);
    if !clean_session && c.clientid.is_empty() {
        warn!("[{}] sin id de cliente la sesión tiene que ser limpia", cfg.label());
        clean_session = true;
    }
    let client_id =
        if c.clientid.is_empty() { format!("nodered{:016x}", fastrand::u64(..)) } else { c.clientid };
    // El tls-config solo se aplica con `usetls`, como en Node-RED.
    let tls_node = c.tls.as_deref().map(str::trim).filter(|id| usetls && !id.is_empty());
    let tls = broker_tls(user, secure, tls_node, truthy(&c.verifyservercert))?;

    Ok(BrokerSettings {
        id: cfg.id.clone(),
        host,
        port,
        ws,
        tls,
        v5,
        user_properties: match (&c.user_props, v5) {
            (Value::String(text), true) => proto::user_properties_json(text),
            _ => Vec::new(),
        },
        // Como en Node-RED, 0 o vacío es no enviarla.
        session_expiry: if v5 { number(&c.session_expiry).and_then(|n| u32::try_from(n).ok()).filter(|&n| n > 0) } else { None },
        topic_alias_max: if v5 { number(&c.topic_alias_maximum).and_then(|n| u16::try_from(n).ok()).filter(|&n| n > 0) } else { None },
        client_id,
        keepalive: number(&c.keepalive).unwrap_or(60).max(1),
        clean_session,
        credentials: c.credentials.filter(|c| !c.user.is_empty()).map(|c| (c.user, c.password)),
        birth: fixed(c.birth_topic, c.birth_payload, &c.birth_qos, &c.birth_retain, v5.then_some(&c.birth_msg))?,
        close: fixed(c.close_topic, c.close_payload, &c.close_qos, &c.close_retain, v5.then_some(&c.close_msg))?,
        will: fixed(c.will_topic, c.will_payload, &c.will_qos, &c.will_retain, v5.then_some(&c.will_msg))?,
    })
}

/// Si `broker` es una URL `ws://` o `wss://`: su servidor, su puerto y si
/// es `wss://`.
#[cfg(feature = "websocket")]
fn ws_url(broker: &str) -> Result<Option<(String, u16, bool)>> {
    let secure = match broker.split_once("://") {
        Some(("ws", _)) => false,
        Some(("wss", _)) => true,
        _ => return Ok(None),
    };
    let uri: tokio_tungstenite::tungstenite::http::Uri =
        broker.parse().map_err(|e| anyhow!("URL de broker no válida «{broker}»: {e}"))?;
    let host = uri.host().filter(|h| !h.is_empty()).ok_or_else(|| anyhow!("falta el servidor en «{broker}»"))?;
    let port = uri.port_u16().unwrap_or(if secure { 443 } else { 80 });
    Ok(Some((host.trim_matches(['[', ']']).to_string(), port, secure)))
}

#[cfg(not(feature = "websocket"))]
fn ws_url(broker: &str) -> Result<Option<(String, u16, bool)>> {
    if broker.starts_with("ws://") || broker.starts_with("wss://") {
        bail!("MQTT sobre websockets («{broker}») necesita compilar ferrored con la feature «websocket» (cargo build --features websocket)");
    }
    Ok(None)
}

/// Busca y valida el broker al que apunta un nodo `mqtt in`/`mqtt out`.
fn resolve_broker(cfg: &NodeConfig, id: &str) -> Result<BrokerSettings> {
    if id.is_empty() {
        bail!("falta el broker");
    }
    let broker = cfg.config_node(id).ok_or_else(|| anyhow!("no existe el broker «{id}»"))?;
    if broker.kind != "mqtt-broker" {
        bail!("el nodo «{id}» no es un mqtt-broker sino un «{}»", broker.kind);
    }
    broker_settings(broker, cfg).map_err(|e| anyhow!("broker «{}»: {e:#}", broker.label()))
}

/// Una suscripción de un nodo `mqtt in`.
struct Sub {
    node: String,
    filter: String,
    qos: QoS,
    /// MQTT 5: `nl`, `rap` y `rh`.
    options: SubOptions,
    tx: mpsc::UnboundedSender<Received>,
}

/// La conexión con un broker, compartida por sus nodos.
struct Broker {
    settings: BrokerSettings,
    client: Client,
    /// Se la lleva el primer nodo que arranca, que lanza el bucle de eventos.
    eventloop: Mutex<Option<Events>>,
    subs: Mutex<Vec<Sub>>,
    /// Nodos que reciben los cambios de estado de la conexión.
    users: Mutex<Vec<NodeContext>>,
    active: AtomicUsize,
    connected: AtomicBool,
    closing: AtomicBool,
    /// Se cancela cuando el bucle de eventos termina tras desconectar.
    finished: CancellationToken,
}

impl Broker {
    fn of(ctx: &NodeContext, settings: &BrokerSettings) -> Arc<Broker> {
        ctx.shared(&format!("mqtt-broker:{}", settings.id), || Broker::new(settings.clone()))
    }

    fn new(settings: BrokerSettings) -> Broker {
        let (client, eventloop) = proto::connect(&settings);
        Broker {
            settings,
            client,
            eventloop: Mutex::new(Some(eventloop)),
            subs: Mutex::default(),
            users: Mutex::default(),
            active: AtomicUsize::new(0),
            connected: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            finished: CancellationToken::new(),
        }
    }

    fn label(&self) -> String {
        if let Some(url) = &self.settings.ws {
            return url.clone();
        }
        let scheme = if self.settings.tls.is_some() { "mqtts" } else { "mqtt" };
        format!("{scheme} {}:{}", self.settings.host, self.settings.port)
    }

    /// Un nodo empieza a usar la conexión; el primero la pone en marcha.
    async fn register(self: &Arc<Self>, ctx: &NodeContext) {
        self.active.fetch_add(1, Ordering::SeqCst);
        self.users.lock().unwrap_or_else(|e| e.into_inner()).push(ctx.clone());
        let eventloop = self.eventloop.lock().unwrap_or_else(|e| e.into_inner()).take();
        match eventloop {
            Some(eventloop) => ctx.spawn(self.clone().run(eventloop)),
            None => ctx.status(self.status()).await,
        }
    }

    /// Apunta la suscripción de un nodo. Al broker se le pide cada filtro una
    /// sola vez, con el QoS más alto de los nodos que lo usan (y, con MQTT 5,
    /// las opciones del primero que lo pidió con ese QoS).
    fn subscribe(&self, sub: Sub) {
        let mut subs = self.subs.lock().unwrap_or_else(|e| e.into_inner());
        let current = subs.iter().filter(|s| s.filter == sub.filter).map(|s| qos_number(s.qos)).max();
        if self.connected.load(Ordering::SeqCst) && current.is_none_or(|q| q < qos_number(sub.qos)) {
            self.client.try_subscribe(&sub.filter, sub.qos, sub.options);
        }
        subs.push(sub);
    }

    /// Los filtros a pedir al broker, cada uno con su QoS más alto.
    fn filters(&self) -> Vec<(String, QoS, SubOptions)> {
        let subs = self.subs.lock().unwrap_or_else(|e| e.into_inner());
        let mut filters: Vec<(String, QoS, SubOptions)> = Vec::new();
        for sub in subs.iter() {
            match filters.iter_mut().find(|(f, _, _)| *f == sub.filter) {
                Some((_, qos, options)) if qos_number(*qos) < qos_number(sub.qos) => {
                    *qos = sub.qos;
                    *options = sub.options;
                }
                Some(_) => {}
                None => filters.push((sub.filter.clone(), sub.qos, sub.options)),
            }
        }
        filters
    }

    /// Un nodo deja la conexión; con el último se publica el mensaje de
    /// cierre y se desconecta.
    async fn deregister(&self, node: &str) {
        self.subs.lock().unwrap_or_else(|e| e.into_inner()).retain(|s| s.node != node);
        self.users.lock().unwrap_or_else(|e| e.into_inner()).retain(|c| c.id() != node);
        if self.active.fetch_sub(1, Ordering::SeqCst) != 1 {
            return;
        }
        self.closing.store(true, Ordering::SeqCst);
        if self.connected.load(Ordering::SeqCst) {
            if let Some(close) = &self.settings.close {
                self.client.publish_fixed(close).await;
            }
            self.client.disconnect().await;
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, self.finished.cancelled()).await;
        }
    }

    fn status(&self) -> Variant {
        if self.connected.load(Ordering::SeqCst) {
            crate::variant!({"fill": "green", "shape": "dot", "text": "conectado"})
        } else {
            crate::variant!({"fill": "red", "shape": "ring", "text": "desconectado"})
        }
    }

    async fn announce(&self) {
        let users = self.users.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let status = self.status();
        for ctx in users {
            ctx.status(status.clone()).await;
        }
    }

    /// El bucle de eventos de rumqttc: conecta, reconecta y reparte lo que llega.
    async fn run(self: Arc<Self>, mut eventloop: Events) {
        loop {
            match eventloop.poll().await {
                Ok(Ev::ConnAck) => {
                    info!("[{}] conectado", self.label());
                    self.connected.store(true, Ordering::SeqCst);
                    // Con sesión limpia el broker olvida las suscripciones.
                    for (filter, qos, options) in self.filters() {
                        self.client.try_subscribe(&filter, qos, options);
                    }
                    if let Some(birth) = &self.settings.birth {
                        self.client.try_publish(birth);
                    }
                    self.announce().await;
                }
                Ok(Ev::Publish(publish)) => {
                    let subs = self.subs.lock().unwrap_or_else(|e| e.into_inner());
                    for sub in subs.iter().filter(|s| matches(&publish.topic, &s.filter)) {
                        let _ = sub.tx.send(publish.clone());
                    }
                }
                Ok(Ev::Disconnected) => {
                    self.connected.store(false, Ordering::SeqCst);
                    self.finished.cancel();
                    return;
                }
                Ok(_) => {}
                Err(e) => {
                    let was_connected = self.connected.swap(false, Ordering::SeqCst);
                    if self.closing.load(Ordering::SeqCst) {
                        self.finished.cancel();
                        return;
                    }
                    if was_connected {
                        warn!("[{}] conexión perdida: {e}", self.label());
                        self.announce().await;
                    } else {
                        warn!("[{}] no se pudo conectar: {e}", self.label());
                    }
                    sleep(RECONNECT).await;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// mqtt in

#[derive(Clone, Copy)]
enum DataType {
    AutoDetect,
    Auto,
    Buffer,
    Utf8,
    Json,
    Base64,
}

#[derive(Deserialize)]
struct InConfig {
    #[serde(default)]
    broker: String,
    #[serde(default)]
    topic: String,
    #[serde(default)]
    qos: Value,
    #[serde(default)]
    datatype: String,
    #[serde(default)]
    inputs: Value,
    /// MQTT 5: no recibir lo que publica esta misma conexión.
    #[serde(default)]
    nl: Value,
    /// MQTT 5: conservar la marca de retenido con que se publicó.
    #[serde(default)]
    rap: Value,
    /// MQTT 5: cuándo enviar los mensajes retenidos.
    #[serde(default)]
    rh: Value,
}

struct MqttIn {
    broker: BrokerSettings,
    filter: String,
    qos: QoS,
    options: SubOptions,
    datatype: DataType,
    conn: Option<Arc<Broker>>,
}

pub fn build_in(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: InConfig = cfg.parse()?;
    if number(&c.inputs) == Some(1) {
        bail!("la suscripción dinámica (mqtt in con entrada) no está soportada todavía");
    }
    if !valid_filter(&c.topic) {
        bail!("tema de suscripción no válido: «{}»", c.topic);
    }
    let datatype = match c.datatype.as_str() {
        // Node-RED toma utf8 cuando el campo falta.
        "" | "utf8" => DataType::Utf8,
        "auto-detect" => DataType::AutoDetect,
        "auto" => DataType::Auto,
        "buffer" => DataType::Buffer,
        "json" => DataType::Json,
        "base64" => DataType::Base64,
        other => bail!("tipo de salida desconocido «{other}»"),
    };
    Ok(Box::new(MqttIn {
        broker: resolve_broker(cfg, &c.broker)?,
        filter: c.topic,
        qos: qos(&c.qos)?.unwrap_or(QoS::ExactlyOnce),
        options: SubOptions::from_config(&c.nl, &c.rap, &c.rh),
        datatype,
        conn: None,
    }))
}

/// Qué es un payload según su tipo de contenido (MQTT 5), con la misma
/// tabla de tipos conocidos que Node-RED.
enum Media {
    Text,
    Json,
    Binary,
}

fn media(content_type: &str) -> Option<Media> {
    Some(match content_type {
        "text/css" | "text/html" | "text/plain" | "application/xml" => Media::Text,
        "application/json" => Media::Json,
        "application/octet-stream" | "application/pdf" | "application/x-gtar" | "application/x-gzip"
        | "application/x-tar" | "application/zip" | "audio/aac" | "audio/ac3" | "audio/basic" | "audio/mp4"
        | "audio/ogg" | "image/bmp" | "image/gif" | "image/jpeg" | "image/tiff" | "image/png" => Media::Binary,
        _ => return None,
    })
}

const NOT_JSON: &str = "no se pudo interpretar el payload como JSON";

/// Texto en modo auto: con auto-detect, si es JSON, el valor.
fn auto_text(text: String, detect: bool) -> Variant {
    if detect && let Ok(json) = serde_json::from_str::<Value>(&text) {
        return Variant::from(json);
    }
    Variant::String(text)
}

/// El payload recibido según el tipo de salida elegido y, con MQTT 5, el
/// indicador de formato y el tipo de contenido. `Err` con el texto del error
/// si se pidió (o se anunció) JSON y no lo es.
fn decode(datatype: DataType, payload: &Bytes, props: Option<&Props>) -> Result<Variant, &'static str> {
    let text = || std::str::from_utf8(payload).ok();
    let lossy = || String::from_utf8_lossy(payload).into_owned();
    // MQTT 5: el publicador puede decir que el payload es UTF-8 y qué es.
    let utf8 = props.is_some_and(|p| p.payload_format == Some(true));
    let content_type = props.and_then(|p| p.content_type.as_deref());
    Ok(match datatype {
        DataType::Buffer => Variant::Bytes(payload.clone()),
        DataType::Base64 => Variant::String(BASE64.encode(payload)),
        DataType::Utf8 => Variant::String(lossy()),
        DataType::Json => {
            let text = match text() {
                Some(text) => text.to_string(),
                None if utf8 => lossy(),
                None => return Err("el payload no es una cadena JSON"),
            };
            Variant::from(serde_json::from_str::<Value>(&text).map_err(|_| NOT_JSON)?)
        }
        DataType::Auto | DataType::AutoDetect => {
            let detect = matches!(datatype, DataType::AutoDetect);
            let kind = content_type.and_then(|t| media(&t.to_lowercase()));
            match kind {
                Some(Media::Text) => Variant::String(lossy()),
                Some(Media::Binary) => Variant::Bytes(payload.clone()),
                // Anunciado como JSON: si no lo es, es un error.
                Some(Media::Json) => {
                    let text = lossy();
                    let json = serde_json::from_str::<Value>(&text).map_err(|_| NOT_JSON)?;
                    if detect { Variant::from(json) } else { Variant::String(text) }
                }
                None => match text() {
                    Some(text) => auto_text(text.to_string(), detect),
                    None if utf8 => auto_text(lossy(), detect),
                    None => Variant::Bytes(payload.clone()),
                },
            }
        }
    })
}

fn qos_number(qos: QoS) -> u64 {
    match qos {
        QoS::AtMostOnce => 0,
        QoS::AtLeastOnce => 1,
        QoS::ExactlyOnce => 2,
    }
}

#[async_trait]
impl Node for MqttIn {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        let conn = Broker::of(ctx, &self.broker);
        let (tx, mut rx) = mpsc::unbounded_channel::<Received>();
        conn.subscribe(Sub {
            node: ctx.id().to_string(),
            filter: self.filter.clone(),
            qos: self.qos,
            options: self.options,
            tx,
        });
        conn.register(ctx).await;
        self.conn = Some(conn);

        let datatype = self.datatype;
        let node = ctx.clone();
        ctx.spawn(async move {
            while let Some(publish) = rx.recv().await {
                let mut map = Object::new();
                map.insert("topic".into(), Variant::String(publish.topic.clone()));
                map.insert("payload".into(), Variant::Null);
                map.insert("qos".into(), Variant::from(qos_number(publish.qos)));
                map.insert("retain".into(), Variant::Bool(publish.retain));
                match decode(datatype, &publish.payload, publish.props.as_ref()) {
                    Ok(payload) => {
                        if let Some(props) = &publish.props {
                            props.write(&mut map);
                        }
                        map.insert("payload".into(), payload);
                        node.send(Msg::from_object(map)).await;
                    }
                    Err(text) => {
                        map.insert("payload".into(), Variant::Bytes(publish.payload.clone()));
                        node.error(text, Some(Msg::from_object(map))).await;
                    }
                }
            }
        });
        Ok(())
    }

    async fn on_msg(&mut self, _msg: Msg, _ctx: &NodeContext) -> Result<()> {
        Ok(())
    }

    async fn stop(&mut self, ctx: &NodeContext) -> Result<()> {
        if let Some(conn) = self.conn.take() {
            conn.deregister(ctx.id()).await;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// mqtt out

#[derive(Deserialize)]
struct OutConfig {
    #[serde(default)]
    broker: String,
    #[serde(default)]
    topic: String,
    #[serde(default)]
    qos: Value,
    #[serde(default)]
    retain: Value,
}

struct MqttOut {
    broker: BrokerSettings,
    topic: String,
    qos: Option<QoS>,
    retain: bool,
    /// MQTT 5: las propiedades del nodo (`respTopic`, `correl`,
    /// `contentType`, `expiry`, `userProps`), que mandan sobre las de `msg`.
    props: Props,
    conn: Option<Arc<Broker>>,
}

pub fn build_out(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: OutConfig = cfg.parse()?;
    if !c.topic.is_empty() && !valid_topic(&c.topic) {
        bail!("tema de publicación no válido: «{}»", c.topic);
    }
    Ok(Box::new(MqttOut {
        broker: resolve_broker(cfg, &c.broker)?,
        topic: c.topic,
        qos: qos(&c.qos)?,
        retain: truthy(&c.retain),
        props: Props::from_config(&Value::Object(cfg.props.clone())),
        conn: None,
    }))
}

/// El payload tal como se publica: bytes tal cual, objetos como JSON y el
/// resto como texto.
fn encode(payload: Option<&Variant>) -> Bytes {
    match payload {
        None | Some(Variant::Null) => Bytes::new(),
        Some(Variant::Bytes(b)) => b.clone(),
        Some(Variant::String(s)) => Bytes::from(s.clone()),
        Some(v @ (Variant::Object(_) | Variant::Array(_))) => Bytes::from(v.to_json().to_string()),
        Some(other) => Bytes::from(to_js_string(other)),
    }
}

#[async_trait]
impl Node for MqttOut {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        let conn = Broker::of(ctx, &self.broker);
        conn.register(ctx).await;
        self.conn = Some(conn);
        Ok(())
    }

    async fn on_msg(&mut self, msg: Msg, _ctx: &NodeContext) -> Result<()> {
        let Some(conn) = &self.conn else {
            return Ok(());
        };
        let mut topic = if self.topic.is_empty() {
            msg.get("topic").and_then(Variant::as_str).unwrap_or_default().to_string()
        } else {
            self.topic.clone()
        };
        // MQTT 5: las propiedades del nodo y, en lo que no diga, las de `msg`.
        // Sin tema, como en Node-RED, se publica en el de respuesta.
        let props = if self.broker.v5 { self.props.or(Props::from_msg(&msg)) } else { Props::default() };
        // MQTT 5: `msg.topicAlias`, que como en Node-RED no se usa si se
        // publica en el tema de respuesta.
        let mut alias = if self.broker.v5 { proto::topic_alias(msg.get("topicAlias")) } else { None };
        if topic.is_empty()
            && let Some(response) = &props.response_topic
        {
            topic = response.clone();
            alias = None;
        }
        if topic.is_empty() || !valid_topic(&topic) {
            bail!("tema no válido para publicar: «{topic}»");
        }
        let qos = match self.qos {
            Some(qos) => qos,
            None => match msg.get("qos") {
                Some(Variant::Number(n)) => n.as_u64().and_then(|n| u8::try_from(n).ok()).and_then(qos_from),
                Some(Variant::String(s)) => s.trim().parse().ok().and_then(qos_from),
                _ => None,
            }
            .unwrap_or(QoS::AtMostOnce),
        };
        let retain = self.retain
            || matches!(msg.get("retain"), Some(Variant::Bool(true)))
            || msg.get("retain").and_then(Variant::as_str) == Some("true");
        conn.client
            .publish(topic, qos, retain, encode(msg.get("payload")), &props, alias)
            .await
            .map_err(|e| anyhow!("no se pudo publicar: {e}"))
    }

    async fn stop(&mut self, ctx: &NodeContext) -> Result<()> {
        if let Some(conn) = self.conn.take() {
            conn.deregister(ctx.id()).await;
        }
        Ok(())
    }
}
