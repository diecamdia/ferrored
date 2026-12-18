//! Tests del nodo `split`: cadenas, bytes, arrays y objetos, modo stream,
//! configuración no válida y errores que llegan a un `catch`.
//!
//! El comportamiento esperado sale de la documentación y del código del nodo
//! en Node-RED 4.x
//! (`packages/node_modules/@node-red/nodes/core/sequence/17-split.js`).

mod common;

use common::{Arrivals, assert_quiet, deploy, next, try_deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use serde_json::{Value, json};

/// Un `split` con la configuración dada, conectado a un sink.
fn split_flow(config: Value) -> Value {
    let mut node = json!({"id": "sp", "type": "split", "z": "tab", "name": "", "wires": [["out"]]});
    for (k, v) in config.as_object().unwrap() {
        node[k] = v.clone();
    }
    json!([
        {"id": "tab", "type": "tab", "label": "Flujo 1"},
        node,
        {"id": "out", "type": "sink", "z": "tab", "wires": []}
    ])
}

/// La configuración por defecto, tal como la exporta el editor.
fn editor_defaults() -> Value {
    json!({"splt": "\\n", "spltType": "str", "arraySplt": 1, "arraySpltType": "len",
           "stream": false, "addname": "", "property": "payload"})
}

async fn collect(rx: &mut Arrivals, n: usize) -> Vec<Msg> {
    let mut out = Vec::new();
    for _ in 0..n {
        out.push(next(rx).await.1);
    }
    out
}

fn payloads(msgs: &[Msg]) -> Vec<Variant> {
    msgs.iter()
        .map(|m| m.get("payload").cloned().unwrap_or_default())
        .collect()
}

async fn send(rt: &Runtime, msg: Msg) {
    rt.send("sp", msg).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn splits_string_with_editor_config() {
    let (rt, mut rx) = deploy(split_flow(editor_defaults()));
    let mut msg = Msg::with_payload("uno\ndos\ntres");
    msg.set("topic", "t").unwrap();
    let original_id = msg.get("_msgid").cloned();
    send(&rt, msg).await;

    let msgs = collect(&mut rx, 3).await;
    assert_eq!(
        payloads(&msgs),
        vec![variant!("uno"), variant!("dos"), variant!("tres")]
    );
    let id = msgs[0]
        .get("parts.id")
        .and_then(Variant::as_str)
        .unwrap()
        .to_string();
    for (i, m) in msgs.iter().enumerate() {
        assert_eq!(
            m.get("parts"),
            Some(
                &variant!({"id": id.clone(), "type": "string", "ch": "\n", "index": i, "count": 3})
            )
        );
        assert_eq!(m.get("topic"), Some(&variant!("t")));
        assert_ne!(
            m.get("_msgid").cloned(),
            original_id,
            "cada trozo lleva un _msgid nuevo"
        );
    }
    assert_ne!(msgs[0].get("_msgid"), msgs[1].get("_msgid"));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn reads_numbers_and_booleans_as_strings() {
    // Así quedan los campos si se editan a mano o vienen de flujos antiguos.
    let (rt, mut rx) = deploy(split_flow(json!({
        "splt": "3", "spltType": "len", "arraySplt": "2", "arraySpltType": "len",
        "stream": "false", "addname": "", "property": "payload"
    })));
    send(&rt, Msg::with_payload("abcdefg")).await;
    let msgs = collect(&mut rx, 3).await;
    assert_eq!(
        payloads(&msgs),
        vec![variant!("abc"), variant!("def"), variant!("g")]
    );
    assert_eq!(msgs[2].get("parts.ch"), Some(&variant!("")));
    assert_eq!(msgs[2].get("parts.len"), Some(&variant!(3)));
    assert_eq!(msgs[2].get("parts.index"), Some(&variant!(2)));
    assert_eq!(msgs[2].get("parts.count"), Some(&variant!(3)));

    send(&rt, Msg::with_payload(variant!([1, 2, 3, 4, 5]))).await;
    let msgs = collect(&mut rx, 3).await;
    assert_eq!(
        payloads(&msgs),
        vec![variant!([1, 2]), variant!([3, 4]), variant!([5])]
    );
    assert_eq!(msgs[0].get("parts.type"), Some(&variant!("array")));
    assert_eq!(msgs[0].get("parts.len"), Some(&variant!(2)));
    assert_eq!(msgs[0].get("parts.count"), Some(&variant!(3)));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn length_counts_characters_not_bytes() {
    let (rt, mut rx) = deploy(split_flow(json!({"splt": "2", "spltType": "len"})));
    send(&rt, Msg::with_payload("ñaño")).await;
    let msgs = collect(&mut rx, 2).await;
    assert_eq!(payloads(&msgs), vec![variant!("ña"), variant!("ño")]);
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn splits_arrays_one_by_one_by_default() {
    let (rt, mut rx) = deploy(split_flow(editor_defaults()));
    send(&rt, Msg::with_payload(variant!(["a", {"b": 1}, null]))).await;
    let msgs = collect(&mut rx, 3).await;
    assert_eq!(
        payloads(&msgs),
        vec![variant!("a"), variant!({"b": 1}), variant!(null)]
    );
    assert_eq!(msgs[1].get("parts.len"), Some(&variant!(1)));
    assert_eq!(msgs[1].get("parts.index"), Some(&variant!(1)));
    assert_eq!(msgs[1].get("parts.ch"), None);
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn splits_objects_and_copies_the_key() {
    let mut config = editor_defaults();
    config["addname"] = json!("topic");
    let (rt, mut rx) = deploy(split_flow(config));
    send(&rt, Msg::with_payload(variant!({"temp": 21.5, "hum": 40}))).await;
    let msgs = collect(&mut rx, 2).await;
    assert_eq!(payloads(&msgs), vec![variant!(21.5), variant!(40)]);
    assert_eq!(msgs[0].get("topic"), Some(&variant!("temp")));
    assert_eq!(msgs[1].get("topic"), Some(&variant!("hum")));
    assert_eq!(msgs[1].get("parts.key"), Some(&variant!("hum")));
    assert_eq!(msgs[1].get("parts.type"), Some(&variant!("object")));
    assert_eq!(msgs[1].get("parts.count"), Some(&variant!(2)));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn other_property_and_nested_parts() {
    let mut config = editor_defaults();
    config["property"] = json!("datos.lista");
    config["splt"] = json!(",");
    let (rt, mut rx) = deploy(split_flow(config));
    let mut msg = Msg::new();
    msg.set("datos", variant!({"lista": "x,y", "otro": 1}))
        .unwrap();
    msg.set("parts", variant!({"id": "fuera", "index": 4, "count": 9}))
        .unwrap();
    send(&rt, msg).await;
    let msgs = collect(&mut rx, 2).await;
    assert_eq!(
        msgs[1].get("datos"),
        Some(&variant!({"lista": "y", "otro": 1}))
    );
    assert_eq!(
        msgs[1].get("parts.property"),
        Some(&variant!("datos.lista"))
    );
    assert_eq!(msgs[1].get("parts.ch"), Some(&variant!(",")));
    assert_eq!(
        msgs[1].get("parts.parts"),
        Some(&variant!({"id": "fuera", "index": 4, "count": 9}))
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn stream_mode_keeps_the_remainder() {
    let mut config = editor_defaults();
    config["stream"] = json!(true);
    let (rt, mut rx) = deploy(split_flow(config));
    send(&rt, Msg::with_payload("a\nb")).await;
    let first = next(&mut rx).await.1;
    assert_eq!(first.get("payload"), Some(&variant!("a")));
    assert_eq!(first.get("parts.index"), Some(&variant!(0)));
    assert_eq!(
        first.get("parts.count"),
        None,
        "en modo stream no se sabe cuántos habrá"
    );
    assert_quiet(&mut rx).await;

    send(&rt, Msg::with_payload("c\nd\ne")).await;
    let msgs = collect(&mut rx, 2).await;
    assert_eq!(payloads(&msgs), vec![variant!("bc"), variant!("d")]);
    assert_eq!(
        msgs[1].get("parts.index"),
        Some(&variant!(2)),
        "el índice sigue entre mensajes"
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn stream_mode_with_fixed_length_bytes() {
    let (rt, mut rx) = deploy(split_flow(
        json!({"splt": "2", "spltType": "len", "stream": "true"}),
    ));
    send(&rt, Msg::with_payload(Variant::bytes(vec![1, 2, 3]))).await;
    let first = next(&mut rx).await.1;
    assert_eq!(first.get("payload"), Some(&Variant::bytes(vec![1, 2])));
    assert_eq!(first.get("parts.type"), Some(&variant!("buffer")));
    assert_quiet(&mut rx).await;
    send(&rt, Msg::with_payload(Variant::bytes(vec![4]))).await;
    let second = next(&mut rx).await.1;
    assert_eq!(second.get("payload"), Some(&Variant::bytes(vec![3, 4])));
    assert_eq!(second.get("parts.index"), Some(&variant!(1)));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn splits_bytes_by_binary_separator_intact() {
    let (rt, mut rx) = deploy(split_flow(json!({"splt": "[0, 255]", "spltType": "bin"})));
    send(
        &rt,
        Msg::with_payload(Variant::bytes(vec![1, 0xfe, 0, 255, 0x80, 0, 0, 255])),
    )
    .await;
    let msgs = collect(&mut rx, 3).await;
    assert_eq!(
        payloads(&msgs),
        vec![
            Variant::bytes(vec![1, 0xfe]),
            Variant::bytes(vec![0x80, 0]),
            Variant::bytes(vec![])
        ]
    );
    assert_eq!(msgs[0].get("parts.ch"), Some(&variant!([0, 255])));
    assert_eq!(msgs[0].get("parts.count"), Some(&variant!(3)));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn splits_bytes_by_text_separator() {
    let (rt, mut rx) = deploy(split_flow(json!({"splt": "\\r\\n", "spltType": "str"})));
    send(&rt, Msg::with_payload(Variant::bytes(&b"uno\r\ndos"[..]))).await;
    let msgs = collect(&mut rx, 2).await;
    assert_eq!(
        payloads(&msgs),
        vec![Variant::bytes(&b"uno"[..]), Variant::bytes(&b"dos"[..])]
    );
    assert_eq!(msgs[1].get("parts.ch"), Some(&variant!("\r\n")));
    assert_eq!(msgs[1].get("parts.type"), Some(&variant!("buffer")));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn splits_text_by_binary_separator() {
    let (rt, mut rx) = deploy(split_flow(json!({"splt": "[59]", "spltType": "bin"})));
    send(&rt, Msg::with_payload("a;b")).await;
    let msgs = collect(&mut rx, 2).await;
    assert_eq!(payloads(&msgs), vec![variant!("a"), variant!("b")]);
    assert_eq!(msgs[0].get("parts.ch"), Some(&variant!([59])));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn drops_numbers_and_missing_property() {
    let (rt, mut rx) = deploy(split_flow(editor_defaults()));
    send(&rt, Msg::with_payload(42)).await;
    send(&rt, Msg::with_payload(true)).await;
    send(&rt, Msg::new()).await;
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn null_goes_to_catch() {
    let mut flow = split_flow(editor_defaults());
    flow.as_array_mut().unwrap().extend([
        json!({"id": "c", "type": "catch", "z": "tab", "scope": null, "uncaught": false, "wires": [["errores"]]}),
        json!({"id": "errores", "type": "sink", "z": "tab", "wires": []}),
    ]);
    let (rt, mut rx) = deploy(flow);
    send(&rt, Msg::with_payload(Variant::Null)).await;
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "errores");
    assert_eq!(msg.get("error.source.id"), Some(&variant!("sp")));
    assert!(
        msg.get("error.message")
            .and_then(Variant::as_str)
            .unwrap()
            .contains("null")
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test]
async fn invalid_config_fails_to_deploy() {
    for bad in [
        json!({"splt": "0", "spltType": "len"}),
        json!({"splt": "abc", "spltType": "len"}),
        json!({"splt": "nope", "spltType": "bin"}),
        json!({"splt": "[]", "spltType": "bin"}),
        json!({"splt": "[256]", "spltType": "bin"}),
        json!({"splt": "x", "spltType": "re"}),
        json!({"arraySplt": "0"}),
        json!({"arraySplt": "dos"}),
        json!({"arraySpltType": "jsonata"}),
        json!({"property": "a..b"}),
        json!({"addname": "[x"}),
        json!({"stream": "quizá"}),
    ] {
        assert!(
            try_deploy(split_flow(bad.clone())).is_err(),
            "debería fallar: {bad}"
        );
    }
}
