//! `cronplus`: programaciones fijas y las que se añaden, paran y arrancan con
//! mensajes, como node-red-contrib-cron-plus 3.2.0. Van con el reloj de verdad,
//! así que usan programaciones de cada segundo.

mod common;

use std::time::Duration;

use common::{Arrivals, deploy, next, try_deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use serde_json::{Value, json};

const EACH_SECOND: &str = "* * * * * *";
/// El 1 de enero a medianoche: no se dispara durante las pruebas.
const NEVER_NOW: &str = "0 0 0 1 1 * 2199";

/// Un `cronplus` cuyas salidas van a `out0`, `out1`, `out2` y `out3`.
fn flow(fields: Value) -> Value {
    let mut node = json!({
        "id": "cron", "type": "cronplus", "z": "t", "name": "", "options": [],
        "outputField": "payload", "timeZone": "", "storeName": "",
        "commandResponseMsgOutput": "output1", "outputs": 1,
        "wires": [["out0"], ["out1"], ["out2"], ["out3"]],
    });
    node.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    let mut nodes = vec![
        node,
        json!({"id": "catch", "type": "catch", "z": "t", "scope": null, "wires": [["error"]]}),
        json!({"id": "error", "type": "sink", "z": "t", "wires": []}),
    ];
    nodes.extend(
        (0..4).map(|i| json!({"id": format!("out{i}"), "type": "sink", "z": "t", "wires": []})),
    );
    Value::Array(nodes)
}

async fn payload(rt: &Runtime, payload: Value) {
    rt.send("cron", Msg::with_payload(Variant::from(payload)))
        .await
        .unwrap();
}

async fn topic(rt: &Runtime, topic: &str, name: &str) {
    let mut msg = Msg::with_payload(name);
    msg.set("topic", topic).unwrap();
    rt.send("cron", msg).await.unwrap();
}

/// La respuesta a una orden, con las respuestas por la segunda salida.
async fn answer(rx: &mut Arrivals) -> Variant {
    let (id, msg) = next(rx).await;
    assert_eq!(id, "out1", "{msg:?}");
    msg.get("payload.result").cloned().unwrap()
}

async fn error(rx: &mut Arrivals) -> String {
    let (id, msg) = next(rx).await;
    assert_eq!(id, "error", "{msg:?}");
    msg.get("error.message").unwrap().as_str().unwrap().into()
}

/// Nada durante un segundo y pico: no hay ninguna de cada segundo en marcha.
async fn assert_stopped(rx: &mut Arrivals) {
    let got = tokio::time::timeout(Duration::from_millis(1300), rx.recv()).await;
    assert!(got.is_err(), "ha llegado {got:?}");
}

#[tokio::test]
async fn added_started_and_stopped_by_message() {
    let (rt, mut rx) = deploy(flow(json!({})));
    payload(
        &rt,
        // Con dos espacios seguidos.
        json!([{"command": "add", "name": "uno", "expression": "*/1  * * * * *",
                "expressionType": "cron", "payloadType": "default"}]),
    )
    .await;
    for count in 1..=2 {
        let (id, msg) = next(&mut rx).await;
        assert_eq!(id, "out0");
        assert_eq!(msg.get("topic"), Some(&variant!("uno")));
        assert_eq!(msg.get("scheduledEvent"), Some(&variant!(true)));
        assert_eq!(msg.get("cronplus"), None);
        let info = |path: &str| msg.get(&format!("payload.{path}")).cloned();
        assert_eq!(info("status.count"), Some(variant!(count)));
        assert_eq!(info("status.type"), Some(variant!("dynamic")));
        assert_eq!(info("config.name"), Some(variant!("uno")));
        assert_eq!(info("config.expression"), Some(variant!("*/1  * * * * *")));
        let at = info("triggerTimestamp").unwrap().as_u64().unwrap();
        assert_eq!(at % 1000, 0);
    }

    topic(&rt, "stop", "uno").await;
    assert_stopped(&mut rx).await;
    topic(&rt, "start", "uno").await;
    // `stop` pone la cuenta a cero.
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload.status.count"), Some(&variant!(1)));

    // `pause` no, y quitarla la deja sin nada que arrancar.
    topic(&rt, "pause", "uno").await;
    topic(&rt, "start", "uno").await;
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload.status.count"), Some(&variant!(2)));
    topic(&rt, "remove", "uno").await;
    topic(&rt, "start", "uno").await;
    assert_stopped(&mut rx).await;
}

#[tokio::test]
async fn fixed_schedules_with_limit() {
    let (_rt, mut rx) = deploy(flow(json!({
        "outputField": "datos.valor",
        "options": [
            {"name": "limitada", "topic": "t", "payloadType": "json", "payload": "{\"a\": 1}",
             "expressionType": "cron", "expression": EACH_SECOND, "limit": 2},
            {"name": "parada", "topic": "", "payloadType": "str", "payload": "no",
             "expression": EACH_SECOND, "dontStartTheTask": true},
        ],
    })));
    for _ in 0..2 {
        let (_, msg) = next(&mut rx).await;
        assert_eq!(msg.get("topic"), Some(&variant!("t")));
        assert_eq!(msg.get("datos.valor"), Some(&variant!({"a": 1})));
        assert_eq!(msg.get("cronplus.config.limit"), Some(&variant!(2)));
    }
    assert_stopped(&mut rx).await;
}

#[tokio::test]
async fn payload_types() {
    let (rt, mut rx) = deploy(flow(json!({})));
    rt.global_context().set("g", variant!("global")).unwrap();
    for (kind, raw, expected) in [
        ("str", json!("hola"), variant!("hola")),
        ("num", json!("3"), variant!(3)),
        ("num", json!(""), variant!(0)),
        ("bool", json!(true), variant!(true)),
        ("json", json!({"b": [1]}), variant!({"b": [1]})),
        ("bin", json!([104, 105]), Variant::bytes(b"hi".to_vec())),
        ("global", json!("g"), variant!("global")),
    ] {
        payload(
            &rt,
            json!([{"command": "add", "name": "x", "expression": NEVER_NOW,
                    "payloadType": kind, "payload": raw},
                   {"command": "trigger", "name": "x"}]),
        )
        .await;
        let (_, msg) = next(&mut rx).await;
        assert_eq!(msg.get("payload"), Some(&expected), "{kind}");
        assert_eq!(msg.get("manualTrigger"), Some(&variant!(true)));
        assert_eq!(msg.get("scheduledEvent"), Some(&variant!(false)));
    }
    payload(
        &rt,
        json!({"command": "add", "name": "x", "expression": NEVER_NOW, "payloadType": "date"}),
    )
    .await;
    // Sin payload ni topic, como el botón: la primera.
    rt.send("cron", Msg::new()).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert!(msg.get("payload").unwrap().as_u64().unwrap() > 1_700_000_000_000);
}

#[tokio::test]
async fn questions_go_to_the_second_output() {
    let (rt, mut rx) = deploy(flow(json!({
        "commandResponseMsgOutput": "output2",
        "options": [{"name": "fija", "topic": "f", "payloadType": "str", "payload": "p",
                     "expression": NEVER_NOW}],
    })));
    payload(
        &rt,
        json!({"command": "add", "name": "nueva", "expression": NEVER_NOW, "limit": 5}),
    )
    .await;

    topic(&rt, "status", "nueva").await;
    let got = answer(&mut rx).await;
    let status = got.get("status").unwrap();
    assert_eq!(status.get("isRunning"), Some(&variant!(true)));
    assert_eq!(status.get("limit"), Some(&variant!(5)));
    assert!(
        status
            .get("nextDateTZ")
            .unwrap()
            .as_str()
            .unwrap()
            .starts_with("Jan 01, 2199, 00:00:00")
    );
    assert_eq!(
        got.get("config").unwrap().get("isDynamic"),
        Some(&variant!(true))
    );

    topic(&rt, "export", "fija").await;
    assert_eq!(
        answer(&mut rx).await,
        variant!({"topic": "f", "name": "fija", "index": 0, "payloadType": "str", "payload": "p",
                  "limit": null, "expressionType": "cron", "expression": NEVER_NOW})
    );

    async fn names(rt: &Runtime, rx: &mut Arrivals, command: &str) -> Vec<String> {
        payload(rt, json!({"command": command})).await;
        let list = answer(rx).await;
        let name = |s: &Variant| s.get("name").unwrap().as_str().unwrap().to_string();
        list.as_array().unwrap().iter().map(name).collect()
    }
    assert_eq!(names(&rt, &mut rx, "export-all").await, ["fija", "nueva"]);
    assert_eq!(names(&rt, &mut rx, "export-all-static").await, ["fija"]);
    topic(&rt, "stop-all-static", "").await;
    assert_eq!(names(&rt, &mut rx, "export-active").await, ["nueva"]);
    assert_eq!(
        names(&rt, &mut rx, "export-inactive-static").await,
        ["fija"]
    );
    assert!(
        names(&rt, &mut rx, "export-inactive-dynamic")
            .await
            .is_empty()
    );

    // La parada no cuenta como la siguiente.
    topic(&rt, "next", "").await;
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload.name"), Some(&variant!("nueva")));

    payload(
        &rt,
        json!({"command": "describe", "expression": "0 30 8 * * *"}),
    )
    .await;
    let got = answer(&mut rx).await;
    assert_eq!(got.get("nextDates").unwrap().as_array().unwrap().len(), 5);
    payload(&rt, json!({"command": "describe", "expression": "hola"})).await;
    let got = answer(&mut rx).await;
    assert_eq!(
        got.get("description"),
        Some(&variant!("Invalid expression"))
    );

    topic(&rt, "clear", "").await;
    assert!(names(&rt, &mut rx, "export-all").await.is_empty());
    topic(&rt, "list", "fija").await;
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("error"), Some(&variant!("fija not found")));
}

#[tokio::test]
async fn one_output_per_fixed_schedule() {
    let (rt, mut rx) = deploy(flow(json!({
        "commandResponseMsgOutput": "fanOut",
        "options": [{"name": "a", "expression": NEVER_NOW}, {"name": "b", "expression": NEVER_NOW}],
    })));
    payload(
        &rt,
        json!([{"command": "add", "name": "c", "expression": NEVER_NOW},
                        // Cambiar una fija no la cambia de salida.
                        {"command": "update", "name": "a", "expression": NEVER_NOW}]),
    )
    .await;
    for (name, output) in [("a", "out0"), ("b", "out1"), ("c", "out2")] {
        topic(&rt, "trigger", name).await;
        assert_eq!(next(&mut rx).await.0, output);
        topic(&rt, "export", name).await;
        assert_eq!(next(&mut rx).await.0, "out3");
    }
}

#[tokio::test]
async fn bad_orders_are_errors_and_the_rest_are_done() {
    let (rt, mut rx) = deploy(flow(json!({})));
    let add = |name: &str, extra: Value| {
        let mut order = json!({"command": "add", "name": name, "expression": NEVER_NOW});
        order
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        order
    };
    for (order, expected) in [
        (add("", json!({})), "le falta el nombre"),
        (
            add("x", json!({"expression": ""})),
            "falta la expresión cron",
        ),
        (
            add("x", json!({"expression": "99 * * * * *"})),
            "expresión cron no válida",
        ),
        (
            add("x", json!({"expression": "2199-01-01T00:00:00Z"})),
            "expresión cron no válida",
        ),
        (
            add("x", json!({"expressionType": "solar"})),
            "solares y lunares",
        ),
        (add("x", json!({"expressionType": "dates"})), "por fechas"),
        (
            add("x", json!({"payloadType": "jsonata", "payload": "1+1"})),
            "JSONata",
        ),
        (
            add("x", json!({"payloadType": "json", "payload": "{"})),
            "JSON no válido",
        ),
        (
            json!({"command": "trigger", "name": "no está"}),
            "no hay ninguna programación «no está»",
        ),
        (json!({"command": "bailar"}), "orden desconocida: «bailar»"),
        (
            json!({"command": "describe", "expressionType": "lunar"}),
            "solo admite expresiones cron",
        ),
    ] {
        payload(&rt, json!([order, {"command": "export-all"}])).await;
        let mut texts = Vec::new();
        for _ in 0..2 {
            let (id, msg) = next(&mut rx).await;
            match id.as_str() {
                "error" => texts.push(msg.get("error.message").unwrap().to_string()),
                _ => assert_eq!(msg.get("payload.result"), Some(&variant!([]))),
            }
        }
        assert!(
            texts.len() == 1 && texts[0].contains(expected),
            "{texts:?}, {expected}"
        );
    }
    topic(&rt, "stop", "").await;
    assert!(error(&mut rx).await.contains("espera el nombre"));
    // Lo que no es una orden no hace nada.
    payload(&rt, json!("hola")).await;
    payload(&rt, json!({"valor": 3})).await;
    payload(&rt, json!({"command": "export-all"})).await;
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload.result"), Some(&variant!([])));
}

#[tokio::test]
async fn unsupported_settings_fail_at_deploy() {
    for (fields, expected) in [
        (
            json!({"timeZone": "Europe/Madrid"}),
            "la zona horaria «Europe/Madrid»",
        ),
        (json!({"storeName": "file"}), "guardar las programaciones"),
        (
            json!({"storeName": null, "persistDynamic": true}),
            "guardar las programaciones",
        ),
        (
            json!({"commandResponseMsgOutput": "output7"}),
            "salida de las respuestas",
        ),
        (json!({"outputField": "a..b"}), "a..b"),
        (
            json!({"options": [{"name": "sol", "expressionType": "solar", "solarType": "all"}]}),
            "programación «sol»: las programaciones solares",
        ),
        (
            json!({"options": [{"name": "m", "expression": "x"}]}),
            "programación «m»: expresión cron",
        ),
    ] {
        let Err(e) = try_deploy(flow(fields)) else {
            panic!("se despliega: {expected}")
        };
        let text = format!("{e:#}");
        assert!(text.contains(expected), "{text}");
    }
    // Un nodo recién puesto, tal como lo guarda el editor.
    assert!(
        try_deploy(flow(
            json!({"options": [{"payload": "", "topic": "", "expression": ""}]})
        ))
        .is_ok()
    );
    assert!(try_deploy(flow(json!({"options": ""}))).is_err());
}
