//! Tests de extremo a extremo: se despliega un flujo con el formato de
//! Node-RED y se observa lo que llega a unos nodos «sink» de prueba.
//!
//! El reloj de tokio va en pausa (`start_paused`), así que las esperas son
//! instantáneas y deterministas.

mod common;

use std::time::Duration;

use common::{assert_quiet, deploy, next, registry};
use ferrored::{Flow, Msg, Runtime, variant};
use serde_json::{Value, json};
use tokio::time::Instant;

#[tokio::test(start_paused = true)]
async fn inject_once_through_change() {
    let (_rt, mut rx) = deploy(json!([
        {"id": "tab", "type": "tab", "label": "Flujo 1"},
        {"id": "in", "type": "inject", "z": "tab", "once": true, "onceDelay": "0.5",
         "props": [{"p": "payload"}, {"p": "topic", "vt": "str"}, {"p": "extra.n", "v": "7", "vt": "num"}],
         "payload": "hola", "payloadType": "str", "topic": "saludo", "repeat": "", "crontab": "",
         "wires": [["ch"]]},
        {"id": "ch", "type": "change", "z": "tab", "rules": [
            {"t": "move", "p": "payload", "pt": "msg", "to": "original", "tot": "msg"},
            {"t": "set", "p": "payload", "pt": "msg", "to": "{\"ok\":true}", "tot": "json"},
            {"t": "set", "p": "payload.tema", "pt": "msg", "to": "topic", "tot": "msg"},
            {"t": "change", "p": "original", "pt": "msg", "from": "o", "fromt": "str", "to": "0", "tot": "str"},
            {"t": "change", "p": "extra.n", "pt": "msg", "from": "7", "fromt": "num", "to": "siete", "tot": "str"},
            {"t": "delete", "p": "topic", "pt": "msg"}
         ], "wires": [["out"]]},
        {"id": "out", "type": "sink", "z": "tab", "wires": []}
    ]));

    let started = Instant::now();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(started.elapsed(), Duration::from_millis(500));
    assert_eq!(msg.get("payload"), Some(&variant!({"ok": true, "tema": "saludo"})));
    assert_eq!(msg.get("original"), Some(&variant!("h0la")));
    assert_eq!(msg.get("extra.n"), Some(&variant!("siete")));
    assert_eq!(msg.get("topic"), None);
    assert!(msg.get("_msgid").is_some());
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn inject_repeats_and_can_be_triggered() {
    let (rt, mut rx) = deploy(json!([
        {"id": "in", "type": "inject", "repeat": "2", "once": false,
         "props": [{"p": "payload"}], "payload": "", "payloadType": "date", "wires": [["out"]]},
        {"id": "out", "type": "sink", "wires": []}
    ]));

    let started = Instant::now();
    let mut ids = Vec::new();
    for tick in 1..=3 {
        let (_, msg) = next(&mut rx).await;
        assert_eq!(started.elapsed(), Duration::from_secs(2 * tick));
        assert!(msg.get("payload").unwrap().as_u64().is_some(), "el payload es una marca de tiempo");
        ids.push(msg.get("_msgid").unwrap().clone());
    }
    ids.dedup();
    assert_eq!(ids.len(), 3, "cada mensaje lleva su propio _msgid");

    // Un mensaje en la entrada de un inject equivale a pulsar su botón.
    rt.send("in", Msg::new()).await.unwrap();
    next(&mut rx).await;
    assert_eq!(started.elapsed(), Duration::from_secs(6));
}

#[tokio::test(start_paused = true)]
async fn switch_routes_by_rule() {
    let (rt, mut rx) = deploy(json!([
        {"id": "sw", "type": "switch", "property": "payload", "propertyType": "msg", "checkall": "true",
         "rules": [
            {"t": "gt", "v": "10", "vt": "num"},
            {"t": "eq", "v": "hola", "vt": "str"},
            {"t": "regex", "v": "^ho", "vt": "str", "case": true},
            {"t": "btwn", "v": "1", "vt": "num", "v2": "5", "v2t": "num"},
            {"t": "else"}
         ],
         "wires": [["grande"], ["igual"], ["regex"], ["entre"], ["resto"]]},
        {"id": "grande", "type": "sink", "wires": []},
        {"id": "igual", "type": "sink", "wires": []},
        {"id": "regex", "type": "sink", "wires": []},
        {"id": "entre", "type": "sink", "wires": []},
        {"id": "resto", "type": "sink", "wires": []}
    ]));

    let cases = [
        (variant!(42), vec!["grande"]),
        (variant!("15"), vec!["grande"]), // cadena numérica: se compara como número
        (variant!("hola"), vec!["igual", "regex"]),
        (variant!("HOLA"), vec!["regex"]),
        (variant!(3), vec!["entre"]),
        (variant!(7), vec!["resto"]),
        (variant!(null), vec!["resto"]),
    ];
    for (payload, expected) in cases {
        rt.send("sw", Msg::with_payload(payload.clone())).await.unwrap();
        let mut got = Vec::new();
        for _ in &expected {
            let (sink, msg) = next(&mut rx).await;
            assert_eq!(msg.get("payload"), Some(&payload));
            got.push(sink);
        }
        got.sort();
        let mut expected: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
        expected.sort();
        assert_eq!(got, expected, "payload {payload}");
    }
    assert_quiet(&mut rx).await;
}

/// Node-RED quita el `msg.` inicial de una propiedad del mensaje.
#[tokio::test(start_paused = true)]
async fn switch_ignores_a_leading_msg() {
    let (rt, mut rx) = deploy(json!([
        {"id": "sw", "type": "switch", "property": "msg.error", "propertyType": "msg", "outputs": 2,
         "rules": [{"t": "false"}, {"t": "true"}], "wires": [["no"], ["si"]]},
        {"id": "no", "type": "sink"}, {"id": "si", "type": "sink"}
    ]));
    for (error, output) in [(false, "no"), (true, "si")] {
        let mut msg = Msg::new();
        msg.set("error", error).unwrap();
        rt.send("sw", msg).await.unwrap();
        assert_eq!(next(&mut rx).await.0, output);
    }
}

#[tokio::test(start_paused = true)]
async fn switch_stops_at_first_match() {
    let (rt, mut rx) = deploy(json!([
        {"id": "sw", "type": "switch", "property": "payload.n", "checkall": "false",
         "rules": [{"t": "gte", "v": "0", "vt": "num"}, {"t": "lte", "v": "100", "vt": "num"}],
         "wires": [["a"], ["b"]]},
        {"id": "a", "type": "sink", "wires": []},
        {"id": "b", "type": "sink", "wires": []}
    ]));

    rt.send("sw", Msg::with_payload(json!({"n": 50}))).await.unwrap();
    assert_eq!(next(&mut rx).await.0, "a");
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn delay_holds_messages_in_order() {
    let (rt, mut rx) = deploy(json!([
        {"id": "fijo", "type": "delay", "pauseType": "delay", "timeout": "2", "timeoutUnits": "seconds",
         "wires": [["out"]]},
        {"id": "variable", "type": "delay", "pauseType": "delayv", "timeout": "10", "timeoutUnits": "seconds",
         "wires": [["out"]]},
        {"id": "out", "type": "sink", "wires": []}
    ]));

    let started = Instant::now();
    for n in 1..=3 {
        rt.send("fijo", Msg::with_payload(n)).await.unwrap();
    }
    for n in 1..=3 {
        let (_, msg) = next(&mut rx).await;
        assert_eq!(msg.get("payload"), Some(&variant!(n)));
        assert_eq!(started.elapsed(), Duration::from_secs(2));
    }

    // Con espera variable manda msg.delay (ms): el segundo adelanta al primero.
    let started = Instant::now();
    let mut slow = Msg::with_payload("lento");
    slow.set("delay", json!(3000)).unwrap();
    let mut fast = Msg::with_payload("rápido");
    fast.set("delay", json!(1000)).unwrap();
    rt.send("variable", slow).await.unwrap();
    rt.send("variable", fast).await.unwrap();
    rt.send("variable", Msg::with_payload("por defecto")).await.unwrap();
    for (payload, secs) in [("rápido", 1), ("lento", 3), ("por defecto", 10)] {
        let (_, msg) = next(&mut rx).await;
        assert_eq!(msg.get("payload"), Some(&variant!(payload)));
        assert_eq!(started.elapsed(), Duration::from_secs(secs));
    }
}

#[tokio::test(start_paused = true)]
async fn fan_out_copies_the_message() {
    let (rt, mut rx) = deploy(json!([
        {"id": "j", "type": "junction", "wires": [["a", "b", "no-existe"]]},
        {"id": "a", "type": "sink", "wires": []},
        {"id": "b", "type": "sink", "wires": []}
    ]));

    let sent = Msg::with_payload(json!({"x": 1}));
    rt.send("j", sent.clone()).await.unwrap();
    let mut got = vec![next(&mut rx).await, next(&mut rx).await];
    got.sort_by(|x, y| x.0.cmp(&y.0));
    assert_eq!(got, vec![("a".to_string(), sent.clone()), ("b".to_string(), sent)]);
}

#[tokio::test(start_paused = true)]
async fn skips_disabled_unknown_and_subflow_nodes() {
    let once = |id: &str, z: &str, d: bool| {
        json!({"id": id, "type": "inject", "z": z, "d": d, "once": true, "onceDelay": 0.1,
               "props": [{"p": "payload"}], "payload": id, "payloadType": "str", "wires": [["out"]]})
    };
    let (rt, mut rx) = deploy(json!([
        {"id": "tab", "type": "tab", "label": "Activa", "disabled": false},
        {"id": "apagada", "type": "tab", "label": "Apagada", "disabled": true},
        {"id": "plantilla", "type": "subflow", "name": "Plantilla", "in": [], "out": []},
        {"id": "nota", "type": "comment", "z": "tab", "name": "solo decoración", "wires": []},
        once("vivo", "tab", false),
        once("deshabilitado", "tab", true),
        once("en-pestaña-apagada", "apagada", false),
        once("en-subflujo", "plantilla", false),
        {"id": "raro", "type": "serial in", "z": "tab", "serial": "s1", "wires": [["out"]]},
        {"id": "out", "type": "sink", "z": "tab", "wires": []}
    ]));

    assert_eq!(rt.node_count(), 2);
    assert_eq!(next(&mut rx).await.1.get("payload"), Some(&variant!("vivo")));
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn invalid_config_fails_the_deploy() {
    let (registry, _rx) = registry();
    let deploy = |flow: Value| {
        let flow = Flow::from_json(&flow.to_string()).unwrap();
        Runtime::start(&flow, &registry).map(|_| ())
    };

    let unsupported = deploy(json!([
        {"id": "ch", "type": "change", "name": "mi cambio", "wires": [[]],
         "rules": [{"t": "set", "p": "contador", "pt": "msg", "to": "$now()", "tot": "jsonata"}]}
    ]));
    let error = format!("{:#}", unsupported.unwrap_err());
    assert!(error.contains("mi cambio") && error.contains("regla nº 1"), "{error}");

    assert!(deploy(json!([{"id": "sw", "type": "switch", "rules": [{"t": "jsonata_exp", "v": "1"}]}])).is_err());
    assert!(deploy(json!([{"id": "d", "type": "delay", "pauseType": "rate"}])).is_err());
    assert!(deploy(json!([{"id": "i", "type": "inject", "crontab": "0 25 * * *"}])).is_err());
    assert!(Flow::from_json("{\"no\": \"es un array\"}").is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_flood_across_threads_arrives_complete_and_in_order() {
    // Muchos más mensajes de los que caben en las colas: los nodos los sacan
    // por tandas mientras quien envía espera sitio.
    const COUNT: i64 = 3000;
    let (rt, mut rx) = deploy(json!([
        {"id": "ch", "type": "change", "wires": [["fn"]],
         "rules": [{"t": "set", "p": "visto", "pt": "msg", "to": "true", "tot": "bool"}]},
        {"id": "fn", "type": "function", "func": "msg.payload += 1; return msg;", "outputs": 1, "wires": [["out"]]},
        {"id": "out", "type": "sink", "wires": []}
    ]));
    let flood = async {
        for n in 0..COUNT {
            rt.send("ch", Msg::with_payload(n)).await.unwrap();
        }
    };
    let collect = async {
        for n in 0..COUNT {
            assert_eq!(next(&mut rx).await.1.get("payload"), Some(&variant!(n + 1)));
        }
    };
    tokio::join!(flood, collect);
    rt.shutdown().await;
    assert!(rx.recv().await.is_none(), "llegó un mensaje de más");
}

#[tokio::test(start_paused = true)]
async fn a_busy_node_does_not_accept_messages_without_limit() {
    let (rt, _rx) = deploy(json!([{"id": "tapón", "type": "stuck", "wires": []}]));
    let mut accepted = 0;
    let flood = async {
        loop {
            rt.send("tapón", Msg::with_payload(accepted)).await.unwrap();
            accepted += 1;
        }
    };
    assert!(tokio::time::timeout(Duration::from_secs(60), flood).await.is_err());
    // Los 256 de la entrada y los que el nodo haya sacado de una vez.
    assert!((256..=320).contains(&accepted), "aceptó {accepted}");
    // Con mensajes a medio atender se para igual.
    rt.shutdown().await;
}
