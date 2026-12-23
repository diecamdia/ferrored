//! El nodo `sort`: arrays y secuencias, por valor, propiedad y JSONata.
//!
//! El comportamiento de referencia es el de `18-sort.js` de Node-RED 5.0.

mod common;

use common::{Arrivals, assert_quiet, deploy, next, try_deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use serde_json::{Value, json};

/// Un `sort` con la configuración dada, con un sink y un catch.
fn sort(config: Value) -> Value {
    let mut node = json!({
        "id": "s", "type": "sort", "z": "tab", "name": "", "order": "ascending",
        "as_num": false, "target": "payload", "targetType": "msg", "msgKey": "payload",
        "msgKeyType": "elem", "seqKey": "payload", "seqKeyType": "msg", "wires": [["out"]]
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

async fn sorted(config: Value, payload: Value) -> Value {
    let (rt, mut rx) = deploy(sort(config));
    rt.send("s", Msg::with_payload(payload)).await.unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "out");
    rt.shutdown().await;
    msg.get("payload").unwrap().to_json()
}

/// Un mensaje de una secuencia de `count` partes.
fn part(id: &str, index: usize, count: usize, payload: Value) -> Msg {
    let mut msg = Msg::with_payload(payload);
    msg.set(
        "parts",
        variant!({"id": id, "index": index, "count": count, "type": "array"}),
    )
    .unwrap();
    msg
}

async fn send_all(rt: &Runtime, msgs: Vec<Msg>) {
    for msg in msgs {
        rt.send("s", msg).await.unwrap();
    }
}

/// Los `n` mensajes siguientes: su payload y su `msg.parts`.
async fn received(rx: &mut Arrivals, n: usize) -> Vec<(Value, Value)> {
    let mut out = Vec::new();
    for _ in 0..n {
        let (sink, msg) = next(rx).await;
        assert_eq!(sink, "out", "{msg}");
        out.push((
            msg.get("payload").map_or(Value::Null, Variant::to_json),
            msg.get("parts").unwrap().to_json(),
        ));
    }
    out
}

#[tokio::test(start_paused = true)]
async fn sorts_an_array_by_its_elements() {
    let items = json!(["10", "9", "2", "1"]);
    // Como texto.
    assert_eq!(
        sorted(json!({}), items.clone()).await,
        json!(["1", "10", "2", "9"])
    );
    assert_eq!(
        sorted(json!({"order": "descending"}), items.clone()).await,
        json!(["9", "2", "10", "1"])
    );
    // Como número; los elementos no se convierten. `as_num` también vale como texto.
    assert_eq!(
        sorted(json!({"as_num": "true"}), items.clone()).await,
        json!(["1", "2", "9", "10"])
    );
    assert_eq!(
        sorted(json!({"as_num": "false"}), items).await,
        json!(["1", "10", "2", "9"])
    );
    assert_eq!(
        sorted(
            json!({"as_num": true, "order": "descending"}),
            json!([3, 20, 1.5])
        )
        .await,
        json!([20, 3, 1.5])
    );
}

#[tokio::test(start_paused = true)]
async fn sorts_an_array_by_expression_keeping_ties_in_order() {
    let config = json!({"msgKeyType": "jsonata", "msgKey": "$.n"});
    let items = json!([{"n": 2, "x": 1}, {"n": 1}, {"n": 2, "x": 2}, {"n": 1, "x": 3}]);
    assert_eq!(
        sorted(config, items.clone()).await,
        json!([{"n": 1}, {"n": 1, "x": 3}, {"n": 2, "x": 1}, {"n": 2, "x": 2}])
    );
    let config = json!({"msgKeyType": "jsonata", "msgKey": "$.n", "order": "descending"});
    assert_eq!(
        sorted(config, items).await,
        json!([{"n": 2, "x": 1}, {"n": 2, "x": 2}, {"n": 1}, {"n": 1, "x": 3}])
    );
}

#[tokio::test(start_paused = true)]
async fn sorts_another_property_and_drops_what_is_not_an_array() {
    let (rt, mut rx) = deploy(sort(json!({"target": "datos.lista"})));
    rt.send("s", Msg::with_payload(json!([2, 1])))
        .await
        .unwrap();
    let mut msg = Msg::with_payload(json!([2, 1]));
    msg.set("datos.lista", variant!(["b", "a"])).unwrap();
    let id = msg.get("_msgid").cloned();
    rt.send("s", msg).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("datos.lista"), Some(&variant!(["a", "b"])));
    assert_eq!(msg.get("payload"), Some(&variant!([2, 1])));
    assert_eq!(msg.get("_msgid").cloned(), id);
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn bytes_are_sorted_as_text_and_stay_intact() {
    let (rt, mut rx) = deploy(sort(json!({})));
    let b = |data: &'static [u8]| Variant::bytes(data);
    rt.send(
        "s",
        Msg::with_payload(vec![b(b"b\x00\xff"), b(b"a\xfe"), b(b"")]),
    )
    .await
    .unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(
        msg.get("payload"),
        Some(&Variant::Array(vec![b(b""), b(b"a\xfe"), b(b"b\x00\xff")]))
    );
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn sorts_a_sequence_by_property_and_renumbers_it() {
    let (rt, mut rx) = deploy(sort(json!({"targetType": "seq"})));
    // Dos secuencias a la vez; los mensajes sin parts, id o index se pierden.
    let mut without_index = Msg::with_payload("sin índice");
    without_index.set("parts", variant!({"id": "a"})).unwrap();
    send_all(
        &rt,
        vec![
            part("a", 0, 3, json!("c")),
            part("b", 0, 2, json!(9)),
            Msg::with_payload("suelto"),
            without_index,
            part("a", 1, 3, json!("a")),
            part("b", 1, 2, json!(8)),
            part("a", 2, 3, json!("b")),
        ],
    )
    .await;
    let parts =
        |id: &str, i: usize, n: usize| json!({"id": id, "index": i, "count": n, "type": "array"});
    assert_eq!(
        received(&mut rx, 5).await,
        vec![
            (json!(8), parts("b", 0, 2)),
            (json!(9), parts("b", 1, 2)),
            (json!("a"), parts("a", 0, 3)),
            (json!("b"), parts("a", 1, 3)),
            (json!("c"), parts("a", 2, 3)),
        ]
    );
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn sorts_a_sequence_by_another_property_descending() {
    let (rt, mut rx) = deploy(sort(
        json!({"targetType": "seq", "seqKey": "orden", "order": "descending", "as_num": true}),
    ));
    let msgs = ["9", "100", "20"].iter().enumerate().map(|(i, orden)| {
        let mut msg = part("a", i, 3, json!(i));
        msg.set("orden", *orden).unwrap();
        msg
    });
    send_all(&rt, msgs.collect()).await;
    let payloads: Vec<Value> = received(&mut rx, 3)
        .await
        .into_iter()
        .map(|r| r.0)
        .collect();
    assert_eq!(payloads, [json!(1), json!(2), json!(0)]);
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn the_count_may_arrive_with_any_message() {
    let (rt, mut rx) = deploy(sort(json!({"targetType": "seq"})));
    let mut first = part("a", 0, 0, json!(2));
    first.remove("parts.count");
    send_all(&rt, vec![first, part("a", 1, 2, json!(1))]).await;
    let payloads: Vec<Value> = received(&mut rx, 2)
        .await
        .into_iter()
        .map(|r| r.0)
        .collect();
    assert_eq!(payloads, [json!(1), json!(2)]);
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn sorts_a_sequence_by_expression() {
    let (rt, mut rx) = deploy(sort(json!({
        "targetType": "seq", "seqKeyType": "jsonata", "seqKey": "$length(payload)"
    })));
    send_all(
        &rt,
        vec![
            part("a", 0, 3, json!("largo")),
            part("a", 1, 3, json!("yo")),
            part("a", 2, 3, json!("tres")),
        ],
    )
    .await;
    let payloads: Vec<Value> = received(&mut rx, 3)
        .await
        .into_iter()
        .map(|r| r.0)
        .collect();
    assert_eq!(payloads, [json!("yo"), json!("tres"), json!("largo")]);
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn an_expression_error_reaches_catch_and_the_node_goes_on() {
    let (rt, mut rx) = deploy(sort(json!({"msgKeyType": "jsonata", "msgKey": "x + 1"})));
    rt.send("s", Msg::with_payload(json!([{"x": "a"}])))
        .await
        .unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "errores");
    assert_eq!(msg.get("payload"), Some(&variant!([{"x": "a"}])));
    assert_eq!(msg.get("error.source.id"), Some(&variant!("s")));
    rt.send("s", Msg::with_payload(json!([{"x": 2}, {"x": 1}])))
        .await
        .unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "out");
    assert_eq!(msg.get("payload"), Some(&variant!([{"x": 1}, {"x": 2}])));
    rt.shutdown().await;

    // En una secuencia, el error lleva el último mensaje y no sale ninguno.
    let (rt, mut rx) = deploy(sort(json!({
        "targetType": "seq", "seqKeyType": "jsonata", "seqKey": "payload + 1"
    })));
    send_all(
        &rt,
        vec![part("a", 0, 2, json!(1)), part("a", 1, 2, json!("x"))],
    )
    .await;
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "errores");
    assert_eq!(msg.get("payload"), Some(&variant!("x")));
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn invalid_config_fails_the_deploy() {
    assert!(try_deploy(sort(json!({}))).is_ok());
    for bad in [
        json!({"order": "random"}),
        json!({"targetType": "flow"}),
        json!({"target": "a..b"}),
        json!({"msgKeyType": "msg"}),
        json!({"msgKeyType": "jsonata", "msgKey": "$f("}),
        json!({"targetType": "seq", "seqKeyType": "elem"}),
        json!({"targetType": "seq", "seqKey": "a..b"}),
        json!({"targetType": "seq", "seqKeyType": "jsonata", "seqKey": ")"}),
        json!({"as_num": "quizá"}),
    ] {
        assert!(try_deploy(sort(bad.clone())).is_err(), "{bad}");
    }
}
