//! Tests del nodo `join`: modo automático (también tras un `split`, ida y
//! vuelta), modo manual con cada tipo de resultado, tiempo límite,
//! `msg.complete`, `msg.reset`, acumular, modo «reduce» con JSONata,
//! configuración no válida y errores que llegan a un `catch`.
//!
//! El reloj de tokio va en pausa (`start_paused`), así que los tiempos límite
//! son instantáneos y deterministas. El comportamiento esperado sale de la
//! documentación y del código del nodo en Node-RED 4.x
//! (`packages/node_modules/@node-red/nodes/core/sequence/17-split.js`).

mod common;

use std::time::Duration;

use common::{Arrivals, assert_quiet, deploy, next, try_deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use serde_json::{Value, json};
use tokio::time::Instant;

/// Un `join` con la configuración dada, conectado a un sink, y un `catch`.
fn join_flow(config: Value) -> Value {
    let mut node = json!({"id": "jn", "type": "join", "z": "tab", "name": "", "wires": [["out"]]});
    for (k, v) in config.as_object().unwrap() {
        node[k] = v.clone();
    }
    json!([
        {"id": "tab", "type": "tab", "label": "Flujo 1"},
        node,
        {"id": "out", "type": "sink", "z": "tab", "wires": []},
        {"id": "c", "type": "catch", "z": "tab", "scope": null, "uncaught": false, "wires": [["errores"]]},
        {"id": "errores", "type": "sink", "z": "tab", "wires": []}
    ])
}

/// El modo manual tal como lo exporta el editor (todo en cadenas).
fn manual(build: &str, count: &str) -> Value {
    json!({"mode": "custom", "build": build, "property": "payload", "propertyType": "msg",
           "key": "topic", "joiner": "\\n", "joinerType": "str", "useparts": false,
           "accumulate": "false", "timeout": "", "count": count,
           "reduceRight": false, "reduceExp": "", "reduceInit": "", "reduceInitType": "",
           "reduceFixup": ""})
}

/// Un `split` seguido de un `join` automático, como en el editor.
fn round_trip_flow(split: Value) -> Value {
    let mut node = json!({"id": "sp", "type": "split", "z": "tab", "name": "",
        "splt": "\\n", "spltType": "str", "arraySplt": 1, "arraySpltType": "len",
        "stream": false, "addname": "", "property": "payload", "wires": [["jn"]]});
    for (k, v) in split.as_object().unwrap() {
        node[k] = v.clone();
    }
    let mut flow = join_flow(
        json!({"mode": "auto", "build": "object", "property": "payload",
        "propertyType": "msg", "key": "topic", "joiner": "\\n", "joinerType": "str",
        "useparts": false, "accumulate": "false", "timeout": "", "count": ""}),
    );
    flow.as_array_mut().unwrap().push(node);
    flow
}

async fn send(rt: &Runtime, node: &str, msg: Msg) {
    rt.send(node, msg).await.unwrap();
}

fn with(payload: impl Into<Variant>, extra: Value) -> Msg {
    let mut msg = Msg::with_payload(payload);
    for (k, v) in extra.as_object().unwrap() {
        msg.set(k, Variant::from(v.clone())).unwrap();
    }
    msg
}

async fn out(rx: &mut Arrivals) -> Msg {
    let (sink, msg) = next(rx).await;
    assert_eq!(sink, "out");
    msg
}

#[tokio::test(start_paused = true)]
async fn round_trip_string() {
    let (rt, mut rx) = deploy(round_trip_flow(json!({})));
    let mut msg = Msg::with_payload("uno\ndos\n\ntres");
    msg.set("topic", "t").unwrap();
    send(&rt, "sp", msg).await;
    let msg = out(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!("uno\ndos\n\ntres")));
    assert_eq!(msg.get("topic"), Some(&variant!("t")));
    assert_eq!(msg.get("parts"), None);
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn round_trip_bytes_intact() {
    let (rt, mut rx) = deploy(round_trip_flow(
        json!({"splt": "[13, 10]", "spltType": "bin"}),
    ));
    let data = vec![0xff, 0x00, 13, 10, 0x80, 13, 10, 13, 10, 0xfe];
    send(&rt, "sp", Msg::with_payload(Variant::bytes(data.clone()))).await;
    assert_eq!(
        out(&mut rx).await.get("payload"),
        Some(&Variant::bytes(data))
    );

    // Los bytes que acaban en el separador también vuelven enteros.
    let data = vec![1, 13, 10];
    send(&rt, "sp", Msg::with_payload(Variant::bytes(data.clone()))).await;
    assert_eq!(
        out(&mut rx).await.get("payload"),
        Some(&Variant::bytes(data))
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn round_trip_fixed_length_bytes_and_strings() {
    let (rt, mut rx) = deploy(round_trip_flow(json!({"splt": "3", "spltType": "len"})));
    let data: Vec<u8> = (0..=255).collect();
    send(&rt, "sp", Msg::with_payload(Variant::bytes(data.clone()))).await;
    assert_eq!(
        out(&mut rx).await.get("payload"),
        Some(&Variant::bytes(data))
    );
    send(&rt, "sp", Msg::with_payload("abcdefgh")).await;
    assert_eq!(
        out(&mut rx).await.get("payload"),
        Some(&variant!("abcdefgh"))
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn round_trip_text_split_by_binary_separator() {
    let (rt, mut rx) = deploy(round_trip_flow(json!({"splt": "[59]", "spltType": "bin"})));
    send(&rt, "sp", Msg::with_payload("a;b;c")).await;
    assert_eq!(out(&mut rx).await.get("payload"), Some(&variant!("a;b;c")));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn round_trip_arrays_and_objects() {
    let (rt, mut rx) = deploy(round_trip_flow(json!({"arraySplt": "2"})));
    send(
        &rt,
        "sp",
        Msg::with_payload(variant!([1, "dos", [3], {"c": 4}, null])),
    )
    .await;
    assert_eq!(
        out(&mut rx).await.get("payload"),
        Some(&variant!([1, "dos", [3], {"c": 4}, null]))
    );
    send(
        &rt,
        "sp",
        Msg::with_payload(variant!({"a": 1, "b": {"x": [1, 2]}})),
    )
    .await;
    assert_eq!(
        out(&mut rx).await.get("payload"),
        Some(&variant!({"a": 1, "b": {"x": [1, 2]}}))
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn round_trip_other_property() {
    let (rt, mut rx) = deploy(round_trip_flow(json!({"property": "datos", "splt": ","})));
    let mut msg = Msg::with_payload("intacto");
    msg.set("datos", "a,b").unwrap();
    send(&rt, "sp", msg).await;
    let msg = out(&mut rx).await;
    assert_eq!(msg.get("datos"), Some(&variant!("a,b")));
    assert_eq!(msg.get("payload"), Some(&variant!("intacto")));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn nested_sequences_join_back() {
    // split (array) → split (texto) → join → join: el segundo join recupera
    // los `parts` de la secuencia de fuera.
    let (rt, mut rx) = deploy(json!([
        {"id": "tab", "type": "tab", "label": "Flujo 1"},
        {"id": "s1", "type": "split", "z": "tab", "splt": "\\n", "spltType": "str",
         "arraySplt": 1, "arraySpltType": "len", "stream": false, "addname": "", "wires": [["s2"]]},
        {"id": "s2", "type": "split", "z": "tab", "splt": " ", "spltType": "str",
         "arraySplt": 1, "arraySpltType": "len", "stream": false, "addname": "", "wires": [["j1"]]},
        {"id": "j1", "type": "join", "z": "tab", "mode": "auto", "wires": [["j2"]]},
        {"id": "j2", "type": "join", "z": "tab", "mode": "auto", "wires": [["out"]]},
        {"id": "out", "type": "sink", "z": "tab", "wires": []}
    ]));
    send(&rt, "s1", Msg::with_payload(variant!(["a b", "c d e"]))).await;
    let msg = out(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!(["a b", "c d e"])));
    assert_eq!(msg.get("parts"), None);
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn auto_mode_uses_index_and_ignores_messages_without_parts() {
    let (rt, mut rx) = deploy(join_flow(json!({"mode": "auto"})));
    send(&rt, "jn", Msg::with_payload("suelto")).await;
    assert_quiet(&mut rx).await;
    // Las partes pueden llegar desordenadas: manda `parts.index`.
    for (i, p) in [(2, "c"), (0, "a"), (1, "b")] {
        let parts =
            json!({"parts": {"id": "x", "type": "string", "ch": "-", "index": i, "count": 3}});
        send(&rt, "jn", with(p, parts)).await;
    }
    assert_eq!(out(&mut rx).await.get("payload"), Some(&variant!("a-b-c")));

    // `msg.reset` sin `parts` descarta lo pendiente.
    let parts = json!({"parts": {"id": "y", "type": "array", "index": 0, "count": 2}});
    send(&rt, "jn", with(1, parts)).await;
    send(&rt, "jn", with(Variant::Null, json!({"reset": true}))).await;
    let parts = json!({"parts": {"id": "y", "type": "array", "index": 1, "count": 2}});
    send(&rt, "jn", with(2, parts)).await;
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn manual_string_with_count() {
    let (rt, mut rx) = deploy(join_flow(manual("string", "3")));
    for p in ["a", "b", "c", "d"] {
        send(&rt, "jn", with(p, json!({"topic": p}))).await;
    }
    let msg = out(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!("a\nb\nc")));
    assert_eq!(
        msg.get("topic"),
        Some(&variant!("c")),
        "manda el último mensaje"
    );
    assert_quiet(&mut rx).await;
    // `msg.complete` envía lo que haya.
    send(&rt, "jn", with(Variant::Null, json!({"complete": true}))).await;
    let msg = out(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!("d\n")));
    assert_eq!(msg.get("complete"), None);
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn manual_array_of_whole_messages() {
    let mut config = manual("array", "2");
    config["propertyType"] = json!("full");
    let (rt, mut rx) = deploy(join_flow(config));
    send(&rt, "jn", with(1, json!({"topic": "a"}))).await;
    send(&rt, "jn", with(2, json!({"topic": "b"}))).await;
    let msg = out(&mut rx).await;
    let items = msg.get("payload").and_then(Variant::as_array).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].get("payload"), Some(&variant!(1)));
    assert_eq!(items[1].get("topic"), Some(&variant!("b")));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn manual_object_by_key() {
    let (rt, mut rx) = deploy(join_flow(manual("object", "2")));
    send(&rt, "jn", with(20, json!({"topic": "temp"}))).await;
    send(&rt, "jn", with(21, json!({"topic": "temp"}))).await;
    send(&rt, "jn", with(50, json!({"topic": "hum"}))).await;
    assert_eq!(
        out(&mut rx).await.get("payload"),
        Some(&variant!({"temp": 21, "hum": 50}))
    );

    // Sin clave no se añade nada, pero `msg.complete` cierra el objeto.
    send(&rt, "jn", with(1, json!({"topic": "a"}))).await;
    send(&rt, "jn", Msg::with_payload(2)).await;
    assert_quiet(&mut rx).await;
    send(&rt, "jn", with(Variant::Null, json!({"complete": true}))).await;
    assert_eq!(out(&mut rx).await.get("payload"), Some(&variant!({"a": 1})));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn manual_merged_until_complete() {
    let (rt, mut rx) = deploy(join_flow(manual("merged", "")));
    send(&rt, "jn", Msg::with_payload(variant!({"a": 1, "b": 1}))).await;
    send(&rt, "jn", Msg::with_payload(variant!({"b": 2}))).await;
    send(&rt, "jn", Msg::with_payload("no es un objeto")).await;
    assert_quiet(&mut rx).await;
    send(
        &rt,
        "jn",
        with(variant!({"c": 3}), json!({"complete": "sí"})),
    )
    .await;
    assert_eq!(
        out(&mut rx).await.get("payload"),
        Some(&variant!({"a": 1, "b": 2, "c": 3}))
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn manual_buffer_with_binary_joiner_intact() {
    let mut config = manual("buffer", "3");
    config["joiner"] = json!("[0, 255]");
    config["joinerType"] = json!("bin");
    let (rt, mut rx) = deploy(join_flow(config));
    send(
        &rt,
        "jn",
        Msg::with_payload(Variant::bytes(vec![0x80, 0xff])),
    )
    .await;
    send(&rt, "jn", Msg::with_payload("hé")).await;
    send(&rt, "jn", Msg::with_payload(variant!([1, 2]))).await;
    let expected = [&[0x80, 0xff, 0, 255][..], "hé".as_bytes(), &[0, 255, 1, 2]].concat();
    assert_eq!(
        out(&mut rx).await.get("payload"),
        Some(&Variant::bytes(expected))
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn non_bytes_into_buffer_goes_to_catch() {
    let (rt, mut rx) = deploy(join_flow(manual("buffer", "2")));
    send(&rt, "jn", Msg::with_payload(42)).await;
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "errores");
    assert_eq!(msg.get("error.source.id"), Some(&variant!("jn")));
    assert_eq!(msg.get("payload"), Some(&variant!(42)));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn manual_timeout_sends_what_there_is() {
    let mut config = manual("array", "");
    config["timeout"] = json!("2");
    let (rt, mut rx) = deploy(join_flow(config));
    let started = Instant::now();
    send(&rt, "jn", Msg::with_payload("a")).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    send(&rt, "jn", Msg::with_payload("b")).await;
    let msg = out(&mut rx).await;
    assert_eq!(
        started.elapsed(),
        Duration::from_secs(2),
        "cuenta desde el primer mensaje"
    );
    assert_eq!(msg.get("payload"), Some(&variant!(["a", "b"])));

    // `msg.restartTimeout` vuelve a empezar la cuenta.
    let started = Instant::now();
    send(&rt, "jn", Msg::with_payload("c")).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    send(&rt, "jn", with("d", json!({"restartTimeout": true}))).await;
    let msg = out(&mut rx).await;
    assert_eq!(started.elapsed(), Duration::from_secs(3));
    assert_eq!(msg.get("payload"), Some(&variant!(["c", "d"])));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn manual_reset_discards_the_group() {
    let (rt, mut rx) = deploy(join_flow(manual("array", "2")));
    send(&rt, "jn", Msg::with_payload("a")).await;
    send(&rt, "jn", with(Variant::Null, json!({"reset": true}))).await;
    send(&rt, "jn", Msg::with_payload("b")).await;
    assert_quiet(&mut rx).await;
    send(&rt, "jn", Msg::with_payload("c")).await;
    assert_eq!(
        out(&mut rx).await.get("payload"),
        Some(&variant!(["b", "c"]))
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn manual_accumulate_resends_everything() {
    let mut config = manual("object", "2");
    config["accumulate"] = json!(true);
    let (rt, mut rx) = deploy(join_flow(config));
    send(&rt, "jn", with(1, json!({"topic": "a"}))).await;
    send(&rt, "jn", with(2, json!({"topic": "b"}))).await;
    assert_eq!(
        out(&mut rx).await.get("payload"),
        Some(&variant!({"a": 1, "b": 2}))
    );
    send(&rt, "jn", with(3, json!({"topic": "a"}))).await;
    assert_eq!(
        out(&mut rx).await.get("payload"),
        Some(&variant!({"a": 3, "b": 2}))
    );
    send(&rt, "jn", with(4, json!({"topic": "c"}))).await;
    assert_eq!(
        out(&mut rx).await.get("payload"),
        Some(&variant!({"a": 3, "b": 2, "c": 4}))
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn manual_count_from_parts_when_empty() {
    // Con «count» vacío, el modo manual usa `msg.parts.count` si lo hay.
    let mut flow = round_trip_flow(json!({"splt": ","}));
    let join = flow
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|n| n["id"] == "jn")
        .unwrap();
    for (k, v) in manual("string", "").as_object().unwrap() {
        join[k] = v.clone();
    }
    join["joiner"] = json!("+");
    join["useparts"] = json!(true);
    let (rt, mut rx) = deploy(flow);
    send(&rt, "sp", Msg::with_payload("a,b,c")).await;
    assert_eq!(out(&mut rx).await.get("payload"), Some(&variant!("a+b+c")));
    assert_quiet(&mut rx).await;
}

#[tokio::test]
async fn invalid_or_unsupported_config_fails_to_deploy() {
    let mut cases = vec![json!({"mode": "merge"})];
    for (field, value) in [
        ("build", "tabla"),
        ("propertyType", "jsonata"),
        ("property", "a..b"),
        ("joinerType", "num"),
        ("count", "tres"),
        ("timeout", "pronto"),
        ("accumulate", "quizá"),
    ] {
        let mut config = manual("string", "2");
        config[field] = json!(value);
        cases.push(config);
    }
    let mut config = manual("buffer", "2");
    config["joinerType"] = json!("bin");
    config["joiner"] = json!("[300]");
    cases.push(config);
    let mut config = manual("object", "2");
    config["key"] = json!("[x");
    cases.push(config);
    for bad in cases {
        assert!(
            try_deploy(join_flow(bad.clone())).is_err(),
            "debería fallar: {bad}"
        );
    }
    let err = try_deploy(join_flow(json!({"mode": "merge"})))
        .err()
        .unwrap();
    assert!(
        format!("{err:#}").contains("no soportado todavía"),
        "{err:#}"
    );
}

/// El modo «reduce» tal como lo exporta el editor.
fn reduce(exp: &str, init: &str, init_type: &str, fixup: &str, right: bool) -> Value {
    json!({"mode": "reduce", "build": "object", "property": "payload", "propertyType": "msg",
           "key": "topic", "joiner": "\\n", "joinerType": "str", "accumulate": false,
           "timeout": "", "count": "", "reduceRight": right, "reduceExp": exp,
           "reduceInit": init, "reduceInitType": init_type, "reduceFixup": fixup})
}

/// La parte `index` de una secuencia `id` de `count` partes.
fn part(payload: impl Into<Variant>, id: &str, index: u32, count: u32) -> Msg {
    with(
        payload,
        json!({"topic": format!("t{index}"),
               "parts": {"id": id, "index": index, "count": count, "type": "array", "len": 1}}),
    )
}

#[tokio::test(start_paused = true)]
async fn reduce_sum_of_a_split_array() {
    let mut flow = round_trip_flow(json!({}));
    let join = flow
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|n| n["id"] == "jn")
        .unwrap();
    for (k, v) in reduce("$A + payload", "0", "num", "", false)
        .as_object()
        .unwrap()
    {
        join[k] = v.clone();
    }
    let (rt, mut rx) = deploy(flow);
    send(&rt, "sp", Msg::with_payload(variant!([1, 2, 3, 4.5]))).await;
    let msg = out(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!(10.5)));
    // Sale el último mensaje de la secuencia, con su `msg.parts`.
    assert_eq!(msg.get("parts.index"), Some(&variant!(3)));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn reduce_concatenation_in_order_and_reversed() {
    for (right, expected) in [(false, "abc"), (true, "cba")] {
        let (rt, mut rx) = deploy(join_flow(reduce("$A & payload", "", "str", "", right)));
        // Las partes llegan desordenadas: se recorren por `msg.parts.index`.
        send(&rt, "jn", part("b", "g", 1, 3)).await;
        send(&rt, "jn", part("c", "g", 2, 3)).await;
        send(&rt, "jn", part("a", "g", 0, 3)).await;
        let msg = out(&mut rx).await;
        assert_eq!(msg.get("payload"), Some(&variant!(expected)));
        // El mensaje que sale es el último del recorrido.
        let last = if right { "t0" } else { "t2" };
        assert_eq!(msg.get("topic"), Some(&variant!(last)));
        assert_quiet(&mut rx).await;
    }
}

/// Reduce una secuencia con estos índices (`None`: sin `msg.parts.index`) y
/// devuelve en qué orden se recorrieron los mensajes, por orden de llegada.
async fn reduce_order(indices: &[Option<Value>], right: bool) -> Vec<usize> {
    let (rt, mut rx) = deploy(join_flow(reduce("$A & payload & ' '", "", "str", "", right)));
    for (i, index) in indices.iter().enumerate() {
        let mut parts = json!({"id": "g", "count": indices.len()});
        if let Some(index) = index {
            parts["index"] = index.clone();
        }
        send(&rt, "jn", with(i.to_string(), json!({"parts": parts}))).await;
    }
    let msg = out(&mut rx).await;
    let order = msg.get("payload").and_then(Variant::as_str).unwrap();
    order.split_whitespace().map(|i| i.parse().unwrap()).collect()
}

/// Con índices que faltan o no son números la comparación no es un orden
/// total: antes, `sort_by` provocaba un `panic` y el nodo dejaba de responder.
#[tokio::test(start_paused = true)]
async fn reduce_with_invalid_indices_does_not_panic() {
    for count in [21, 50, 100, 500, 2000] {
        let indices: Vec<Option<Value>> = (0..count)
            .map(|i| match (i * 7919) % 5 {
                0 => None,
                1 => Some(json!("no es un número")),
                2 => Some(json!(null)),
                _ => Some(json!((i * 7919) % 2003)),
            })
            .collect();
        for right in [false, true] {
            let order = reduce_order(&indices, right).await;
            // No se pierde ni se repite ningún mensaje.
            let mut seen = order.clone();
            seen.sort_unstable();
            assert_eq!(seen, (0..count).collect::<Vec<_>>());
            // Y el orden solo depende de los índices y de cómo llegaron.
            assert_eq!(order, reduce_order(&indices, right).await, "{count} {right}");
        }
    }
}

/// Sin ningún índice válido, los mensajes se quedan como llegaron.
#[tokio::test(start_paused = true)]
async fn reduce_without_indices_keeps_arrival_order() {
    for right in [false, true] {
        let order = reduce_order(&vec![None; 100], right).await;
        assert_eq!(order, (0..100).collect::<Vec<_>>());
    }
}

/// Los índices repetidos conservan el orden de llegada, también al revés.
#[tokio::test(start_paused = true)]
async fn reduce_with_repeated_indices_is_stable() {
    // Con decimales, negativos y números en forma de texto.
    let index = |i: usize| ((i * 7919) % 37) as f64 / 2.0 - 5.0;
    let indices: Vec<Option<Value>> = (0..300)
        .map(|i| match i % 2 {
            0 => Some(json!(index(i))),
            _ => Some(json!(index(i).to_string())),
        })
        .collect();
    let mut expected: Vec<usize> = (0..300).collect();
    expected.sort_by(|&a, &b| index(a).total_cmp(&index(b)));
    assert_eq!(reduce_order(&indices, false).await, expected);
    expected.sort_by(|&a, &b| index(b).total_cmp(&index(a)).then(a.cmp(&b)));
    assert_eq!(reduce_order(&indices, true).await, expected);
}

#[tokio::test(start_paused = true)]
async fn reduce_index_and_count_variables() {
    let (rt, mut rx) = deploy(join_flow(reduce(
        "$append($A, [[$I, $N, topic]])",
        "[]",
        "json",
        "",
        true,
    )));
    for i in 0..3 {
        send(&rt, "jn", part(i, "g", i, 3)).await;
    }
    assert_eq!(
        out(&mut rx).await.get("payload"),
        Some(&variant!([[2, 3, "t2"], [1, 3, "t1"], [0, 3, "t0"]]))
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn reduce_fixup_divides_by_count() {
    let (rt, mut rx) = deploy(join_flow(reduce(
        "$A + payload",
        "0",
        "num",
        "$A / $N",
        false,
    )));
    for (i, value) in [3, 5, 10, 2].into_iter().enumerate() {
        send(&rt, "jn", part(value, "media", i as u32, 4)).await;
    }
    assert_eq!(out(&mut rx).await.get("payload"), Some(&variant!(5)));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn reduce_keeps_sequences_apart_and_passes_messages_without_parts() {
    let (rt, mut rx) = deploy(join_flow(reduce("$A + payload", "0", "num", "", false)));
    send(&rt, "jn", part(1, "a", 0, 2)).await;
    send(&rt, "jn", part(10, "b", 0, 2)).await;
    send(&rt, "jn", Msg::with_payload("suelto")).await;
    assert_eq!(out(&mut rx).await.get("payload"), Some(&variant!("suelto")));
    send(&rt, "jn", part(20, "b", 1, 2)).await;
    assert_eq!(out(&mut rx).await.get("payload"), Some(&variant!(30)));
    send(&rt, "jn", part(2, "a", 1, 2)).await;
    assert_eq!(out(&mut rx).await.get("payload"), Some(&variant!(3)));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn reduce_reads_flow_and_global_context() {
    let flow = join_flow(reduce(
        "$A + payload * $globalContext(\"factor\")",
        "base",
        "flow",
        "",
        false,
    ));
    let (rt, mut rx) = deploy(flow);
    rt.flow_context("tab").set("base", 100).unwrap();
    rt.global_context().set("factor", 2).unwrap();
    send(&rt, "jn", part(1, "g", 0, 2)).await;
    send(&rt, "jn", part(4, "g", 1, 2)).await;
    assert_eq!(out(&mut rx).await.get("payload"), Some(&variant!(110)));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn reduce_jsonata_initial_value_and_undefined_result() {
    // Un valor inicial JSONata; una expresión que no da nada deja el
    // mensaje sin `payload` (es `undefined` en Node-RED).
    let (rt, mut rx) = deploy(join_flow(reduce(
        "$A.nada",
        "{\"x\": 1}",
        "jsonata",
        "",
        false,
    )));
    send(&rt, "jn", part(1, "g", 0, 1)).await;
    let msg = out(&mut rx).await;
    assert_eq!(msg.get("payload"), None);
    assert_eq!(msg.get("topic"), Some(&variant!("t0")));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn reduce_evaluation_error_goes_to_catch() {
    let (rt, mut rx) = deploy(join_flow(reduce("$A + payload", "0", "num", "", false)));
    send(&rt, "jn", part(1, "g", 0, 2)).await;
    send(&rt, "jn", part("texto", "g", 1, 2)).await;
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "errores");
    assert_eq!(msg.get("error.source.id"), Some(&variant!("jn")));
    let text = msg
        .get("error.message")
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();
    assert!(text.contains("JSONata"), "{text}");
    // La secuencia se descarta: otra con el mismo id empieza de cero.
    send(&rt, "jn", part(5, "g", 0, 1)).await;
    assert_eq!(out(&mut rx).await.get("payload"), Some(&variant!(5)));
    assert_quiet(&mut rx).await;
}

#[tokio::test]
async fn reduce_invalid_expressions_fail_to_deploy() {
    for (config, expected) in [
        (
            reduce("$A +", "0", "num", "", false),
            "expresión de reducción",
        ),
        (reduce("", "0", "num", "", false), "expresión de reducción"),
        (
            reduce("$A + payload", "0", "num", "$A /", false),
            "ajuste final",
        ),
        (
            reduce("$A + payload", "[1,", "jsonata", "", false),
            "valor inicial",
        ),
        (
            reduce("$A + payload", "tres", "num", "", false),
            "valor inicial",
        ),
        (
            reduce("$A + payload", "0", "cosa", "", false),
            "valor inicial",
        ),
    ] {
        let err = try_deploy(join_flow(config.clone())).err().unwrap();
        let text = format!("{err:#}");
        assert!(text.contains(expected), "{config}: {text}");
    }
}
