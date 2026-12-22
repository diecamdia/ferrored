//! Tests de `link in`, `link out` y `link call`.
//!
//! Varios casos salen de `test/nodes/core/common/60-link_spec.js` de Node-RED;
//! lo dice cada uno.

mod common;

use std::time::Duration;

use common::{Arrivals, assert_quiet, deploy, next, try_deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use serde_json::{Value, json};
use tokio::time::Instant;

fn payload(msg: &Msg) -> Variant {
    msg.get("payload").cloned().unwrap_or_default()
}

fn text(msg: &Msg, path: &str) -> String {
    let found = msg.get(path).and_then(Variant::as_str);
    found.unwrap_or_default().to_string()
}

fn function(id: &str, code: &str, to: &str) -> Value {
    json!({"id": id, "type": "function", "z": "biblioteca", "func": code, "outputs": 1, "wires": [[to]]})
}

fn call(id: &str, extra: Value) -> Value {
    let mut node = json!({"id": id, "type": "link call", "z": "principal", "name": "",
        "links": ["doble"], "linkType": "static", "timeout": "30", "wires": [["salida"]]});
    let node_map = node.as_object_mut().unwrap();
    node_map.extend(extra.as_object().unwrap().clone());
    node
}

/// Una pestaña «biblioteca» con el flujo `doble` (dobla el payload), los nodos
/// de `extra` en la «principal», un `catch` y un `complete` para el nodo `call`.
fn library(extra: Vec<Value>) -> Value {
    let mut flow = json!([
        {"id": "principal", "type": "tab"}, {"id": "biblioteca", "type": "tab"},
        {"id": "doble", "type": "link in", "z": "biblioteca", "name": "doblar", "links": [], "wires": [["por dos"]]},
        function("por dos", "msg.payload *= 2; return msg;", "volver"),
        {"id": "volver", "type": "link out", "z": "biblioteca", "name": "", "mode": "return", "links": [], "wires": []},
        {"id": "c", "type": "catch", "z": "principal", "scope": null, "uncaught": false, "wires": [["errores"]]},
        {"id": "f", "type": "complete", "z": "principal", "scope": ["call"], "uncaught": false, "wires": [["completados"]]},
        {"id": "salida", "type": "sink", "z": "principal", "wires": []},
        {"id": "errores", "type": "sink", "z": "principal", "wires": []},
        {"id": "completados", "type": "sink", "z": "principal", "wires": []}
    ]);
    flow.as_array_mut().unwrap().extend(extra);
    flow
}

async fn call_with(rt: &Runtime, rx: &mut Arrivals, msg: Msg) -> (String, Msg) {
    rt.send("call", msg).await.unwrap();
    next(rx).await
}

fn with_target(payload: i64, target: impl Into<Variant>) -> Msg {
    let mut msg = Msg::with_payload(payload);
    msg.set("target", target).unwrap();
    msg
}

#[tokio::test(start_paused = true)]
async fn links_join_tabs_from_either_end() {
    // «should be linked to multiple nodes» y «from multiple nodes» del spec,
    // con el enlace guardado en los dos extremos o en uno solo.
    let (rt, mut rx) = deploy(json!([
        {"id": "t1", "type": "tab"}, {"id": "t2", "type": "tab"},
        {"id": "out1", "type": "link out", "z": "t1", "name": "", "mode": "link", "links": ["in1", "in2", "no existe"], "wires": []},
        {"id": "out2", "type": "link out", "z": "t1", "wires": []},
        {"id": "in1", "type": "link in", "z": "t2", "name": "", "links": ["out1", "out2"], "wires": [["a"]]},
        {"id": "in2", "type": "link in", "z": "t2", "links": [], "wires": [["b"]]},
        {"id": "in3", "type": "link in", "z": "t2", "links": ["out1"], "d": true, "wires": [["b"]]},
        {"id": "a", "type": "sink", "z": "t2", "wires": []},
        {"id": "b", "type": "sink", "z": "t2", "wires": []}
    ]));

    let sent = Msg::with_payload(Variant::bytes(vec![0u8, 255, 10]));
    rt.send("out1", sent.clone()).await.unwrap();
    let mut got = [next(&mut rx).await, next(&mut rx).await];
    got.sort_by_key(|(sink, _)| sink.clone());
    assert_eq!((got[0].0.as_str(), got[1].0.as_str()), ("a", "b"));
    for (_, msg) in &got {
        assert_eq!(msg.get("payload"), sent.get("payload"));
        assert_eq!(msg.get("_msgid"), sent.get("_msgid"));
        assert_eq!(text(msg, "_event"), "node:out1");
    }

    rt.send("out2", Msg::with_payload("dos")).await.unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!((sink.as_str(), payload(&msg)), ("a", variant!("dos")));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn call_returns_the_answer_and_then_completes() {
    let (rt, mut rx) = deploy(library(vec![call("call", json!({}))]));
    let sent = Msg::with_payload(21);
    let (sink, msg) = call_with(&rt, &mut rx, sent.clone()).await;
    assert_eq!((sink.as_str(), payload(&msg)), ("salida", variant!(42)));
    assert_eq!(msg.get("_msgid"), sent.get("_msgid"));
    assert_eq!(text(&msg, "_event"), "node:volver");
    // De la llamada no queda rastro.
    assert_eq!(msg.get("_linkSource"), None);

    // Se completa con la respuesta, una sola vez.
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(
        (sink.as_str(), payload(&msg)),
        ("completados", variant!(42))
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn calls_can_be_nested() {
    // «should allow nested link-call flows» del spec.
    let (rt, mut rx) = deploy(library(vec![
        json!({"id": "triple", "type": "link in", "z": "biblioteca", "wires": [["por tres"]]}),
        function("por tres", "msg.payload *= 3; return msg;", "volver"),
        json!({"id": "séxtuple", "type": "link in", "z": "biblioteca", "wires": [["paso 1"]]}),
        call(
            "paso 1",
            json!({"z": "biblioteca", "wires": [["profundidad"]]}),
        ),
        function(
            "profundidad",
            "msg.pila = msg._linkSource.map((s) => s.node); return msg;",
            "paso 2",
        ),
        call(
            "paso 2",
            json!({"z": "biblioteca", "links": ["triple"], "wires": [["volver"]]}),
        ),
        call("call", json!({"links": ["séxtuple"]})),
    ]));
    let (sink, msg) = call_with(&rt, &mut rx, Msg::with_payload(4)).await;
    assert_eq!((sink.as_str(), payload(&msg)), ("salida", variant!(24)));
    assert_eq!(msg.get("pila"), Some(&variant!(["call"])));
    assert_eq!(msg.get("_linkSource"), None);
}

/// Un `link in` que responde con su propio id.
fn named(id: &str, tab: &str, name: &str) -> [Value; 2] {
    let code = format!("msg.payload = '{id}'; return msg;");
    [
        json!({"id": id, "type": "link in", "z": tab, "name": name, "links": [], "wires": [[format!("fn-{id}")]]}),
        function(&format!("fn-{id}"), &code, "volver"),
    ]
}

#[tokio::test(start_paused = true)]
async fn dynamic_targets_by_id_and_name() {
    let mut nodes = vec![
        call("call", json!({"linkType": "dynamic", "links": []})),
        json!({"id": "otra", "type": "tab"}),
    ];
    for (id, tab, name) in [
        ("cerca", "principal", "repetido fuera"),
        ("lejos", "otra", "repetido fuera"),
        ("gemelo 1", "principal", "gemelo"),
        ("gemelo 2", "principal", "gemelo"),
        ("lejano 1", "otra", "lejano"),
        ("lejano 2", "biblioteca", "lejano"),
        ("único", "otra", "solo uno"),
        ("sin nombre", "otra", ""),
        ("7", "otra", "siete"),
    ] {
        nodes.extend(named(id, tab, name));
    }
    let (rt, mut rx) = deploy(library(nodes));

    // Por id, aunque su nombre no sea único; por nombre, antes en su pestaña.
    for (target, expected) in [
        (variant!("lejos"), "lejos"),
        (variant!("gemelo 2"), "gemelo 2"),
        (variant!("repetido fuera"), "cerca"),
        (variant!("solo uno"), "único"),
        (variant!("sin nombre"), "sin nombre"),
        (variant!(7), "7"),
    ] {
        let (sink, msg) = call_with(&rt, &mut rx, with_target(1, target)).await;
        assert_eq!(
            (sink.as_str(), payload(&msg)),
            ("salida", variant!(expected))
        );
        assert_eq!(next(&mut rx).await.0, "completados");
    }

    // «should raise error due to multiple targets on same tab / different tabs».
    for (target, reason) in [
        (variant!("gemelo"), "varios nodos link in"),
        (variant!("lejano"), "varios nodos link in"),
        (variant!("nadie"), "no se encuentra"),
        (variant!(""), "no se encuentra"),
        (variant!({"id": "lejos"}), "no se encuentra"),
        // Existe, pero no es un `link in`.
        (variant!("por dos"), "no se encuentra"),
    ] {
        let sent = with_target(1, target);
        let (sink, msg) = call_with(&rt, &mut rx, sent.clone()).await;
        assert_eq!((sink.as_str(), payload(&msg)), ("errores", variant!(1)));
        assert_eq!(msg.get("target"), sent.get("target"));
        assert_eq!(msg.get("_linkSource"), None);
        let error = text(&msg, "error.message");
        assert!(error.contains(reason), "{error}");
    }
    assert_eq!(
        call_with(&rt, &mut rx, Msg::with_payload(1)).await.0,
        "errores"
    );
    // Lo que falla no se completa.
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn a_disabled_twin_does_not_make_the_name_ambiguous() {
    let [mut twin, _] = named("apagado", "principal", "doblar");
    twin["d"] = json!(true);
    let (rt, mut rx) = deploy(library(vec![
        twin,
        call("call", json!({"linkType": "dynamic", "links": []})),
        call("fijo", json!({"links": ["apagado"]})),
    ]));
    let (_, msg) = call_with(&rt, &mut rx, with_target(2, "doblar")).await;
    assert_eq!(payload(&msg), variant!(4));
    assert_eq!(next(&mut rx).await.0, "completados");

    // Un destino fijo que está deshabilitado es un error de cada mensaje.
    rt.send("fijo", Msg::with_payload(1)).await.unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "errores");
    assert_eq!(text(&msg, "error.source.id"), "fijo");
}

#[tokio::test(start_paused = true)]
async fn no_answer_is_a_timeout_and_late_answers_still_go_out() {
    // «should timeout waiting for link return» del spec.
    let (rt, mut rx) = deploy(library(vec![
        json!({"id": "lento", "type": "link in", "z": "biblioteca", "wires": [["espera"]]}),
        json!({"id": "espera", "type": "delay", "z": "biblioteca", "pauseType": "delay",
            "timeout": "3", "timeoutUnits": "seconds", "wires": [["por dos"]]}),
        call("call", json!({"links": ["lento"], "timeout": "0.5"})),
    ]));
    let started = Instant::now();
    let (sink, msg) = call_with(&rt, &mut rx, Msg::with_payload(5)).await;
    assert_eq!(started.elapsed(), Duration::from_millis(500));
    // El error lleva el mensaje como entró.
    assert_eq!((sink.as_str(), payload(&msg)), ("errores", variant!(5)));
    assert_eq!(text(&msg, "error.message"), "timeout");
    assert_eq!(text(&msg, "error.source.type"), "link call");
    assert_eq!(msg.get("_linkSource"), None);

    // La respuesta tardía sale, como en Node-RED, pero ya no completa nada.
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(started.elapsed(), Duration::from_secs(3));
    assert_eq!((sink.as_str(), payload(&msg)), ("salida", variant!(10)));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn repeated_answers_go_out_but_complete_once() {
    let (rt, mut rx) = deploy(library(vec![
        json!({"id": "eco", "type": "link in", "z": "biblioteca", "wires": [["repite"]]}),
        function("repite", "return [[msg, msg, msg]];", "volver"),
        call("call", json!({"links": ["eco"]})),
    ]));
    rt.send("call", Msg::with_payload("eco")).await.unwrap();
    let mut sinks = Vec::new();
    for _ in 0..4 {
        sinks.push(next(&mut rx).await.0);
    }
    assert_eq!(sinks.iter().filter(|s| *s == "salida").count(), 3);
    assert_eq!(sinks.iter().filter(|s| *s == "completados").count(), 1);
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn a_waiting_call_does_not_hold_back_the_next() {
    let (rt, mut rx) = deploy(library(vec![
        json!({"id": "lento", "type": "link in", "z": "biblioteca", "wires": [["espera"]]}),
        json!({"id": "espera", "type": "delay", "z": "biblioteca", "pauseType": "delayv",
            "timeout": "1", "timeoutUnits": "seconds", "wires": [["volver"]]}),
        call("call", json!({"links": ["lento"], "timeout": "30"})),
    ]));
    // La primera tarda 10 s y la última, 1 s: contestan al revés.
    let started = Instant::now();
    for n in (1..=10).rev() {
        let mut msg = Msg::with_payload(n);
        msg.set("delay", n * 1000).unwrap();
        rt.send("call", msg).await.unwrap();
    }
    for n in 1..=10 {
        let (sink, msg) = next(&mut rx).await;
        assert_eq!((sink.as_str(), payload(&msg)), ("salida", variant!(n)));
        assert_eq!(next(&mut rx).await.0, "completados");
    }
    assert_eq!(started.elapsed(), Duration::from_secs(10));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_flood_through_two_calls_to_the_same_flow_does_not_lock_up() {
    // `call` llama a `doble` y su respuesta va a otra llamada a `doble`: con
    // las entradas llenas, cada una depende de que la otra avance.
    const COUNT: i64 = 3000;
    let (rt, mut rx) = deploy(library(vec![
        call("call", json!({"wires": [["otra vez"]]})),
        call("otra vez", json!({})),
    ]));
    let flood = async {
        for n in 0..COUNT {
            rt.send("call", Msg::with_payload(n)).await.unwrap();
        }
    };
    let collect = async {
        let mut expected = 0;
        while expected < COUNT {
            let (sink, msg) = next(&mut rx).await;
            assert_ne!(sink, "errores", "{msg:?}");
            if sink == "salida" {
                assert_eq!(payload(&msg), variant!(expected * 4));
                expected += 1;
            }
        }
    };
    let both = async { tokio::join!(flood, collect) };
    let finished = tokio::time::timeout(Duration::from_secs(25), both).await;
    finished.expect("las llamadas se han bloqueado");
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn a_flood_of_recursive_calls_recovers_by_timeout() {
    // Un flujo que se llama a sí mismo es un bucle, y con las colas llenas se
    // puede atascar: el tiempo máximo lo deshace. Todo mensaje acaba de una
    // forma o de la otra.
    const COUNT: usize = 1500;
    let (rt, mut rx) = deploy(library(vec![
        json!({"id": "baja", "type": "link in", "z": "biblioteca", "wires": [["paso"]]}),
        json!({"id": "paso", "type": "function", "z": "biblioteca", "outputs": 2, "wires": [["volver"], ["de nuevo"]],
            "func": "if (msg.payload === 0) return [msg]; msg.payload--; return [null, msg];"}),
        call(
            "de nuevo",
            json!({"z": "biblioteca", "links": ["baja"], "timeout": "2", "wires": [["volver"]]}),
        ),
        call("call", json!({"links": ["baja"], "timeout": "2"})),
    ]));
    let flood = async {
        for _ in 0..COUNT {
            rt.send("call", Msg::with_payload(3)).await.unwrap();
        }
    };
    let collect = async {
        let mut finished = 0;
        while finished < COUNT {
            let (sink, _) = next(&mut rx).await;
            finished += usize::from(sink == "completados" || sink == "errores");
        }
    };
    tokio::join!(flood, collect);

    // Y, cuando han salido las respuestas tardías, sigue funcionando.
    tokio::time::sleep(Duration::from_secs(3600)).await;
    while rx.try_recv().is_ok() {}
    let (sink, _) = call_with(&rt, &mut rx, Msg::with_payload(3)).await;
    assert_eq!(sink, "salida");
}

#[tokio::test(start_paused = true)]
async fn slow_consumers_hold_the_call_back() {
    let (rt, _rx) = deploy(library(vec![
        json!({"id": "tapón", "type": "stuck", "z": "principal", "wires": []}),
        call("call", json!({"wires": [["tapón"]]})),
    ]));
    let flood = async {
        for n in 0..3000 {
            rt.send("call", Msg::with_payload(n)).await.unwrap();
        }
    };
    let finished = tokio::time::timeout(Duration::from_secs(60), flood).await;
    assert!(finished.is_err(), "aceptó 3000 mensajes sin entregarlos");
    // Y con todo lleno se puede parar.
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn returning_a_message_nobody_called_for_is_ignored() {
    let (rt, mut rx) = deploy(library(vec![call("call", json!({}))]));
    for source in [
        variant!(null),
        variant!([]),
        variant!("raro"),
        variant!([null]),
        variant!([{"id": "x", "node": "no existe"}]),
        variant!([{"id": "x"}]),
    ] {
        let mut msg = Msg::with_payload(1);
        msg.set("_linkSource", source).unwrap();
        rt.send("volver", msg).await.unwrap();
    }
    rt.send("volver", Msg::with_payload(1)).await.unwrap();
    assert_quiet(&mut rx).await;

    // Una pila que no es una pila es un error de quien llama.
    let mut msg = Msg::with_payload(1);
    msg.set("_linkSource", "raro").unwrap();
    let (sink, msg) = call_with(&rt, &mut rx, msg).await;
    assert_eq!(sink, "errores");
    assert!(text(&msg, "error.message").contains("_linkSource"));
}

#[tokio::test(start_paused = true)]
async fn unsupported_config_fails_the_deploy() {
    let error = |node: Value| {
        let result = try_deploy(json!([node])).map(|_| ());
        format!("{:#}", result.unwrap_err())
    };
    assert!(error(json!({"id": "o", "type": "link out", "mode": "otro"})).contains("modo"));
    assert!(error(json!({"id": "c", "type": "link call", "linkType": "otro"})).contains("tipo"));
    for timeout in [
        json!("pronto"),
        json!("-1"),
        json!(-1),
        json!("1e9"),
        json!(true),
    ] {
        let node = json!({"id": "c", "type": "link call", "links": [], "timeout": timeout});
        assert!(error(node).contains("tiempo máximo"), "{timeout}");
    }
    // Lo que guarda el editor en un nodo recién puesto, y las formas antiguas.
    for extra in [
        json!({"links": [], "linkType": "static", "timeout": "30"}),
        json!({"links": "doble"}),
        json!({"timeout": 5}),
        json!({"timeout": ""}),
        json!({"linkType": "dynamic"}),
    ] {
        try_deploy(library(vec![call("call", extra)])).unwrap();
    }
}
