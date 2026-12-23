//! El nodo `batch`: por número, por intervalo y por topics.
//!
//! El comportamiento de referencia es el de `19-batch.js` de Node-RED 5.0.

mod common;

use std::time::Duration;

use common::{Arrivals, assert_quiet, deploy, next, try_deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use serde_json::{Value, json};
use tokio::time::Instant;

/// Un `batch` con la configuración dada sobre la que trae el editor.
fn batch(config: Value) -> Value {
    let mut node = json!({
        "id": "b", "type": "batch", "z": "tab", "name": "", "mode": "count", "count": 10,
        "overlap": 0, "interval": 10, "allowEmptySequence": false, "honourParts": false,
        "topics": [{"topic": ""}], "wires": [["out"]]
    });
    for (key, value) in config.as_object().unwrap() {
        node[key] = value.clone();
    }
    json!([
        {"id": "tab", "type": "tab", "label": "Flujo 1"},
        node,
        {"id": "c", "type": "catch", "z": "tab", "scope": null, "wires": [["errores"]]},
        {"id": "out", "type": "sink", "z": "tab", "wires": []},
        {"id": "errores", "type": "sink", "z": "tab", "wires": []}
    ])
}

async fn send(rt: &Runtime, payloads: impl IntoIterator<Item = i32>) {
    for n in payloads {
        rt.send("b", Msg::with_payload(n)).await.unwrap();
    }
}

async fn reset(rt: &Runtime) {
    let mut msg = Msg::with_payload("no cuenta");
    msg.set("reset", true).unwrap();
    rt.send("b", msg).await.unwrap();
}

/// Recibe una secuencia entera, comprueba su `msg.parts` y devuelve los payload.
async fn sequence(rx: &mut Arrivals) -> Vec<Value> {
    let mut payloads = Vec::new();
    let mut id = None;
    loop {
        let (sink, msg) = next(rx).await;
        assert_eq!(sink, "out", "{msg}");
        let this = msg.get("parts.id").cloned().unwrap();
        assert_eq!(*id.get_or_insert(this.clone()), this);
        assert_eq!(msg.get("parts.index"), Some(&variant!(payloads.len())));
        payloads.push(msg.get("payload").unwrap().to_json());
        if msg.get("parts.count") == Some(&variant!(payloads.len())) {
            return payloads;
        }
    }
}

fn part(topic: &str, id: &str, index: usize, count: usize) -> Msg {
    let mut msg = Msg::with_payload(format!("{topic}{id}{index}"));
    msg.set("topic", topic).unwrap();
    msg.set(
        "parts",
        variant!({"id": id, "index": index, "count": count, "ch": ","}),
    )
    .unwrap();
    msg
}

#[tokio::test(start_paused = true)]
async fn groups_by_count() {
    let (rt, mut rx) = deploy(batch(json!({"count": "3", "overlap": "0"})));
    let first = Msg::with_payload(0);
    let id = first.get("_msgid").cloned();
    rt.send("b", first).await.unwrap();
    send(&rt, 1..8).await;
    // El id de la secuencia es el del primer mensaje.
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("parts.id").cloned(), id);
    assert_eq!(
        msg.get("parts").and_then(|p| p.get("count")),
        Some(&variant!(3))
    );
    next(&mut rx).await;
    next(&mut rx).await;
    assert_eq!(sequence(&mut rx).await, [3, 4, 5]);
    // El 6 y el 7 esperan al siguiente.
    assert_quiet(&mut rx).await;
    send(&rt, [8]).await;
    assert_eq!(sequence(&mut rx).await, [6, 7, 8]);
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn groups_overlap() {
    let (rt, mut rx) = deploy(batch(json!({"count": 3, "overlap": 2})));
    send(&rt, 0..5).await;
    assert_eq!(sequence(&mut rx).await, [0, 1, 2]);
    assert_eq!(sequence(&mut rx).await, [1, 2, 3]);
    assert_eq!(sequence(&mut rx).await, [2, 3, 4]);
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn reset_forgets_the_pending_messages() {
    let (rt, mut rx) = deploy(batch(json!({"count": 2})));
    send(&rt, [1]).await;
    reset(&rt).await;
    send(&rt, [2, 3]).await;
    assert_eq!(sequence(&mut rx).await, [2, 3]);
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn honour_parts_closes_the_group_with_the_last_part() {
    let msgs = || (0..3).map(|i| part("t", "s", i, 3));
    let (rt, mut rx) = deploy(batch(json!({"count": 2, "honourParts": "true"})));
    for msg in msgs() {
        rt.send("b", msg).await.unwrap();
    }
    assert_eq!(sequence(&mut rx).await, ["ts0", "ts1"]);
    // Lo que no toca `batch` de msg.parts se conserva.
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!("ts2")));
    assert_eq!(msg.get("parts.index"), Some(&variant!(0)));
    assert_eq!(msg.get("parts.count"), Some(&variant!(1)));
    assert_eq!(msg.get("parts.ch"), Some(&variant!(",")));
    rt.shutdown().await;

    // Sin la opción, el último espera a completar el grupo.
    let (rt, mut rx) = deploy(batch(json!({"count": 2})));
    for msg in msgs() {
        rt.send("b", msg).await.unwrap();
    }
    assert_eq!(sequence(&mut rx).await, ["ts0", "ts1"]);
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn groups_by_interval() {
    let start = Instant::now();
    let (rt, mut rx) = deploy(batch(json!({"mode": "interval", "interval": "2"})));
    send(&rt, [1, 2]).await;
    assert_eq!(sequence(&mut rx).await, [1, 2]);
    assert_eq!(start.elapsed().as_secs(), 2);
    // Un intervalo sin mensajes no envía nada.
    tokio::time::sleep(Duration::from_secs(3)).await;
    send(&rt, [3]).await;
    assert_eq!(sequence(&mut rx).await, [3]);
    assert_eq!(start.elapsed().as_secs(), 6);
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn reset_restarts_the_interval() {
    let start = Instant::now();
    let (rt, mut rx) = deploy(batch(json!({"mode": "interval", "interval": 10})));
    send(&rt, [1]).await;
    tokio::time::sleep(Duration::from_secs(6)).await;
    reset(&rt).await;
    send(&rt, [2]).await;
    assert_eq!(sequence(&mut rx).await, [2]);
    assert_eq!(start.elapsed().as_secs(), 16);
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn an_empty_interval_can_send_an_empty_message() {
    let (rt, mut rx) = deploy(batch(
        json!({"mode": "interval", "interval": 1, "allowEmptySequence": true}),
    ));
    assert_eq!(sequence(&mut rx).await, [Value::Null]);
    send(&rt, [1]).await;
    assert_eq!(sequence(&mut rx).await, [json!(1)]);
    assert_eq!(sequence(&mut rx).await, [Value::Null]);
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn concatenates_sequences_by_topic() {
    let (rt, mut rx) = deploy(batch(
        json!({"mode": "concat", "topics": [{"topic": "b"}, {"topic": "a"}]}),
    ));
    let msgs = [
        part("a", "1", 0, 2),
        part("x", "9", 0, 1),
        part("a", "2", 0, 1),
        part("a", "1", 1, 2),
        part("b", "3", 0, 1),
        part("b", "4", 0, 1),
    ];
    for msg in msgs {
        rt.send("b", msg).await.unwrap();
    }
    // Los topics, en el orden de la lista; las secuencias, en el de llegada.
    assert_eq!(sequence(&mut rx).await, ["b30", "a10", "a11"]);
    assert_eq!(sequence(&mut rx).await, ["b40", "a20"]);
    rt.send("b", part("a", "5", 0, 1)).await.unwrap();
    reset(&rt).await;
    rt.send("b", part("b", "6", 0, 1)).await.unwrap();
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn a_message_without_parts_is_an_error_when_concatenating() {
    let (rt, mut rx) = deploy(batch(json!({"mode": "concat", "topics": [{"topic": "a"}]})));
    let mut msg = Msg::with_payload("suelto");
    msg.set("topic", "a").unwrap();
    rt.send("b", msg).await.unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "errores");
    assert_eq!(msg.get("payload"), Some(&variant!("suelto")));
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn a_bad_parts_only_loses_its_message_and_bytes_stay_intact() {
    let (rt, mut rx) = deploy(batch(json!({"count": 2})));
    let data = Variant::bytes(&b"\x00\xff"[..]);
    rt.send("b", Msg::with_payload(data.clone())).await.unwrap();
    let mut bad = Msg::with_payload("malo");
    bad.set("parts", "texto").unwrap();
    rt.send("b", bad).await.unwrap();
    assert_eq!(next(&mut rx).await.0, "errores");
    send(&rt, [2]).await;
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "out");
    assert_eq!(msg.get("payload"), Some(&data));
    assert_eq!(next(&mut rx).await.1.get("parts.count"), Some(&variant!(2)));
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn invalid_config_fails_the_deploy() {
    assert!(try_deploy(batch(json!({}))).is_ok());
    for bad in [
        json!({"mode": "time"}),
        json!({"count": 0}),
        json!({"count": "dos"}),
        json!({"count": 1.5}),
        json!({"count": 2, "overlap": 2}),
        json!({"overlap": -1}),
        json!({"mode": "interval", "interval": 0}),
        json!({"mode": "interval", "interval": "1e300"}),
        json!({"honourParts": "quizá"}),
    ] {
        assert!(try_deploy(batch(bad.clone())).is_err(), "{bad}");
    }
}
