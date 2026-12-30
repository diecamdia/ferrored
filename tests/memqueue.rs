//! La cola en memoria: `memory-queue`, `memqueue in`, `memqueue out`, `memqueue ack` y
//! `memqueue resend`, como node-red-contrib-memory-queue 3.0.0.

mod common;

use common::{Arrivals, assert_quiet, deploy, next, try_deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use serde_json::{Value, json};

/// Una cola con sus nodos: `in` (a `copy`), `out` (a `got`), `ack` y `resend`.
fn flow(queue: Value, extra: Value) -> Value {
    let mut nodes = vec![
        json!({"id": "q", "type": "memory-queue", "name": "cola"}),
        json!({"id": "in", "type": "memqueue in", "z": "t", "name": "", "queue": "q", "wires": [["copy"]]}),
        json!({"id": "out", "type": "memqueue out", "z": "t", "name": "", "queue": "q", "wires": [["got"]]}),
        json!({"id": "ack", "type": "memqueue ack", "z": "t", "name": "", "queue": "q", "wires": []}),
        json!({"id": "resend", "type": "memqueue resend", "z": "t", "name": "", "queue": "q", "wires": []}),
        json!({"id": "copy", "type": "sink", "z": "t", "wires": []}),
        json!({"id": "got", "type": "sink", "z": "t", "wires": []}),
    ];
    let fields = queue.as_object().unwrap().clone();
    nodes[0].as_object_mut().unwrap().extend(fields);
    nodes.extend(extra.as_array().unwrap().iter().cloned());
    Value::Array(nodes)
}

async fn send(rt: &Runtime, id: &str, payload: impl Into<Variant>) {
    rt.send(id, Msg::with_payload(payload.into()))
        .await
        .unwrap();
}

/// Encola y espera la copia que reenvía el `in`; si además sale algo por el
/// `out`, lo devuelve.
async fn push(rt: &Runtime, rx: &mut Arrivals, payload: i64, emits: bool) -> Option<Variant> {
    send(rt, "in", payload).await;
    let mut got = None;
    for _ in 0..1 + usize::from(emits) {
        let (id, msg) = next(rx).await;
        match id.as_str() {
            "copy" => assert_eq!(msg.get("payload"), Some(&variant!(payload))),
            _ => got = msg.get("payload").cloned(),
        }
    }
    got
}

async fn out(rx: &mut Arrivals) -> Variant {
    let (id, msg) = next(rx).await;
    assert_eq!(id, "got");
    msg.get("payload").cloned().unwrap()
}

#[tokio::test(start_paused = true)]
async fn one_at_a_time_until_acknowledged() {
    let (rt, mut rx) = deploy(flow(json!({"size": "100", "discard": true}), json!([])));
    // Un `ack` con la cola vacía no hace nada.
    send(&rt, "ack", 0).await;
    assert_quiet(&mut rx).await;

    assert_eq!(push(&rt, &mut rx, 1, true).await, Some(variant!(1)));
    push(&rt, &mut rx, 2, false).await;
    push(&rt, &mut rx, 3, false).await;
    assert_quiet(&mut rx).await;
    // Otra vez el mismo, sin quitarlo.
    send(&rt, "resend", 0).await;
    assert_eq!(out(&mut rx).await, variant!(1));
    for expected in [2, 3] {
        send(&rt, "ack", "cualquier cosa").await;
        assert_eq!(out(&mut rx).await, variant!(expected));
    }
    send(&rt, "ack", 0).await;
    send(&rt, "resend", 0).await;
    assert_quiet(&mut rx).await;
    // Vacía otra vez: el siguiente sale solo.
    assert_eq!(push(&rt, &mut rx, 4, true).await, Some(variant!(4)));
}

#[tokio::test(start_paused = true)]
async fn when_full_the_oldest_falls_or_the_new_one_is_rejected() {
    // Con `discard`, como cadena. Cae el 1, que ya había salido: su `ack` quita
    // el 2, igual que en el original.
    let (rt, mut rx) = deploy(flow(json!({"size": "2", "discard": "true"}), json!([])));
    push(&rt, &mut rx, 1, true).await;
    push(&rt, &mut rx, 2, false).await;
    push(&rt, &mut rx, 3, false).await;
    send(&rt, "ack", 0).await;
    assert_eq!(out(&mut rx).await, variant!(3));
    send(&rt, "ack", 0).await;
    assert_quiet(&mut rx).await;

    // Sin él, el 3 no entra.
    let status = json!([
        {"id": "st", "type": "status", "z": "t", "scope": ["in"], "wires": [["state"]]},
        {"id": "state", "type": "sink", "z": "t", "wires": []},
    ]);
    let (rt, mut rx) = deploy(flow(json!({"size": 2, "discard": false}), status));
    let mut texts = Vec::new();
    for n in 1..=3 {
        send(&rt, "in", n).await;
        for _ in 0..if n == 1 { 3 } else { 2 } {
            let (id, msg) = next(&mut rx).await;
            if id == "state" {
                texts.push(msg.get("status.text").unwrap().to_string());
            }
        }
    }
    assert_eq!(
        texts,
        ["\"msg enqueued\"", "\"msg enqueued\"", "\"queue full\""]
    );
    send(&rt, "ack", 0).await;
    assert_eq!(out(&mut rx).await, variant!(2));
    send(&rt, "ack", 0).await;
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn without_size_there_is_no_limit() {
    for queue in [
        json!({}),
        json!({"size": null, "discard": true}),
        json!({"size": "", "discard": ""}),
        json!({"size": "0"}),
    ] {
        let (rt, mut rx) = deploy(flow(queue, json!([])));
        push(&rt, &mut rx, 0, true).await;
        for n in 1..300 {
            push(&rt, &mut rx, n, false).await;
        }
        for n in 1..300 {
            send(&rt, "ack", 0).await;
            assert_eq!(out(&mut rx).await, variant!(n));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn the_whole_message_is_copied_and_bytes_survive() {
    let (rt, mut rx) = deploy(flow(json!({"size": "5"}), json!([])));
    let mut msg = Msg::with_payload(Variant::bytes(vec![0, 200, 255]));
    msg.set("topic", "a").unwrap();
    rt.send("in", msg).await.unwrap();
    for _ in 0..2 {
        let (_, msg) = next(&mut rx).await;
        assert_eq!(msg.get("payload"), Some(&Variant::bytes(vec![0, 200, 255])));
        assert_eq!(msg.get("topic"), Some(&variant!("a")));
    }
}

#[tokio::test(start_paused = true)]
async fn every_out_gets_the_message_and_shows_the_length() {
    let extra = json!([
        {"id": "out2", "type": "memqueue out", "z": "t", "queue": "q", "wires": [["got2"]]},
        {"id": "got2", "type": "sink", "z": "t", "wires": []},
        {"id": "st", "type": "status", "z": "t", "scope": ["out2"], "wires": [["state"]]},
        {"id": "state", "type": "sink", "z": "t", "wires": []},
    ]);
    let (rt, mut rx) = deploy(flow(json!({"size": "5"}), extra));
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("status.text"), Some(&variant!("0 in queue")));
    assert_eq!(msg.get("status.fill"), Some(&variant!("green")));
    send(&rt, "in", 7).await;
    let mut ids = Vec::new();
    for _ in 0..4 {
        let (id, msg) = next(&mut rx).await;
        if id == "state" {
            assert_eq!(msg.get("status.text"), Some(&variant!("1 in queue")));
            assert_eq!(msg.get("status.fill"), Some(&variant!("yellow")));
        }
        ids.push(id);
    }
    ids.sort();
    assert_eq!(ids, ["copy", "got", "got2", "state"]);
}

#[tokio::test(start_paused = true)]
async fn a_message_sent_at_startup_is_not_lost_and_a_loop_drains_the_queue() {
    // El trabajo devuelve el mensaje al `ack`, y hay más mensajes de los que
    // caben en la entrada de un nodo.
    let nodes = json!([
        {"id": "q", "type": "memory-queue", "name": "cola", "size": "", "discard": false},
        {"id": "i", "type": "inject", "z": "t", "once": true, "onceDelay": 0, "repeat": "", "crontab": "",
         "props": [{"p": "payload"}], "payload": "600", "payloadType": "num", "wires": [["many"]]},
        {"id": "many", "type": "function", "z": "t", "outputs": 1, "libs": [], "initialize": "", "finalize": "",
         "func": "return [Array.from({length: msg.payload}, (_, i) => ({payload: i}))];", "wires": [["in"]]},
        {"id": "in", "type": "memqueue in", "z": "t", "queue": "q", "wires": [[]]},
        {"id": "out", "type": "memqueue out", "z": "t", "queue": "q", "wires": [["ack", "got"]]},
        {"id": "ack", "type": "memqueue ack", "z": "t", "queue": "q", "wires": []},
        {"id": "got", "type": "sink", "z": "t", "wires": []},
    ]);
    let (_rt, mut rx) = deploy(nodes);
    for n in 0..600 {
        assert_eq!(out(&mut rx).await, variant!(n));
    }
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn each_subflow_instance_has_its_queue() {
    let (rt, mut rx) = deploy(json!([
        {"id": "sub", "type": "subflow", "name": "S", "in": [{"wires": [{"id": "in"}]}],
         "out": [{"wires": [{"id": "out", "port": 0}]}]},
        {"id": "q", "type": "memory-queue", "z": "sub", "name": "cola", "size": "10", "discard": true},
        {"id": "in", "type": "memqueue in", "z": "sub", "queue": "q", "x": 1, "y": 1, "wires": [[]]},
        {"id": "out", "type": "memqueue out", "z": "sub", "queue": "q", "x": 1, "y": 1, "wires": [[]]},
        {"id": "a", "type": "subflow:sub", "z": "t", "wires": [["got"]]},
        {"id": "b", "type": "subflow:sub", "z": "t", "wires": [["got"]]},
        {"id": "got", "type": "sink", "z": "t", "wires": []},
    ]));
    send(&rt, "a", 1).await;
    assert_eq!(out(&mut rx).await, variant!(1));
    send(&rt, "b", 2).await;
    assert_eq!(out(&mut rx).await, variant!(2));
}

#[tokio::test]
async fn bad_settings_do_not_deploy() {
    for (node, expected) in [
        (json!({"queue": ""}), "falta elegir la cola"),
        (json!({}), "falta elegir la cola"),
        (json!({"queue": "nada"}), "no existe la cola"),
        (json!({"queue": "other"}), "no existe la cola"),
        (json!({"queue": "bad"}), "se esperaba un número"),
    ] {
        for kind in [
            "memqueue in",
            "memqueue out",
            "memqueue ack",
            "memqueue resend",
        ] {
            let mut node = node.clone();
            node["id"] = json!("n");
            node["type"] = json!(kind);
            let error = try_deploy(json!([
                node,
                {"id": "other", "type": "sink", "wires": []},
                {"id": "bad", "type": "memory-queue", "size": "muchos"},
            ]))
            .err()
            .expect("debería fallar");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }
}
