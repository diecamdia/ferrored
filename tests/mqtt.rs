//! Nodos MQTT contra un broker rumqttd embebido en el propio test.

mod common;

use std::time::Duration;

use common::{Arrivals, deploy, try_deploy};
use ferrored::{Msg, Variant, variant};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(10);

/// Arranca un broker en un puerto libre de 127.0.0.1 y devuelve el puerto.
fn start_broker() -> u16 {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let config: rumqttd::Config = serde_json::from_value(json!({
        "id": 0,
        "router": {"max_connections": 100, "max_outgoing_packet_count": 200,
                   "max_segment_size": 104857600, "max_segment_count": 10},
        "v4": {"1": {"name": "v4-1", "listen": format!("127.0.0.1:{port}"), "next_connection_delay_ms": 1,
                     "connections": {"connection_timeout_ms": 60000, "max_payload_size": 1048576,
                                     "max_inflight_count": 100, "dynamic_filters": true}}}
    }))
    .unwrap();
    std::thread::spawn(move || {
        let mut broker = rumqttd::Broker::new(config);
        broker.start().unwrap();
    });
    // Espera a que escuche.
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return port;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("el broker no arrancó");
}

fn broker_node(port: u16, extra: Value) -> Value {
    let mut node = json!({
        "id": "broker", "type": "mqtt-broker", "name": "local", "broker": "127.0.0.1", "port": port.to_string(),
        "clientid": "", "autoConnect": true, "usetls": false, "protocolVersion": "4", "keepalive": "60",
        "cleansession": true, "autoUnsubscribe": true,
        "birthTopic": "", "birthQos": "0", "birthRetain": "false", "birthPayload": "", "birthMsg": {},
        "closeTopic": "", "closeQos": "0", "closeRetain": "false", "closePayload": "", "closeMsg": {},
        "willTopic": "", "willQos": "0", "willRetain": "false", "willPayload": "", "willMsg": {},
        "userProps": "", "sessionExpiry": ""
    });
    node.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    node
}

async fn next(rx: &mut Arrivals) -> (String, Msg) {
    timeout(WAIT, rx.recv()).await.expect("no llegó ningún mensaje").expect("canal cerrado")
}

/// Publica `msg` por `node` hasta que llegue algo a todos los `sinks`: así
/// se sabe que las suscripciones ya están activas. Devuelve lo primero que
/// llegó a cada uno, en el orden de `sinks`.
async fn publish_until_flowing(
    rt: &ferrored::Runtime,
    rx: &mut Arrivals,
    node: &str,
    msg: Msg,
    sinks: &[&str],
) -> Vec<Msg> {
    let mut first: Vec<Option<Msg>> = vec![None; sinks.len()];
    for _ in 0..100 {
        rt.send(node, msg.clone()).await.unwrap();
        while let Ok(Some((sink, arrival))) = timeout(Duration::from_millis(100), rx.recv()).await {
            let i = sinks.iter().position(|s| *s == sink).expect("sink inesperado");
            first[i].get_or_insert(arrival);
        }
        if first.iter().all(Option::is_some) {
            // Descarta las copias de los intentos anteriores que aún vengan.
            sleep(Duration::from_millis(200)).await;
            while rx.try_recv().is_ok() {}
            return first.into_iter().flatten().collect();
        }
    }
    panic!("los mensajes no llegan a través del broker");
}

#[tokio::test(flavor = "multi_thread")]
async fn publish_and_subscribe_with_datatypes() {
    let port = start_broker();
    let (rt, mut rx) = deploy(json!([
        broker_node(port, json!({})),
        {"id": "pub", "type": "mqtt out", "broker": "broker", "topic": "", "qos": "", "retain": "",
         "respTopic": "", "contentType": "", "userProps": "", "correl": "", "expiry": "", "wires": []},
        {"id": "auto", "type": "mqtt in", "broker": "broker", "topic": "sensores/+/temp", "qos": "1",
         "datatype": "auto-detect", "nl": false, "rap": true, "rh": 0, "inputs": 0, "wires": [["s-auto"]]},
        {"id": "buf", "type": "mqtt in", "broker": "broker", "topic": "sensores/+/temp", "qos": "1",
         "datatype": "buffer", "wires": [["s-buf"]]},
        {"id": "s-auto", "type": "sink", "wires": []},
        {"id": "s-buf", "type": "sink", "wires": []}
    ]));

    let mut msg = Msg::with_payload(variant!({"t": 21.5}));
    msg.set("topic", "sensores/salon/temp").unwrap();
    publish_until_flowing(&rt, &mut rx, "pub", msg.clone(), &["s-auto", "s-buf"]).await;

    rt.send("pub", msg).await.unwrap();
    // Los dos nodos comparten conexión y filtro: el broker envía una copia
    // y el runtime la reparte a ambos.
    let mut got = [next(&mut rx).await, next(&mut rx).await];
    got.sort_by(|a, b| a.0.cmp(&b.0));
    let (_, auto) = &got[0];
    assert_eq!(auto.get("payload"), Some(&variant!({"t": 21.5})), "auto-detect interpreta el JSON");
    assert_eq!(auto.get("topic"), Some(&variant!("sensores/salon/temp")));
    assert_eq!(auto.get("retain"), Some(&variant!(false)));
    let (_, buf) = &got[1];
    assert_eq!(buf.get("payload"), Some(&Variant::bytes(&br#"{"t":21.5}"#[..])));

    // Bytes que no son UTF-8: llegan tal cual a los dos.
    let mut msg = Msg::with_payload(Variant::bytes(vec![0u8, 159, 255]));
    msg.set("topic", "sensores/cocina/temp").unwrap();
    msg.set("qos", 1).unwrap();
    rt.send("pub", msg).await.unwrap();
    for _ in 0..2 {
        let (_, m) = next(&mut rx).await;
        assert_eq!(m.get("payload"), Some(&Variant::bytes(vec![0u8, 159, 255])));
        assert_eq!(m.get("qos"), Some(&variant!(1)));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn retained_message_and_birth() {
    let port = start_broker();

    // Primer despliegue: publica un mensaje retenido con el tema del nodo.
    let (rt, mut rx) = deploy(json!([
        broker_node(port, json!({"birthTopic": "estado", "birthPayload": "en marcha"})),
        {"id": "pub", "type": "mqtt out", "broker": "broker", "topic": "config/modo", "qos": "1",
         "retain": "true", "wires": []},
        {"id": "birth", "type": "mqtt in", "broker": "broker", "topic": "estado", "qos": "0",
         "datatype": "utf8", "wires": [["s"]]},
        {"id": "s", "type": "sink", "wires": []}
    ]));
    let (_, birth) = next(&mut rx).await;
    assert_eq!(birth.get("payload"), Some(&variant!("en marcha")));
    rt.send("pub", Msg::with_payload(3)).await.unwrap();
    sleep(Duration::from_millis(300)).await;
    rt.shutdown().await;

    // Segundo despliegue: al suscribirse recibe el retenido.
    let (_rt, mut rx) = deploy(json!([
        broker_node(port, json!({})),
        {"id": "sub", "type": "mqtt in", "broker": "broker", "topic": "config/#", "qos": "1",
         "datatype": "json", "wires": [["s"]]},
        {"id": "s", "type": "sink", "wires": []}
    ]));
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!(3)));
    assert_eq!(msg.get("retain"), Some(&variant!(true)));
    assert_eq!(msg.get("topic"), Some(&variant!("config/modo")));
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_json_goes_to_catch() {
    let port = start_broker();
    let (rt, mut rx) = deploy(json!([
        broker_node(port, json!({})),
        {"id": "pub", "type": "mqtt out", "broker": "broker", "topic": "", "wires": []},
        {"id": "sub", "type": "mqtt in", "broker": "broker", "topic": "datos", "qos": "0",
         "datatype": "json", "wires": [["ok"]]},
        {"id": "c", "type": "catch", "scope": ["sub"], "wires": [["err"]]},
        {"id": "ok", "type": "sink", "wires": []},
        {"id": "err", "type": "sink", "wires": []}
    ]));
    let mut msg = Msg::with_payload("esto no es json");
    msg.set("topic", "datos").unwrap();
    let caught = publish_until_flowing(&rt, &mut rx, "pub", msg, &["err"]).await.remove(0);
    assert!(caught.get("error.message").is_some());
    assert_eq!(caught.get("payload"), Some(&Variant::bytes(&b"esto no es json"[..])));
}

#[tokio::test(flavor = "multi_thread")]
async fn publish_without_topic_is_an_error() {
    let port = start_broker();
    let (rt, mut rx) = deploy(json!([
        broker_node(port, json!({})),
        {"id": "pub", "type": "mqtt out", "broker": "broker", "topic": "", "wires": []},
        {"id": "c", "type": "catch", "scope": null, "wires": [["err"]]},
        {"id": "err", "type": "sink", "wires": []}
    ]));
    rt.send("pub", Msg::with_payload("hola")).await.unwrap();
    let (_, caught) = next(&mut rx).await;
    let text = caught.get("error.message").and_then(Variant::as_str).unwrap();
    assert!(text.contains("tema"), "{text}");
}

#[test]
fn unsupported_broker_options_fail_at_deploy() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let sub = json!({"id": "sub", "type": "mqtt in", "broker": "broker", "topic": "a", "wires": []});
    let mut cases = vec![
        (json!({"protocolVersion": "3"}), "3.1"),
        (json!({"broker": "ws://"}), "ws://"),
    ];
    // Sin la feature `websocket`, MQTT sobre websockets falla al desplegar
    // (con ella lo prueba `mqtt_over_websocket` más abajo).
    if cfg!(not(feature = "websocket")) {
        cases.push((json!({"broker": "ws://localhost:8080"}), "feature «websocket»"));
        cases.push((json!({"broker": "wss://localhost/mqtt"}), "feature «websocket»"));
    }
    // Sin la feature `tls`, TLS falla al desplegar (con ella lo prueba tests/tls.rs).
    if cfg!(not(feature = "tls")) {
        cases.push((json!({"usetls": true}), "feature «tls»"));
        cases.push((json!({"broker": "mqtts://localhost"}), "feature «tls»"));
    }
    for (extra, expected) in cases {
        let err = try_deploy(json!([broker_node(1883, extra), sub])).err().unwrap();
        assert!(format!("{err:#}").contains(expected), "{err:#}");
    }
    let err = try_deploy(json!([
        {"id": "sub", "type": "mqtt in", "broker": "nadie", "topic": "a", "wires": []}
    ]))
    .err()
    .unwrap();
    assert!(format!("{err:#}").contains("nadie"), "{err:#}");
}

#[tokio::test(flavor = "multi_thread")]
async fn close_message_on_shutdown() {
    let port = start_broker();
    let (watcher, mut rx) = deploy(json!([
        broker_node(port, json!({})),
        {"id": "pub", "type": "mqtt out", "broker": "broker", "topic": "estado", "wires": []},
        {"id": "sub", "type": "mqtt in", "broker": "broker", "topic": "estado", "qos": "1",
         "datatype": "utf8", "wires": [["s"]]},
        {"id": "s", "type": "sink", "wires": []}
    ]));
    publish_until_flowing(&watcher, &mut rx, "pub", Msg::with_payload("prueba"), &["s"]).await;

    let (other, _rx) = deploy(json!([
        broker_node(port, json!({"birthTopic": "estado", "birthPayload": "en marcha",
                                 "closeTopic": "estado", "closePayload": "parado", "closeQos": "1"})),
        {"id": "pub", "type": "mqtt out", "broker": "broker", "topic": "otro", "wires": []}
    ]));
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!("en marcha")));
    other.shutdown().await;
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!("parado")));
}

#[cfg(feature = "websocket")]
#[tokio::test(flavor = "multi_thread")]
async fn mqtt_over_websocket() {
    let port = start_broker();
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let bridge = common::ws_bridge(port, seen_tx).await;
    // La URL en `broker`, como la guarda el editor (el puerto del nodo no cuenta).
    let (rt, mut rx) = deploy(json!([
        broker_node(1883, json!({"broker": format!("ws://127.0.0.1:{bridge}/mqtt")})),
        {"id": "pub", "type": "mqtt out", "broker": "broker", "topic": "ws/prueba", "qos": "1", "retain": "",
         "wires": []},
        {"id": "sub", "type": "mqtt in", "broker": "broker", "topic": "ws/#", "qos": "1",
         "datatype": "buffer", "wires": [["s"]]},
        {"id": "s", "type": "sink", "wires": []}
    ]));
    let (path, protocols) = timeout(WAIT, seen.recv()).await.unwrap().unwrap();
    assert_eq!((path.as_str(), protocols.as_str()), ("/mqtt", "mqtt"));

    let data = Variant::bytes(vec![0u8, 255, 10, 13]);
    let got = publish_until_flowing(&rt, &mut rx, "pub", Msg::with_payload(data.clone()), &["s"]).await;
    assert_eq!(got[0].get("payload"), Some(&data));
    assert_eq!(got[0].get("topic"), Some(&variant!("ws/prueba")));
}
