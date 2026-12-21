//! Tests del nodo `json`. El comportamiento de referencia es el de
//! `packages/node_modules/@node-red/nodes/core/parsers/70-JSON.js` (Node-RED 4.x).

mod common;

use common::{assert_quiet, deploy, next, try_deploy};
use ferrored::{Msg, Variant, variant};
use serde_json::{Value, json};

/// Un nodo json con id `j` conectado al sink `out`, y un catch que envía
/// los errores al sink `err`.
fn json_flow(extra: Value) -> Value {
    let mut node = json!({"id": "j", "type": "json", "z": "tab", "name": "",
        "property": "payload", "action": "", "pretty": false, "x": 300, "y": 120,
        "wires": [["out"]]});
    node.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    json!([
        {"id": "tab", "type": "tab", "label": "Flujo"},
        node,
        {"id": "c", "type": "catch", "z": "tab", "name": "", "scope": null, "uncaught": false,
            "wires": [["err"]]},
        {"id": "out", "type": "sink", "z": "tab", "wires": []},
        {"id": "err", "type": "sink", "z": "tab", "wires": []}
    ])
}

async fn convert(extra: Value, msg: Msg) -> Msg {
    let (rt, mut rx) = deploy(json_flow(extra));
    rt.send("j", msg).await.unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "out");
    assert_quiet(&mut rx).await;
    msg
}

fn payload(msg: &Msg) -> Variant {
    msg.get("payload").cloned().unwrap_or_default()
}

#[tokio::test(start_paused = true)]
async fn toggles_between_string_and_object() {
    let msg = convert(
        json!({}),
        Msg::with_payload(r#"{"a": 1, "b": [true, null, "x"]}"#),
    )
    .await;
    assert_eq!(payload(&msg), variant!({"a": 1, "b": [true, null, "x"]}));

    let msg = convert(
        json!({}),
        Msg::with_payload(variant!({"a": 1, "b": [2.5, "x"]})),
    )
    .await;
    assert_eq!(payload(&msg), variant!(r#"{"a":1,"b":[2.5,"x"]}"#));

    // Números, booleanos y null también se convierten a texto.
    assert_eq!(
        payload(&convert(json!({}), Msg::with_payload(42)).await),
        variant!("42")
    );
    assert_eq!(
        payload(&convert(json!({}), Msg::with_payload(true)).await),
        variant!("true")
    );
    assert_eq!(
        payload(&convert(json!({}), Msg::with_payload(Variant::Null)).await),
        variant!("null")
    );
}

#[tokio::test(start_paused = true)]
async fn reads_config_as_exported_with_strings() {
    // `pretty` como cadena y `property` vacía (vale `payload`).
    let msg = convert(
        json!({"property": "", "pretty": "true"}),
        Msg::with_payload(variant!({"a": [1, 2]})),
    )
    .await;
    assert_eq!(
        payload(&msg),
        variant!("{\n    \"a\": [\n        1,\n        2\n    ]\n}")
    );
    let msg = convert(
        json!({"pretty": "false"}),
        Msg::with_payload(variant!([1, 2])),
    )
    .await;
    assert_eq!(payload(&msg), variant!("[1,2]"));
}

#[tokio::test(start_paused = true)]
async fn always_string_mode() {
    let extra = json!({"action": "str"});
    let msg = convert(extra.clone(), Msg::with_payload(variant!({"a": "b"}))).await;
    assert_eq!(payload(&msg), variant!(r#"{"a":"b"}"#));
    // Una cadena se deja como está.
    let msg = convert(extra, Msg::with_payload("no es json")).await;
    assert_eq!(payload(&msg), variant!("no es json"));
}

#[tokio::test(start_paused = true)]
async fn always_object_mode() {
    let extra = json!({"action": "obj"});
    let msg = convert(extra.clone(), Msg::with_payload("[1, 2, 3]")).await;
    assert_eq!(payload(&msg), variant!([1, 2, 3]));
    // Un objeto se deja como está.
    let msg = convert(extra, Msg::with_payload(variant!({"a": 1}))).await;
    assert_eq!(payload(&msg), variant!({"a": 1}));
}

#[tokio::test(start_paused = true)]
async fn other_property_and_missing_property() {
    let mut sent = Msg::with_payload("intacto");
    sent.set("datos.texto", r#"{"t": 21.5}"#).unwrap();
    let msg = convert(json!({"property": "datos.texto"}), sent).await;
    assert_eq!(msg.get("datos.texto"), Some(&variant!({"t": 21.5})));
    assert_eq!(payload(&msg), variant!("intacto"));

    // Si la propiedad no existe, el mensaje sigue sin cambios.
    let msg = convert(json!({"property": "falta"}), Msg::with_payload("x")).await;
    assert_eq!(msg.get("falta"), None);
    assert_eq!(payload(&msg), variant!("x"));
}

#[tokio::test(start_paused = true)]
async fn bytes_are_parsed_as_utf8_text() {
    let bytes = Variant::bytes("{\"nombre\": \"España\"}".as_bytes().to_vec());
    let msg = convert(json!({}), Msg::with_payload(bytes.clone())).await;
    assert_eq!(payload(&msg), variant!({"nombre": "España"}));
    let msg = convert(json!({"action": "obj"}), Msg::with_payload(bytes.clone())).await;
    assert_eq!(payload(&msg), variant!({"nombre": "España"}));

    // En modo «siempre texto», los bytes pasan intactos.
    let raw = Variant::bytes(vec![0, 159, 255, 10]);
    let msg = convert(json!({"action": "str"}), Msg::with_payload(raw.clone())).await;
    assert_eq!(payload(&msg), raw);

    // Dentro de un objeto, los bytes salen como los escribe Node.js.
    let mut object = ferrored::Object::new();
    object.insert("b".into(), Variant::bytes(&b"hi"[..]));
    let msg = convert(json!({}), Msg::with_payload(Variant::Object(object))).await;
    assert_eq!(
        payload(&msg),
        variant!(r#"{"b":{"type":"Buffer","data":[104,105]}}"#)
    );
}

#[tokio::test(start_paused = true)]
async fn invalid_json_reaches_catch() {
    let (rt, mut rx) = deploy(json_flow(json!({})));
    rt.send("j", Msg::with_payload("{no es json"))
        .await
        .unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "err");
    // El mensaje llega a catch tal como entró.
    assert_eq!(payload(&msg), variant!("{no es json"));
    let error = msg.get("error.message").and_then(Variant::as_str).unwrap();
    assert!(error.contains("JSON no válido"), "{error}");
    assert_eq!(msg.get("error.source.type"), Some(&variant!("json")));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn schema_validation_is_reported_as_unsupported() {
    let (rt, mut rx) = deploy(json_flow(json!({})));
    let mut sent = Msg::with_payload("{}");
    sent.set("schema", variant!({"type": "object"})).unwrap();
    rt.send("j", sent).await.unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "err");
    let error = msg.get("error.message").and_then(Variant::as_str).unwrap();
    assert!(error.contains("msg.schema"), "{error}");
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn invalid_config_fails_to_deploy() {
    for extra in [
        json!({"action": "yaml"}),
        json!({"property": "a..b"}),
        json!({"pretty": "quizá"}),
    ] {
        let flow = json_flow(extra.clone());
        assert!(try_deploy(flow).is_err(), "debería fallar: {extra}");
    }
}
