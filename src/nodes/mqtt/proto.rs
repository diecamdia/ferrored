//! Lo que cambia entre MQTT 3.1.1 y MQTT 5 en los nodos MQTT: el cliente de
//! rumqttc de cada versión, lo que se recibe del broker y las propiedades de
//! MQTT 5 (`msg.userProperties`, `msg.contentType`…), que se leen y escriben
//! como en Node-RED, y sus alias de tema (`msg.topicAlias`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use rumqttc::v5::Request as Request5;
use rumqttc::v5::mqttbytes::QoS as QoS5;
use rumqttc::v5::mqttbytes::v5::{
    Filter, LastWill as LastWill5, LastWillProperties, Packet as Packet5, PublishProperties,
    RetainForwardRule,
};
use rumqttc::{Event, LastWill, Outgoing, Packet, QoS};
use serde_json::Value;
use tracing::warn;

use super::{BrokerSettings, Fixed, MAX_PACKET, REQUEST_CAPACITY, truthy};
use crate::msg::Msg;
use crate::variant::{Object, Variant};

/// MQTT 5 no admite un keepalive menor (rumqttc lo exige).
const MIN_KEEPALIVE_V5: u64 = 5;

/// Las propiedades de MQTT 5 de una publicación.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Props {
    pub response_topic: Option<String>,
    pub correlation_data: Option<Bytes>,
    pub content_type: Option<String>,
    pub message_expiry: Option<u32>,
    pub payload_format: Option<bool>,
    pub user_properties: Vec<(String, String)>,
    /// Solo en la última voluntad: `delay` (segundos).
    pub will_delay: Option<u32>,
}

impl Props {
    /// Las propiedades de la configuración: los `birthMsg`, `closeMsg` y
    /// `willMsg` del broker y los campos del `mqtt out`, que usan los mismos
    /// nombres (`contentType`, `respTopic`, `correl`, `expiry`, `userProps`
    /// y, en la última voluntad, `delay`).
    pub fn from_config(config: &Value) -> Props {
        let text = |key: &str| match config.get(key) {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
        Props {
            content_type: text("contentType"),
            response_topic: text("respTopic"),
            correlation_data: text("correl").map(Bytes::from),
            message_expiry: config.get("expiry").and_then(json_u32),
            payload_format: None,
            user_properties: text("userProps")
                .map(|s| user_properties_json(&s))
                .unwrap_or_default(),
            will_delay: config.get("delay").and_then(json_u32),
        }
    }

    /// Las propiedades que trae un mensaje que va a publicar un `mqtt out`.
    pub fn from_msg(msg: &Msg) -> Props {
        let text = |key: &str| match msg.get(key) {
            Some(Variant::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
        Props {
            response_topic: text("responseTopic"),
            correlation_data: match msg.get("correlationData") {
                Some(Variant::Bytes(b)) => Some(b.clone()),
                Some(Variant::String(s)) if !s.is_empty() => Some(Bytes::from(s.clone())),
                _ => None,
            },
            content_type: text("contentType"),
            message_expiry: msg.get("messageExpiryInterval").and_then(variant_u32),
            payload_format: match msg.get("payloadFormatIndicator") {
                Some(Variant::Bool(b)) => Some(*b),
                Some(Variant::String(s)) if s == "true" => Some(true),
                Some(Variant::String(s)) if s == "false" => Some(false),
                _ => None,
            },
            user_properties: match msg.get("userProperties") {
                Some(Variant::Object(map)) => map
                    .iter()
                    .filter(|(_, v)| !v.is_null())
                    .map(|(k, v)| {
                        let v = match v {
                            Variant::String(s) => s.clone(),
                            other => other.to_json().to_string(),
                        };
                        (k.clone(), v)
                    })
                    .collect(),
                _ => Vec::new(),
            },
            will_delay: None,
        }
    }

    /// Las del nodo, que mandan, completadas con las del mensaje.
    pub fn or(&self, msg: Props) -> Props {
        Props {
            response_topic: self.response_topic.clone().or(msg.response_topic),
            correlation_data: self.correlation_data.clone().or(msg.correlation_data),
            content_type: self.content_type.clone().or(msg.content_type),
            message_expiry: self.message_expiry.or(msg.message_expiry),
            payload_format: self.payload_format.or(msg.payload_format),
            user_properties: if self.user_properties.is_empty() {
                msg.user_properties
            } else {
                self.user_properties.clone()
            },
            will_delay: self.will_delay.or(msg.will_delay),
        }
    }

    /// Las propiedades de una publicación recibida.
    fn from_publish(p: &PublishProperties) -> Props {
        Props {
            response_topic: p.response_topic.clone().filter(|s| !s.is_empty()),
            correlation_data: p.correlation_data.clone(),
            content_type: p.content_type.clone().filter(|s| !s.is_empty()),
            message_expiry: p.message_expiry_interval,
            payload_format: p.payload_format_indicator.map(|b| b == 1),
            user_properties: p.user_properties.clone(),
            will_delay: None,
        }
    }

    fn to_publish(&self, topic_alias: Option<u16>) -> PublishProperties {
        PublishProperties {
            payload_format_indicator: self.payload_format.map(u8::from),
            message_expiry_interval: self.message_expiry,
            topic_alias,
            response_topic: self.response_topic.clone(),
            correlation_data: self.correlation_data.clone(),
            user_properties: self.user_properties.clone(),
            subscription_identifiers: Vec::new(),
            content_type: self.content_type.clone(),
        }
    }

    fn to_will(&self) -> LastWillProperties {
        LastWillProperties {
            delay_interval: self.will_delay,
            payload_format_indicator: self.payload_format.map(u8::from),
            message_expiry_interval: self.message_expiry,
            content_type: self.content_type.clone(),
            response_topic: self.response_topic.clone(),
            correlation_data: self.correlation_data.clone(),
            user_properties: self.user_properties.clone(),
        }
    }

    /// Las escribe en el mensaje de un `mqtt in`, con los nombres de
    /// Node-RED. Una propiedad de usuario repetida queda como un array JSON.
    pub fn write(&self, map: &mut Object) {
        if let Some(topic) = &self.response_topic {
            map.insert("responseTopic".into(), Variant::String(topic.clone()));
        }
        if let Some(data) = &self.correlation_data {
            map.insert("correlationData".into(), Variant::Bytes(data.clone()));
        }
        if let Some(kind) = &self.content_type {
            map.insert("contentType".into(), Variant::String(kind.clone()));
        }
        if let Some(expiry) = self.message_expiry {
            map.insert(
                "messageExpiryInterval".into(),
                Variant::from(u64::from(expiry)),
            );
        }
        if let Some(utf8) = self.payload_format {
            map.insert("payloadFormatIndicator".into(), Variant::Bool(utf8));
        }
        if !self.user_properties.is_empty() {
            let mut grouped: Vec<(&str, Vec<&str>)> = Vec::new();
            for (key, value) in &self.user_properties {
                match grouped.iter_mut().find(|(k, _)| k == key) {
                    Some((_, values)) => values.push(value),
                    None => grouped.push((key, vec![value])),
                }
            }
            let props = grouped
                .into_iter()
                .map(|(key, values)| {
                    let value = match values.as_slice() {
                        [one] => one.to_string(),
                        many => Value::from(many.to_vec()).to_string(),
                    };
                    (key.to_string(), Variant::String(value))
                })
                .collect::<Object>();
            map.insert("userProperties".into(), Variant::Object(props));
        }
    }
}

/// Propiedades de usuario escritas como un objeto JSON (`{"a": "1"}`). Como
/// en Node-RED, lo que no sea un objeto JSON se ignora y los valores que no
/// son texto se guardan como JSON.
pub(super) fn user_properties_json(text: &str) -> Vec<(String, String)> {
    if !text.trim_start().starts_with('{') {
        return Vec::new();
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => map
            .into_iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| match v {
                Value::String(s) => (k, s),
                other => (k, other.to_string()),
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Un entero no negativo como número o cadena (`parseInt`).
fn json_u32(value: &Value) -> Option<u32> {
    match value {
        Value::Number(n) => n.as_f64().and_then(float_u32),
        Value::String(s) => int_prefix(s),
        _ => None,
    }
}

fn variant_u32(value: &Variant) -> Option<u32> {
    match value {
        Variant::String(s) => int_prefix(s),
        other => other.as_f64().and_then(float_u32),
    }
}

fn float_u32(n: f64) -> Option<u32> {
    let n = n.trunc();
    (0.0..=f64::from(u32::MAX)).contains(&n).then_some(n as u32)
}

/// Como `parseInt`: los dígitos del principio.
fn int_prefix(s: &str) -> Option<u32> {
    let s = s.trim_start();
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    s[..end].parse().ok()
}

/// `msg.topicAlias` como lo lee Node-RED: un número, o un texto que sea un
/// número, del que se toma la parte entera (`parseInt`). Lo demás, o un
/// número negativo, es no usar alias.
pub(super) fn topic_alias(value: Option<&Variant>) -> Option<u32> {
    match value? {
        Variant::String(s) if s.trim().parse::<f64>().is_ok() => int_prefix(s),
        Variant::String(_) | Variant::Bool(_) => None,
        other => other.as_f64().and_then(float_u32),
    }
}

/// Los alias de tema de lo que se publica en una conexión de MQTT 5, como en
/// Node-RED: la primera vez que se usa un alias para un tema se envían los
/// dos y, mientras el alias siga siendo de ese tema, solo el alias, con el
/// tema vacío. Se olvidan al reconectar.
#[derive(Debug, Default)]
pub(super) struct Aliases {
    /// El Topic Alias Maximum que anunció el broker en el CONNACK (0 si no
    /// admite alias o si no hay conexión).
    max: u16,
    /// El tema de cada alias en la conexión actual.
    topics: HashMap<u16, String>,
}

impl Aliases {
    /// El tema y el alias con que publicar en `topic` con el alias pedido.
    /// Como en Node-RED, un alias fuera de 1..=máximo del broker no se usa.
    fn apply(&mut self, topic: String, alias: u32) -> (String, Option<u16>) {
        let Some(alias) = u16::try_from(alias)
            .ok()
            .filter(|a| (1..=self.max).contains(a))
        else {
            return (topic, None);
        };
        if self.topics.get(&alias) == Some(&topic) {
            return (String::new(), Some(alias));
        }
        self.topics.insert(alias, topic.clone());
        (topic, Some(alias))
    }

    /// Conectado: el broker admite hasta `max` alias y no conoce ninguno.
    fn connected(&mut self, max: u16) {
        self.max = max;
        self.topics.clear();
    }

    /// Se perdió la conexión. rumqttc reenviará al reconectar lo que quedó
    /// pendiente, pero la nueva conexión no conoce los alias: esas
    /// publicaciones recuperan su tema y van sin alias (las que no lo puedan
    /// recuperar se descartan). Hasta el próximo CONNACK no se usan alias.
    fn disconnected(&mut self, pending: &mut std::collections::VecDeque<Request5>) {
        pending.retain_mut(|request| {
            let Request5::Publish(publish) = request else {
                return true;
            };
            let Some(props) = publish.properties.as_mut() else {
                return true;
            };
            let Some(alias) = props.topic_alias.take() else {
                return true;
            };
            if publish.topic.is_empty() {
                match self.topics.get(&alias) {
                    Some(topic) => publish.topic = Bytes::from(topic.clone()),
                    None => {
                        warn!("se descarta una publicación pendiente con el alias de tema {alias}, que ya no se conoce");
                        return false;
                    }
                }
            }
            true
        });
        self.connected(0);
    }
}

/// Resuelve el alias de tema de una publicación recibida con MQTT 5: con
/// tema, el alias queda asociado a él; sin tema, se usa el del alias. `None`
/// si llega un alias que no se conoce.
fn incoming_topic(
    known: &mut HashMap<u16, String>,
    topic: String,
    alias: Option<u16>,
) -> Option<String> {
    match alias {
        None => Some(topic),
        Some(alias) if topic.is_empty() => known.get(&alias).cloned(),
        Some(alias) => {
            known.insert(alias, topic.clone());
            Some(topic)
        }
    }
}

fn lock(aliases: &Mutex<Aliases>) -> std::sync::MutexGuard<'_, Aliases> {
    aliases.lock().unwrap_or_else(|e| e.into_inner())
}

/// Opciones de suscripción de MQTT 5 de un `mqtt in`: `nl`, `rap` y `rh`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct SubOptions {
    pub no_local: bool,
    pub retain_as_published: bool,
    /// 0: enviar los retenidos al suscribirse; 1: solo si la suscripción es
    /// nueva; 2: no enviarlos.
    pub retain_handling: u8,
}

impl SubOptions {
    /// Como las lee Node-RED: booleanos o cadenas, y `rh` entre 0 y 2.
    pub fn from_config(nl: &Value, rap: &Value, rh: &Value) -> SubOptions {
        SubOptions {
            no_local: truthy(nl),
            retain_as_published: truthy(rap),
            retain_handling: json_u32(rh)
                .and_then(|n| u8::try_from(n).ok())
                .filter(|n| *n <= 2)
                .unwrap_or(0),
        }
    }
}

/// Una publicación recibida del broker.
#[derive(Clone, Debug)]
pub(super) struct Received {
    pub topic: String,
    pub payload: Bytes,
    pub qos: QoS,
    pub retain: bool,
    /// Con MQTT 5, sus propiedades.
    pub props: Option<Props>,
}

/// El cliente de rumqttc, según la versión del protocolo.
pub(super) enum Client {
    V4(rumqttc::AsyncClient),
    V5 {
        client: rumqttc::v5::AsyncClient,
        /// Los alias de tema de lo que se publica, que comparte con el bucle.
        aliases: Arc<Mutex<Aliases>>,
        /// Ordena las publicaciones con alias: la que asocia el alias a su
        /// tema tiene que salir antes que las que solo llevan el alias.
        order: tokio::sync::Mutex<()>,
    },
}

/// El bucle de eventos de rumqttc, según la versión del protocolo.
pub(super) enum Events {
    V4(Box<rumqttc::EventLoop>),
    V5 {
        events: Box<rumqttc::v5::EventLoop>,
        aliases: Arc<Mutex<Aliases>>,
        /// Los alias de tema que usa el broker en lo que envía.
        incoming: HashMap<u16, String>,
    },
}

/// Lo que interesa de cada evento del bucle.
pub(super) enum Ev {
    /// El broker aceptó la conexión.
    ConnAck,
    /// Llegó una publicación.
    Publish(Received),
    /// Se envió la desconexión pedida al parar.
    Disconnected,
    Other,
}

fn qos5(qos: QoS) -> QoS5 {
    match qos {
        QoS::AtMostOnce => QoS5::AtMostOnce,
        QoS::AtLeastOnce => QoS5::AtLeastOnce,
        QoS::ExactlyOnce => QoS5::ExactlyOnce,
    }
}

fn qos4(qos: QoS5) -> QoS {
    match qos {
        QoS5::AtMostOnce => QoS::AtMostOnce,
        QoS5::AtLeastOnce => QoS::AtLeastOnce,
        QoS5::ExactlyOnce => QoS::ExactlyOnce,
    }
}

/// La dirección que se da a rumqttc: sobre websockets, la URL entera.
fn broker_addr(s: &BrokerSettings) -> &str {
    s.ws.as_deref().unwrap_or(&s.host)
}

/// El transporte si no es TCP sin cifrar: TLS, websockets o websockets con TLS.
fn transport(s: &BrokerSettings) -> Option<rumqttc::Transport> {
    #[cfg(feature = "websocket")]
    if s.ws.is_some() {
        #[cfg(feature = "tls")]
        if let Some(tls) = &s.tls {
            return Some(rumqttc::Transport::wss_with_config(
                rumqttc::TlsConfiguration::Rustls(tls.clone()),
            ));
        }
        return Some(rumqttc::Transport::Ws);
    }
    #[cfg(feature = "tls")]
    if let Some(tls) = &s.tls {
        return Some(rumqttc::Transport::tls_with_config(
            rumqttc::TlsConfiguration::Rustls(tls.clone()),
        ));
    }
    let _ = s;
    None
}

/// Crea el cliente y el bucle de eventos para un broker (no conecta hasta
/// que se empieza a sondear el bucle).
pub(super) fn connect(s: &BrokerSettings) -> (Client, Events) {
    if !s.v5 {
        let mut options = rumqttc::MqttOptions::new(&s.client_id, broker_addr(s), s.port);
        options
            .set_keep_alive(Duration::from_secs(s.keepalive))
            .set_clean_session(s.clean_session)
            .set_max_packet_size(MAX_PACKET, MAX_PACKET)
            .set_request_channel_capacity(REQUEST_CAPACITY);
        if let Some((user, password)) = &s.credentials {
            options.set_credentials(user, password);
        }
        if let Some(will) = &s.will {
            options.set_last_will(LastWill::new(
                &will.topic,
                will.payload.clone(),
                will.qos,
                will.retain,
            ));
        }
        if let Some(transport) = transport(s) {
            options.set_transport(transport);
        }
        let (client, eventloop) = rumqttc::AsyncClient::new(options, REQUEST_CAPACITY);
        return (Client::V4(client), Events::V4(Box::new(eventloop)));
    }

    let mut options = rumqttc::v5::MqttOptions::new(&s.client_id, broker_addr(s), s.port);
    options
        .set_keep_alive(Duration::from_secs(s.keepalive.max(MIN_KEEPALIVE_V5)))
        .set_clean_start(s.clean_session)
        .set_max_packet_size(u32::try_from(MAX_PACKET).ok())
        .set_request_channel_capacity(REQUEST_CAPACITY)
        // Node-RED pide siempre la información de respuesta y de problemas.
        .set_request_response_info(Some(1))
        .set_request_problem_info(Some(1));
    if !s.user_properties.is_empty() {
        options.set_user_properties(s.user_properties.clone());
    }
    if s.session_expiry.is_some() {
        options.set_session_expiry_interval(s.session_expiry);
    }
    if s.topic_alias_max.is_some() {
        options.set_topic_alias_max(s.topic_alias_max);
    }
    if let Some((user, password)) = &s.credentials {
        options.set_credentials(user, password);
    }
    if let Some(will) = &s.will {
        options.set_last_will(LastWill5::new(
            &will.topic,
            will.payload.to_vec(),
            qos5(will.qos),
            will.retain,
            Some(will.props.to_will()),
        ));
    }
    if let Some(transport) = transport(s) {
        options.set_transport(transport);
    }
    let (client, eventloop) = rumqttc::v5::AsyncClient::new(options, REQUEST_CAPACITY);
    let aliases = Arc::new(Mutex::new(Aliases::default()));
    (
        Client::V5 {
            client,
            aliases: aliases.clone(),
            order: tokio::sync::Mutex::new(()),
        },
        Events::V5 {
            events: Box::new(eventloop),
            aliases,
            incoming: HashMap::new(),
        },
    )
}

impl Client {
    /// Publica; con MQTT 5, con sus propiedades y, si se pide y el broker
    /// lo admite, con un alias de tema.
    pub async fn publish(
        &self,
        topic: String,
        qos: QoS,
        retain: bool,
        payload: Bytes,
        props: &Props,
        alias: Option<u32>,
    ) -> Result<(), String> {
        match self {
            Client::V4(c) => c
                .publish(topic, qos, retain, payload)
                .await
                .map_err(|e| e.to_string()),
            Client::V5 {
                client,
                aliases,
                order,
            } => {
                let Some(alias) = alias else {
                    return client
                        .publish_with_properties(
                            topic,
                            qos5(qos),
                            retain,
                            payload,
                            props.to_publish(None),
                        )
                        .await
                        .map_err(|e| e.to_string());
                };
                let _order = order.lock().await;
                let (topic, alias) = lock(aliases).apply(topic, alias);
                client
                    .publish_with_properties(
                        topic,
                        qos5(qos),
                        retain,
                        payload,
                        props.to_publish(alias),
                    )
                    .await
                    .map_err(|e| e.to_string())
            }
        }
    }

    /// Publica un mensaje fijo de la configuración sin esperar.
    pub fn try_publish(&self, m: &Fixed) {
        let _ = match self {
            Client::V4(c) => c
                .try_publish(&m.topic, m.qos, m.retain, m.payload.clone())
                .map_err(drop),
            Client::V5 { client, .. } => client
                .try_publish_with_properties(
                    &m.topic,
                    qos5(m.qos),
                    m.retain,
                    m.payload.clone(),
                    m.props.to_publish(None),
                )
                .map_err(drop),
        };
    }

    /// Publica un mensaje fijo de la configuración.
    pub async fn publish_fixed(&self, m: &Fixed) {
        let _ = self
            .publish(
                m.topic.clone(),
                m.qos,
                m.retain,
                m.payload.clone(),
                &m.props,
                None,
            )
            .await;
    }

    /// Pide una suscripción sin esperar; con MQTT 5, con sus opciones.
    pub fn try_subscribe(&self, filter: &str, qos: QoS, options: SubOptions) {
        let _ = match self {
            Client::V4(c) => c.try_subscribe(filter, qos).map_err(drop),
            Client::V5 { client: c, .. } => {
                let mut f = Filter::new(filter, qos5(qos));
                f.nolocal = options.no_local;
                f.preserve_retain = options.retain_as_published;
                f.retain_forward_rule = match options.retain_handling {
                    1 => RetainForwardRule::OnNewSubscribe,
                    2 => RetainForwardRule::Never,
                    _ => RetainForwardRule::OnEverySubscribe,
                };
                c.try_subscribe_many([f]).map_err(drop)
            }
        };
    }

    pub async fn disconnect(&self) {
        let _ = match self {
            Client::V4(c) => c.disconnect().await.map_err(drop),
            Client::V5 { client, .. } => client.disconnect().await.map_err(drop),
        };
    }
}

impl Events {
    /// El siguiente evento, o el error de conexión como texto.
    pub async fn poll(&mut self) -> Result<Ev, String> {
        match self {
            Events::V4(events) => Ok(match events.poll().await.map_err(|e| e.to_string())? {
                Event::Incoming(Packet::ConnAck(_)) => Ev::ConnAck,
                Event::Incoming(Packet::Publish(p)) => Ev::Publish(Received {
                    topic: p.topic,
                    payload: p.payload,
                    qos: p.qos,
                    retain: p.retain,
                    props: None,
                }),
                Event::Outgoing(Outgoing::Disconnect) => Ev::Disconnected,
                _ => Ev::Other,
            }),
            Events::V5 {
                events,
                aliases,
                incoming,
            } => {
                let event = match events.poll().await {
                    Ok(event) => event,
                    Err(e) => {
                        lock(aliases).disconnected(&mut events.pending);
                        return Err(e.to_string());
                    }
                };
                Ok(match event {
                    rumqttc::v5::Event::Incoming(Packet5::ConnAck(connack)) => {
                        let max = connack.properties.and_then(|p| p.topic_alias_max);
                        lock(aliases).connected(max.unwrap_or(0));
                        incoming.clear();
                        Ev::ConnAck
                    }
                    rumqttc::v5::Event::Incoming(Packet5::Publish(p)) => {
                        let topic = String::from_utf8_lossy(&p.topic).into_owned();
                        let alias = p.properties.as_ref().and_then(|p| p.topic_alias);
                        let Some(topic) = incoming_topic(incoming, topic, alias) else {
                            warn!(
                                "llegó una publicación con un alias de tema desconocido ({alias:?})"
                            );
                            return Ok(Ev::Other);
                        };
                        Ev::Publish(Received {
                            topic,
                            props: Some(
                                p.properties
                                    .as_ref()
                                    .map(Props::from_publish)
                                    .unwrap_or_default(),
                            ),
                            payload: p.payload,
                            qos: qos4(p.qos),
                            retain: p.retain,
                        })
                    }
                    rumqttc::v5::Event::Outgoing(Outgoing::Disconnect) => Ev::Disconnected,
                    _ => Ev::Other,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn repeated_user_properties_become_a_json_array() {
        let props = Props {
            user_properties: vec![
                ("a".into(), "1".into()),
                ("b".into(), "x".into()),
                ("a".into(), "2".into()),
            ],
            ..Props::default()
        };
        let mut map = Object::new();
        props.write(&mut map);
        assert_eq!(
            map.get("userProperties"),
            Some(&crate::variant!({"a": "[\"1\",\"2\"]", "b": "x"}))
        );
    }

    #[test]
    fn user_properties_from_json_text() {
        assert_eq!(
            user_properties_json(" {\"a\": \"1\", \"n\": 2, \"z\": null}"),
            vec![
                ("a".to_string(), "1".to_string()),
                ("n".to_string(), "2".to_string())
            ]
        );
        // Como en Node-RED, lo que no es un objeto JSON se ignora.
        assert!(user_properties_json("{no es json").is_empty());
        assert!(user_properties_json("[1, 2]").is_empty());
        assert!(user_properties_json("").is_empty());
    }

    #[test]
    fn config_properties_as_node_red_saves_them() {
        let props = Props::from_config(&json!({
            "contentType": "", "respTopic": "r", "correl": "c", "expiry": "30s", "userProps": "", "delay": 5
        }));
        assert_eq!(props.content_type, None);
        assert_eq!(props.response_topic.as_deref(), Some("r"));
        assert_eq!(props.correlation_data, Some(Bytes::from("c")));
        assert_eq!(props.message_expiry, Some(30));
        assert_eq!(props.will_delay, Some(5));
    }

    #[test]
    fn subscription_options_are_lenient() {
        let options = SubOptions::from_config(&json!("true"), &json!(false), &json!("2"));
        assert_eq!(
            options,
            SubOptions {
                no_local: true,
                retain_as_published: false,
                retain_handling: 2
            }
        );
        // `rh` fuera de rango vale 0, como en Node-RED.
        assert_eq!(
            SubOptions::from_config(&json!(null), &json!(null), &json!(7)).retain_handling,
            0
        );
    }

    #[test]
    fn topic_alias_as_node_red_reads_it() {
        let alias = |v: Variant| topic_alias(Some(&v));
        assert_eq!(alias(variant_of(json!(3))), Some(3));
        assert_eq!(alias(variant_of(json!(2.9))), Some(2));
        assert_eq!(alias(variant_of(json!(" 7 "))), Some(7));
        assert_eq!(alias(variant_of(json!(-1))), None);
        assert_eq!(alias(variant_of(json!("7a"))), None);
        assert_eq!(alias(variant_of(json!(""))), None);
        assert_eq!(alias(variant_of(json!(true))), None);
        assert_eq!(topic_alias(None), None);
    }

    fn variant_of(value: Value) -> Variant {
        Variant::from(value)
    }

    #[test]
    fn alias_carries_the_topic_only_the_first_time() {
        let mut aliases = Aliases::default();
        // Sin conexión (o si el broker no admite alias) no se usan.
        assert_eq!(aliases.apply("a/b".into(), 1), ("a/b".into(), None));
        aliases.connected(10);
        assert_eq!(aliases.apply("a/b".into(), 1), ("a/b".into(), Some(1)));
        assert_eq!(aliases.apply("a/b".into(), 1), (String::new(), Some(1)));
        // Otro tema con el mismo alias lo reasigna.
        assert_eq!(aliases.apply("c".into(), 1), ("c".into(), Some(1)));
        assert_eq!(aliases.apply("c".into(), 1), (String::new(), Some(1)));
        // Fuera de 1..=máximo se publica sin alias.
        assert_eq!(aliases.apply("a/b".into(), 0), ("a/b".into(), None));
        assert_eq!(aliases.apply("a/b".into(), 11), ("a/b".into(), None));
        assert_eq!(aliases.apply("a/b".into(), 70000), ("a/b".into(), None));
        // Al reconectar se empieza de nuevo.
        aliases.connected(10);
        assert_eq!(aliases.apply("c".into(), 1), ("c".into(), Some(1)));
    }

    #[test]
    fn pending_publications_recover_their_topic_on_disconnect() {
        use rumqttc::v5::mqttbytes::v5::Publish;
        let publish = |topic: &str, alias: Option<u16>| {
            let mut p = Publish::new(topic, QoS5::AtLeastOnce, "x", None);
            p.properties = Some(PublishProperties {
                topic_alias: alias,
                ..PublishProperties::default()
            });
            Request5::Publish(p)
        };
        let mut aliases = Aliases::default();
        aliases.connected(5);
        aliases.apply("t/1".into(), 1);
        let mut pending = [
            publish("t/1", Some(1)),
            publish("", Some(1)),
            publish("", Some(2)),
            publish("otro", None),
        ]
        .into_iter()
        .collect();
        aliases.disconnected(&mut pending);
        let topics: Vec<_> = pending
            .iter()
            .map(|r| match r {
                Request5::Publish(p) => {
                    assert_eq!(p.properties.as_ref().unwrap().topic_alias, None);
                    String::from_utf8_lossy(&p.topic).into_owned()
                }
                _ => unreachable!(),
            })
            .collect();
        // El alias 2 no se conocía: esa publicación se descarta.
        assert_eq!(topics, ["t/1", "t/1", "otro"]);
        // Hasta el próximo CONNACK no se usan alias.
        assert_eq!(aliases.apply("t/1".into(), 1), ("t/1".into(), None));
    }

    #[test]
    fn incoming_aliases_resolve_to_their_topic() {
        let mut known = HashMap::new();
        assert_eq!(
            incoming_topic(&mut known, "a".into(), None),
            Some("a".into())
        );
        assert_eq!(incoming_topic(&mut known, String::new(), Some(3)), None);
        assert_eq!(
            incoming_topic(&mut known, "a/b".into(), Some(3)),
            Some("a/b".into())
        );
        assert_eq!(
            incoming_topic(&mut known, String::new(), Some(3)),
            Some("a/b".into())
        );
    }
}
