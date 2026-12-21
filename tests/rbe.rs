//! El nodo `rbe` («filter»): por cambio, por banda muerta y por banda
//! estrecha, por topic, con `msg.reset` y con bytes.
//!
//! El comportamiento de referencia es el de `rbe.js` de Node-RED 4.x.

mod common;

use std::time::Duration;

use common::{Arrivals, assert_quiet, deploy, next, try_deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use serde_json::{Value, json};
use tokio::time::timeout;

/// Un `rbe` con la configuración dada (sobre la que exporta el editor por
/// defecto), conectado a un sink.
fn rbe(config: Value) -> Value {
    let mut node = json!({
        "id": "f", "type": "rbe", "name": "", "func": "rbe", "gap": "", "start": "",
        "inout": "out", "septopics": true, "property": "payload", "topi": "topic",
        "wires": [["out"]]
    });
    for (key, value) in config.as_object().unwrap() {
        node[key] = value.clone();
    }
    json!([node, {"id": "out", "type": "sink", "wires": []}])
}

fn with_topic(payload: impl Into<Variant>, topic: &str) -> Msg {
    let mut msg = Msg::with_payload(payload);
    msg.set("topic", topic).unwrap();
    msg
}

/// Envía los valores en orden y devuelve los que han pasado. Con el reloj
/// en pausa, el tiempo solo avanza cuando todo el flujo está parado, así que
/// la espera final no corta nada.
async fn passed(rt: &Runtime, rx: &mut Arrivals, values: &[Value]) -> Vec<Value> {
    for value in values {
        rt.send("f", Msg::with_payload(value.clone()))
            .await
            .unwrap();
    }
    let mut out = Vec::new();
    while let Ok(Some((_, msg))) = timeout(Duration::from_secs(1), rx.recv()).await {
        out.push(msg.get("payload").unwrap().to_json());
    }
    out
}

#[tokio::test(start_paused = true)]
async fn blocks_until_the_value_changes() {
    let (rt, mut rx) = deploy(rbe(json!({})));
    let values = [
        json!(1),
        json!(1),
        json!(1.0),
        json!(2),
        json!("2"),
        json!("2"),
        json!({"a": [1, 2]}),
        json!({"a": [1, 2]}),
        json!({"a": [1, 3]}),
        json!(null),
        json!(null),
    ];
    assert_eq!(
        passed(&rt, &mut rx, &values).await,
        [
            json!(1),
            json!(2),
            json!("2"),
            json!({"a": [1, 2]}),
            json!({"a": [1, 3]}),
            json!(null)
        ]
    );
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn compares_bytes_by_content_and_keeps_them_intact() {
    let (rt, mut rx) = deploy(rbe(json!({})));
    let bytes = |data: &'static [u8]| Msg::with_payload(Variant::bytes(data));
    rt.send("f", bytes(&[0, 255, 1])).await.unwrap();
    rt.send("f", bytes(&[0, 255, 1])).await.unwrap();
    rt.send("f", bytes(&[0, 255, 2])).await.unwrap();
    assert_eq!(
        next(&mut rx).await.1.get("payload"),
        Some(&Variant::bytes(&[0, 255, 1][..]))
    );
    assert_eq!(
        next(&mut rx).await.1.get("payload"),
        Some(&Variant::bytes(&[0, 255, 2][..]))
    );
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn rbei_ignores_the_first_value() {
    let (rt, mut rx) = deploy(rbe(json!({"func": "rbei"})));
    let values = [json!(1), json!(1), json!(2), json!(2), json!(3)];
    assert_eq!(passed(&rt, &mut rx, &values).await, [json!(2), json!(3)]);
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn keeps_one_value_per_topic_and_resets() {
    let (rt, mut rx) = deploy(rbe(json!({})));
    for (payload, topic) in [(1, "a"), (1, "b"), (1, "a"), (2, "b")] {
        rt.send("f", with_topic(payload, topic)).await.unwrap();
    }
    for (payload, topic) in [(1, "a"), (1, "b"), (2, "b")] {
        let (_, msg) = next(&mut rx).await;
        assert_eq!(
            (msg.get("payload"), msg.get("topic")),
            (Some(&variant!(payload)), Some(&variant!(topic)))
        );
    }
    // msg.reset con topic olvida solo ese topic, y el mensaje sigue su camino.
    let mut reset = with_topic(2, "b");
    reset.set("reset", true).unwrap();
    rt.send("f", reset).await.unwrap();
    rt.send("f", with_topic(1, "a")).await.unwrap();
    assert_eq!(next(&mut rx).await.1.get("topic"), Some(&variant!("b")));
    assert_quiet(&mut rx).await;
    // Sin topic, msg.reset lo olvida todo.
    let mut reset = Msg::new();
    reset.set("reset", "").unwrap();
    rt.send("f", reset).await.unwrap();
    rt.send("f", with_topic(1, "a")).await.unwrap();
    assert_eq!(next(&mut rx).await.1.get("topic"), Some(&variant!("a")));
    rt.shutdown().await;

    // Sin separar por topic (y con el booleano como texto), todo es un único valor.
    let (rt, mut rx) = deploy(rbe(json!({"septopics": "false"})));
    rt.send("f", with_topic(1, "a")).await.unwrap();
    rt.send("f", with_topic(1, "b")).await.unwrap();
    assert_eq!(next(&mut rx).await.1.get("topic"), Some(&variant!("a")));
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn other_property_and_topic_property() {
    let (rt, mut rx) = deploy(rbe(
        json!({"property": "datos.valor", "topi": "datos.sensor"}),
    ));
    let reading = |sensor: &str, valor: i32| {
        let mut msg = Msg::new();
        msg.set("datos", json!({"sensor": sensor, "valor": valor}))
            .unwrap();
        msg
    };
    for (sensor, valor) in [("s1", 1), ("s2", 1), ("s1", 1), ("s1", 2)] {
        rt.send("f", reading(sensor, valor)).await.unwrap();
    }
    // Sin la propiedad, el mensaje se ignora.
    rt.send("f", Msg::with_payload(1)).await.unwrap();
    for (sensor, valor) in [("s1", 1), ("s2", 1), ("s1", 2)] {
        let (_, msg) = next(&mut rx).await;
        assert_eq!(
            msg.get("datos"),
            Some(&variant!({"sensor": sensor, "valor": valor}))
        );
    }
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn deadband_modes() {
    // La banda llega como texto, como la guarda el editor.
    let (rt, mut rx) = deploy(rbe(json!({"func": "deadband", "gap": "10"})));
    let values = [0, 5, 10, 11, 15, 21, 22].map(|n| json!(n));
    assert_eq!(
        passed(&rt, &mut rx, &values).await,
        [json!(0), json!(11), json!(22)]
    );
    rt.shutdown().await;

    let (rt, mut rx) = deploy(rbe(json!({"func": "deadbandEq", "gap": 10})));
    let values = [0, 10, 15, 20].map(|n| json!(n));
    assert_eq!(
        passed(&rt, &mut rx, &values).await,
        [json!(0), json!(10), json!(20)]
    );
    rt.shutdown().await;

    // Comparando con la última entrada y no con la última salida.
    let (rt, mut rx) = deploy(rbe(json!({"func": "deadband", "gap": "10", "inout": "in"})));
    let values = [0, 5, 12, 30].map(|n| json!(n));
    assert_eq!(passed(&rt, &mut rx, &values).await, [json!(0), json!(30)]);
    rt.shutdown().await;

    // En porcentaje del valor anterior; los textos numéricos cuentan como números.
    let (rt, mut rx) = deploy(rbe(json!({"func": "deadband", "gap": "10%"})));
    let values = [
        json!(100),
        json!("105"),
        json!("111 ºC"),
        json!(120),
        json!(123),
    ];
    assert_eq!(
        passed(&rt, &mut rx, &values).await,
        [json!(100), json!("111 ºC"), json!(123)]
    );
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn narrowband_modes() {
    let (rt, mut rx) = deploy(rbe(json!({"func": "narrowband", "gap": "5"})));
    let values = [10, 20, 13, 18, 30].map(|n| json!(n));
    assert_eq!(
        passed(&rt, &mut rx, &values).await,
        [json!(10), json!(13), json!(18)]
    );
    rt.shutdown().await;

    // Con valor inicial (como texto) y sin dejar pasar el límite de la banda.
    let (rt, mut rx) = deploy(rbe(
        json!({"func": "narrowbandEq", "gap": "5", "start": "100"}),
    ));
    let values = [10, 98, 103, 101].map(|n| json!(n));
    assert_eq!(passed(&rt, &mut rx, &values).await, [json!(98), json!(101)]);
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn non_numbers_in_band_modes_are_only_a_warning() {
    // Como en Node-RED, un valor que no es un número no es un error: no
    // llega a los `catch`, solo deja un aviso.
    let (rt, mut rx) = deploy(json!([
        {"id": "tab", "type": "tab", "label": "Flujo 1"},
        {"id": "f", "type": "rbe", "z": "tab", "func": "deadband", "gap": "1", "start": "",
         "inout": "out", "septopics": true, "property": "payload", "topi": "topic",
         "wires": [["out"]]},
        {"id": "c", "type": "catch", "z": "tab", "scope": null, "wires": [["errores"]]},
        {"id": "out", "type": "sink", "z": "tab", "wires": []},
        {"id": "errores", "type": "sink", "z": "tab", "wires": []}
    ]));
    rt.send("f", Msg::with_payload("hola")).await.unwrap();
    rt.send("f", Msg::with_payload(true)).await.unwrap();
    rt.send("f", Msg::with_payload(5)).await.unwrap();
    let (to, msg) = next(&mut rx).await;
    assert_eq!(
        (to.as_str(), msg.get("payload")),
        ("out", Some(&variant!(5)))
    );
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn invalid_config_fails_the_deploy() {
    assert!(try_deploy(rbe(json!({}))).is_ok());
    assert!(try_deploy(rbe(json!({"func": "jsonata"}))).is_err());
    assert!(try_deploy(rbe(json!({"inout": "both"}))).is_err());
    assert!(try_deploy(rbe(json!({"func": "deadband", "gap": "mucho"}))).is_err());
    assert!(try_deploy(rbe(json!({"func": "narrowband", "start": "x"}))).is_err());
    assert!(try_deploy(rbe(json!({"septopics": "quizá"}))).is_err());
    assert!(try_deploy(rbe(json!({"property": "a..b"}))).is_err());
}
