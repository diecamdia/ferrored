//! El nodo `range`: escala, recorte, vuelta y descarte, redondeo y errores.
//!
//! El comportamiento de referencia es el de `16-range.js` de Node-RED 4.x.

mod common;

use common::{assert_quiet, deploy, next, try_deploy};
use ferrored::{Msg, Runtime, variant};
use serde_json::{Value, json};

/// Un `range` con la configuración dada, conectado a un sink.
fn range(config: Value) -> Value {
    let mut node = json!({"id": "r", "type": "range", "name": "", "wires": [["out"]]});
    for (key, value) in config.as_object().unwrap() {
        node[key] = value.clone();
    }
    json!([node, {"id": "out", "type": "sink", "wires": []}])
}

async fn scaled(rt: &Runtime, rx: &mut common::Arrivals, payload: Value) -> Value {
    rt.send("r", Msg::with_payload(payload)).await.unwrap();
    next(rx).await.1.get("payload").unwrap().to_json()
}

#[tokio::test(start_paused = true)]
async fn scales_with_config_as_exported_by_the_editor() {
    // Los límites llegan como texto y round como cadena, igual que los guarda el editor.
    let (rt, mut rx) = deploy(range(json!({
        "minin": "0", "maxin": "10", "minout": "0", "maxout": "100",
        "action": "scale", "round": "false", "property": "payload"
    })));
    assert_eq!(scaled(&rt, &mut rx, json!(5)).await, json!(50));
    assert_eq!(scaled(&rt, &mut rx, json!(2.5)).await, json!(25));
    // Sin límite: la escala sigue fuera del rango.
    assert_eq!(scaled(&rt, &mut rx, json!(-1)).await, json!(-10));
    assert_eq!(scaled(&rt, &mut rx, json!(12)).await, json!(120));
    // Textos numéricos y booleanos también son números.
    assert_eq!(scaled(&rt, &mut rx, json!(" 3 ")).await, json!(30));
    assert_eq!(scaled(&rt, &mut rx, json!(true)).await, json!(10));
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn clamps_rolls_and_drops() {
    let config = |action: &str| json!({"minin": 0, "maxin": 10, "minout": 0, "maxout": 100, "action": action});

    let (rt, mut rx) = deploy(range(config("clamp")));
    assert_eq!(scaled(&rt, &mut rx, json!(12)).await, json!(100));
    assert_eq!(scaled(&rt, &mut rx, json!(-3)).await, json!(0));
    assert_eq!(scaled(&rt, &mut rx, json!(7)).await, json!(70));
    rt.shutdown().await;

    let (rt, mut rx) = deploy(range(config("roll")));
    assert_eq!(scaled(&rt, &mut rx, json!(12)).await, json!(20));
    assert_eq!(scaled(&rt, &mut rx, json!(-3)).await, json!(70));
    assert_eq!(scaled(&rt, &mut rx, json!(10)).await, json!(0));
    rt.shutdown().await;

    let (rt, mut rx) = deploy(range(config("drop")));
    rt.send("r", Msg::with_payload(12)).await.unwrap();
    rt.send("r", Msg::with_payload(-1)).await.unwrap();
    assert_eq!(scaled(&rt, &mut rx, json!(10)).await, json!(100));
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn rounds_inverted_ranges_and_other_properties() {
    // Rango de entrada al revés: se endereza junto con el de salida.
    let (rt, mut rx) = deploy(range(json!({
        "minin": "10", "maxin": "0", "minout": "0", "maxout": "1", "action": "scale"
    })));
    assert_eq!(scaled(&rt, &mut rx, json!(10)).await, json!(0));
    assert_eq!(scaled(&rt, &mut rx, json!(2.5)).await, json!(0.75));
    rt.shutdown().await;

    // Redondeo como Math.round: las mitades hacia arriba.
    let (rt, mut rx) = deploy(range(json!({
        "minin": 0, "maxin": 10, "minout": -10, "maxout": 10, "action": "scale", "round": true
    })));
    assert_eq!(scaled(&rt, &mut rx, json!(2.25)).await, json!(-5));
    assert_eq!(scaled(&rt, &mut rx, json!(3.75)).await, json!(-2));
    assert_eq!(scaled(&rt, &mut rx, json!(6.3)).await, json!(3));
    rt.shutdown().await;

    // Otra propiedad; un mensaje sin ella pasa sin tocar.
    let (rt, mut rx) = deploy(range(json!({
        "minin": 0, "maxin": 1, "minout": 0, "maxout": 255, "action": "clamp", "round": true,
        "property": "datos.nivel"
    })));
    rt.send("r", Msg::with_payload(json!({"x": 1})))
        .await
        .unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!({"x": 1})));
    let mut msg = Msg::with_payload("sin tocar");
    msg.set("datos.nivel", 0.5).unwrap();
    rt.send("r", msg).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("datos.nivel"), Some(&variant!(128)));
    assert_eq!(msg.get("payload"), Some(&variant!("sin tocar")));
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn not_a_number_reaches_catch() {
    let (rt, mut rx) = deploy(json!([
        {"id": "tab", "type": "tab", "label": "Flujo 1"},
        {"id": "r", "type": "range", "z": "tab", "minin": "0", "maxin": "10", "minout": "0",
         "maxout": "100", "action": "scale", "round": false, "property": "payload",
         "wires": [["out"]]},
        {"id": "c", "type": "catch", "z": "tab", "scope": null, "wires": [["errores"]]},
        {"id": "out", "type": "sink", "z": "tab", "wires": []},
        {"id": "errores", "type": "sink", "z": "tab", "wires": []}
    ]));
    let not_numbers = [
        Msg::with_payload("hola"),
        Msg::with_payload(""),
        Msg::with_payload(Value::Null),
        Msg::with_payload(json!({"a": 1})),
        // Los bytes no se interpretan como número.
        Msg::with_payload(ferrored::Variant::bytes(&b"5"[..])),
    ];
    for msg in not_numbers {
        rt.send("r", msg).await.unwrap();
        let (to, msg) = next(&mut rx).await;
        assert_eq!(to, "errores");
        let error = msg.get("error.message").and_then(|m| m.as_str()).unwrap();
        assert!(error.contains("no es un número"), "{error}");
        assert_eq!(msg.get("error.source.id"), Some(&variant!("r")));
    }
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn invalid_config_fails_the_deploy() {
    let base = || json!({"minin": "0", "maxin": "10", "minout": "0", "maxout": "1"});
    let with = |key: &str, value: Value| {
        let mut config = base();
        config[key] = value;
        range(config)
    };
    assert!(try_deploy(range(base())).is_ok());
    assert!(try_deploy(with("action", json!("wrap"))).is_err());
    assert!(try_deploy(with("minin", json!("diez"))).is_err());
    assert!(try_deploy(with("maxin", json!("0"))).is_err());
    assert!(try_deploy(with("round", json!("quizá"))).is_err());
    assert!(try_deploy(with("property", json!("a..b"))).is_err());
}
