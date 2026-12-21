//! MQTT 5 en los nodos MQTT, contra un broker rumqttd embebido en el test.
//!
//! rumqttd reenvía las propiedades de MQTT 5, pero entrega con el QoS de la
//! suscripción y no aplica las opciones `nl`/`rap`/`rh`, así que de estas
//! solo se prueba que se leen.

mod common;

use std::time::Duration;

use common::{Arrivals, deploy, try_deploy};
use ferrored::{Msg, Variant, variant};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(10);

/// Arranca un broker con un puerto MQTT 5 libre en 127.0.0.1.
fn start_broker() -> u16 {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config: rumqttd::Config = serde_json::from_value(json!({
        "id": 0,
        "router": {"max_connections": 100, "max_outgoing_packet_count": 200,
                   "max_segment_size": 104857600, "max_segment_count": 10},
        "v5": {"1": {"name": "v5-1", "listen": format!("127.0.0.1:{port}"), "next_connection_delay_ms": 1,
                     "connections": {"connection_timeout_ms": 60000, "max_payload_size": 1048576,
                                     "max_inflight_count": 100, "dynamic_filters": true}}}
    }))
    .unwrap();
    std::thread::spawn(move || {
        let mut broker = rumqttd::Broker::new(config);
        broker.start().unwrap();
    });
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return port;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("el broker no arrancó");
}

/// Un `mqtt-broker` con MQTT 5 como lo exporta Node-RED (números y booleanos
/// como cadenas), con los campos de `extra`.
fn broker_node(port: u16, extra: Value) -> Value {
    let mut node = json!({
        "id": "broker", "type": "mqtt-broker", "name": "", "broker": "127.0.0.1", "port": port.to_string(),
        "clientid": "", "autoConnect": true, "usetls": false, "protocolVersion": "5", "keepalive": "60",
        "cleansession": true, "autoUnsubscribe": true,
        "birthTopic": "", "birthQos": "0", "birthRetain": "false", "birthPayload": "", "birthMsg": {},
        "closeTopic": "", "closeQos": "0", "closeRetain": "false", "closePayload": "", "closeMsg": {},
        "willTopic": "", "willQos": "0", "willRetain": "false", "willPayload": "", "willMsg": {},
        "userProps": "{\"cliente\": \"ferrored\"}", "sessionExpiry": "3600"
    });
    node.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    node
}

fn mqtt_out(extra: Value) -> Value {
    let mut node = json!({
        "id": "pub", "type": "mqtt out", "name": "", "topic": "", "qos": "1", "retain": "",
        "respTopic": "", "contentType": "", "userProps": "", "correl": "", "expiry": "",
        "broker": "broker", "wires": []
    });
    node.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    node
}

fn mqtt_in(id: &str, topic: &str, datatype: &str, sink: &str) -> Value {
    json!({"id": id, "type": "mqtt in", "name": "", "topic": topic, "qos": "1", "datatype": datatype,
           "broker": "broker", "nl": false, "rap": true, "rh": 0, "inputs": 0, "wires": [[sink]]})
}

async fn next(rx: &mut Arrivals) -> (String, Msg) {
    timeout(WAIT, rx.recv())
        .await
        .expect("no llegó ningún mensaje")
        .expect("canal cerrado")
}

/// Publica hasta que llega algo: así se sabe que las suscripciones ya están
/// activas. Devuelve lo primero que llegó.
async fn publish_until_flowing(
    rt: &ferrored::Runtime,
    rx: &mut Arrivals,
    msg: Msg,
) -> (String, Msg) {
    for _ in 0..100 {
        rt.send("pub", msg.clone()).await.unwrap();
        if let Ok(Some(arrival)) = timeout(Duration::from_millis(100), rx.recv()).await {
            sleep(Duration::from_millis(200)).await;
            while rx.try_recv().is_ok() {}
            return arrival;
        }
    }
    panic!("los mensajes no llegan a través del broker");
}

#[tokio::test(flavor = "multi_thread")]
async fn message_properties_travel_from_msg() {
    let port = start_broker();
    let (rt, mut rx) = deploy(json!([
        broker_node(port, json!({})),
        mqtt_out(json!({})),
        mqtt_in("sub", "v5/#", "auto-detect", "s"),
        {"id": "s", "type": "sink", "wires": []}
    ]));
    let mut msg = Msg::with_payload("{\"a\": 1}");
    msg.set("topic", "v5/datos").unwrap();
    msg.set("contentType", "text/plain").unwrap();
    msg.set("responseTopic", "v5/respuesta").unwrap();
    msg.set("correlationData", Variant::bytes(vec![1u8, 2, 255]))
        .unwrap();
    msg.set("messageExpiryInterval", 60).unwrap();
    msg.set("payloadFormatIndicator", true).unwrap();
    msg.set("userProperties", variant!({"a": "1", "n": 2}))
        .unwrap();
    let (_, got) = publish_until_flowing(&rt, &mut rx, msg).await;

    // text/plain: con auto-detect se queda como texto aunque parezca JSON.
    assert_eq!(got.get("payload"), Some(&variant!("{\"a\": 1}")));
    assert_eq!(got.get("topic"), Some(&variant!("v5/datos")));
    assert_eq!(got.get("contentType"), Some(&variant!("text/plain")));
    assert_eq!(got.get("responseTopic"), Some(&variant!("v5/respuesta")));
    assert_eq!(
        got.get("correlationData"),
        Some(&Variant::bytes(vec![1u8, 2, 255]))
    );
    assert_eq!(got.get("payloadFormatIndicator"), Some(&variant!(true)));
    // Los valores que no son texto viajan como JSON.
    assert_eq!(
        got.get("userProperties"),
        Some(&variant!({"a": "1", "n": "2"}))
    );
    let expiry = got
        .get("messageExpiryInterval")
        .and_then(Variant::as_u64)
        .unwrap();
    assert!(expiry > 0 && expiry <= 60, "{expiry}");
}

#[tokio::test(flavor = "multi_thread")]
async fn node_properties_win_over_msg() {
    let port = start_broker();
    let (rt, mut rx) = deploy(json!([
        broker_node(port, json!({})),
        mqtt_out(json!({"topic": "v5/nodo", "respTopic": "v5/r", "contentType": "application/json",
                        "userProps": "{\"origen\": \"nodo\"}", "correl": "id-1", "expiry": "30"})),
        mqtt_in("sub", "v5/#", "auto-detect", "s"),
        {"id": "s", "type": "sink", "wires": []}
    ]));
    let mut msg = Msg::with_payload(variant!({"t": 21.5}));
    msg.set("contentType", "text/plain").unwrap();
    msg.set("userProperties", variant!({"x": "y"})).unwrap();
    let (_, got) = publish_until_flowing(&rt, &mut rx, msg).await;

    // application/json con auto-detect: el objeto.
    assert_eq!(got.get("payload"), Some(&variant!({"t": 21.5})));
    assert_eq!(got.get("contentType"), Some(&variant!("application/json")));
    assert_eq!(got.get("responseTopic"), Some(&variant!("v5/r")));
    assert_eq!(
        got.get("correlationData"),
        Some(&Variant::bytes(&b"id-1"[..]))
    );
    assert_eq!(
        got.get("userProperties"),
        Some(&variant!({"origen": "nodo"}))
    );
    assert!(got.get("payloadFormatIndicator").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn response_topic_is_used_without_topic() {
    let port = start_broker();
    let (rt, mut rx) = deploy(json!([
        broker_node(port, json!({})),
        mqtt_out(json!({})),
        mqtt_in("sub", "respuestas/#", "utf8", "s"),
        {"id": "s", "type": "sink", "wires": []}
    ]));
    let mut msg = Msg::with_payload("hecho");
    msg.set("responseTopic", "respuestas/42").unwrap();
    let (_, got) = publish_until_flowing(&rt, &mut rx, msg).await;
    assert_eq!(got.get("topic"), Some(&variant!("respuestas/42")));
    assert_eq!(got.get("payload"), Some(&variant!("hecho")));
}

#[tokio::test(flavor = "multi_thread")]
async fn announced_json_that_is_not_json_goes_to_catch() {
    let port = start_broker();
    let (rt, mut rx) = deploy(json!([
        broker_node(port, json!({})),
        mqtt_out(json!({"topic": "v5/json", "contentType": "application/json"})),
        mqtt_in("sub", "v5/json", "auto", "ok"),
        {"id": "c", "type": "catch", "scope": ["sub"], "wires": [["err"]]},
        {"id": "ok", "type": "sink", "wires": []},
        {"id": "err", "type": "sink", "wires": []}
    ]));
    let (sink, got) =
        publish_until_flowing(&rt, &mut rx, Msg::with_payload("esto no es json")).await;
    assert_eq!(sink, "err");
    assert!(got.get("error.message").is_some());
    assert_eq!(
        got.get("payload"),
        Some(&Variant::bytes(&b"esto no es json"[..]))
    );

    // Con application/octet-stream llega como bytes aunque sea texto.
    let (rt, mut rx) = deploy(json!([
        broker_node(port, json!({})),
        mqtt_out(json!({"topic": "v5/bin", "contentType": "application/octet-stream"})),
        mqtt_in("sub", "v5/bin", "auto-detect", "ok"),
        {"id": "ok", "type": "sink", "wires": []}
    ]));
    let (_, got) = publish_until_flowing(&rt, &mut rx, Msg::with_payload("texto")).await;
    assert_eq!(got.get("payload"), Some(&Variant::bytes(&b"texto"[..])));
}

#[tokio::test(flavor = "multi_thread")]
async fn birth_message_carries_its_properties() {
    let port = start_broker();
    let (_rt, mut rx) = deploy(json!([
        broker_node(port, json!({"birthTopic": "estado", "birthPayload": "en marcha",
            "birthMsg": {"contentType": "text/plain", "userProps": "{\"fase\": \"nacimiento\"}"}})),
        {"id": "sub", "type": "mqtt in", "broker": "broker", "topic": "estado", "qos": "0",
         "datatype": "utf8", "nl": "false", "rap": "true", "rh": "0", "wires": [["s"]]},
        {"id": "s", "type": "sink", "wires": []}
    ]));
    let (_, got) = next(&mut rx).await;
    assert_eq!(got.get("payload"), Some(&variant!("en marcha")));
    assert_eq!(got.get("contentType"), Some(&variant!("text/plain")));
    assert_eq!(
        got.get("userProperties"),
        Some(&variant!({"fase": "nacimiento"}))
    );
}

/// Un mensaje para `mqtt out` con tema, alias y payload.
fn aliased(topic: &str, alias: Value, payload: &str) -> Msg {
    let mut msg = Msg::with_payload(payload);
    msg.set("topic", topic).unwrap();
    msg.set("topicAlias", Variant::from(alias)).unwrap();
    msg
}

#[tokio::test(flavor = "multi_thread")]
async fn topic_alias_publishes_reach_their_topic() {
    let port = start_broker();
    let (rt, mut rx) = deploy(json!([
        broker_node(port, json!({})),
        mqtt_out(json!({})),
        mqtt_in("sub", "alias/#", "utf8", "s"),
        {"id": "s", "type": "sink", "wires": []}
    ]));
    let mut ready = Msg::with_payload("listo");
    ready.set("topic", "alias/listo").unwrap();
    publish_until_flowing(&rt, &mut rx, ready).await;

    // La primera vez el alias viaja con el tema y después solo el alias;
    // rumqttd (que admite 4096 alias) los resuelve. Un alias fuera de rango
    // se ignora, como en Node-RED, sin romper la conexión.
    let sent = [
        ("alias/a", json!(1), "1"),
        ("alias/a", json!("1"), "2"),
        ("alias/b", json!(2), "3"),
        ("alias/a", json!(1), "4"),
        ("alias/c", json!(1), "5"),
        ("alias/c", json!(1), "6"),
        ("alias/b", json!(2), "7"),
        ("alias/d", json!(5000), "8"),
        ("alias/a", json!(0), "9"),
    ];
    for (topic, alias, payload) in &sent {
        rt.send("pub", aliased(topic, alias.clone(), payload))
            .await
            .unwrap();
    }
    for (topic, _, payload) in &sent {
        let (_, got) = next(&mut rx).await;
        assert_eq!(got.get("topic"), Some(&variant!(*topic)));
        assert_eq!(got.get("payload"), Some(&variant!(*payload)));
        assert!(got.get("topicAlias").is_none());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn incoming_topic_aliases_are_resolved() {
    let port = start_broker();
    // Con topicAliasMaximum el broker puede enviar alias: rumqttd los usa a
    // partir del segundo mensaje de cada suscripción, con el tema vacío.
    let (rt, mut rx) = deploy(json!([
        broker_node(port, json!({"topicAliasMaximum": "10"})),
        mqtt_out(json!({"topic": "alias/entrada"})),
        mqtt_in("sub", "alias/entrada", "utf8", "s"),
        {"id": "s", "type": "sink", "wires": []}
    ]));
    publish_until_flowing(&rt, &mut rx, Msg::with_payload("listo")).await;
    for n in 0..3 {
        rt.send("pub", Msg::with_payload(n.to_string()))
            .await
            .unwrap();
    }
    for n in 0..3 {
        let (_, got) = next(&mut rx).await;
        assert_eq!(got.get("topic"), Some(&variant!("alias/entrada")));
        assert_eq!(got.get("payload"), Some(&Variant::from(n.to_string())));
    }
}

#[test]
fn unsupported_protocol_versions_fail_at_deploy() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let sub =
        json!({"id": "sub", "type": "mqtt in", "broker": "broker", "topic": "a", "wires": []});
    for (extra, expected) in [
        (json!({"protocolVersion": "3"}), "3.1"),
        (json!({"protocolVersion": "4", "compatmode": true}), "3.1"),
        (json!({"protocolVersion": "6"}), "protocolVersion 6"),
    ] {
        let err = try_deploy(json!([broker_node(1883, extra), sub]))
            .err()
            .unwrap();
        assert!(format!("{err:#}").contains(expected), "{err:#}");
    }
}

#[cfg(feature = "websocket")]
#[tokio::test(flavor = "multi_thread")]
async fn properties_over_websocket() {
    let port = start_broker();
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let bridge = common::ws_bridge(port, seen_tx).await;
    let (rt, mut rx) = deploy(json!([
        broker_node(1883, json!({"broker": format!("ws://127.0.0.1:{bridge}/mqtt")})),
        mqtt_out(json!({})),
        mqtt_in("sub", "v5/#", "auto-detect", "s"),
        {"id": "s", "type": "sink", "wires": []}
    ]));
    let (path, protocols) = timeout(WAIT, seen.recv()).await.unwrap().unwrap();
    assert_eq!((path.as_str(), protocols.as_str()), ("/mqtt", "mqtt"));

    let mut msg = Msg::with_payload("hola");
    msg.set("topic", "v5/ws").unwrap();
    msg.set("userProperties", variant!({"por": "websocket"}))
        .unwrap();
    let (_, got) = publish_until_flowing(&rt, &mut rx, msg).await;
    assert_eq!(got.get("payload"), Some(&variant!("hola")));
    assert_eq!(
        got.get("userProperties"),
        Some(&variant!({"por": "websocket"}))
    );
}
