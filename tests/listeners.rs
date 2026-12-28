//! Tests de `catch`, `status`, `complete` y de la parada ordenada.

mod common;

use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use common::{assert_quiet, deploy, next, registry, try_deploy};
use ferrored::{Flow, Msg, Node, NodeContext, Runtime, Variant, variant};
use serde_json::{Value, json};
use tokio::time::Instant;

/// Un `change` que falla si el payload no es un objeto (no se le puede colgar
/// una propiedad a un texto) y, si lo es, lo marca y lo deja pasar.
fn fragile(id: &str, extra: Value) -> Value {
    let mut node = json!({"id": id, "type": "change", "z": "t", "name": format!("frágil {id}"),
        "rules": [{"t": "set", "p": "payload.visto", "pt": "msg", "to": "true", "tot": "bool"}],
        "wires": [["ok"]]});
    node.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    node
}

fn listener(kind: &str, id: &str, sink: &str, extra: Value) -> Value {
    let mut node = json!({"id": id, "type": kind, "z": "t", "wires": [[sink]]});
    node.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    node
}

fn sink(id: &str) -> Value {
    json!({"id": id, "type": "sink", "wires": []})
}

#[tokio::test(start_paused = true)]
async fn catch_receives_the_message_and_the_error() {
    let (rt, mut rx) = deploy(json!([
        {"id": "t", "type": "tab"}, {"id": "otra", "type": "tab"},
        fragile("a", json!({})),
        listener("catch", "c", "capturado", json!({"scope": null})),
        listener("catch", "lejos", "en otra pestaña", json!({"z": "otra"})),
        sink("ok"), sink("capturado"), sink("en otra pestaña")
    ]));

    let sent = Msg::with_payload("un texto");
    rt.send("a", sent.clone()).await.unwrap();
    let (at, msg) = next(&mut rx).await;
    assert_eq!(at, "capturado");
    assert_eq!(msg.get("payload"), Some(&variant!("un texto")));
    assert_eq!(msg.get("_msgid"), sent.get("_msgid"));
    assert_eq!(
        msg.get("error.source"),
        Some(&variant!({"id": "a", "type": "change", "name": "frágil a", "count": 1}))
    );
    let text = msg.get("error.message").and_then(Variant::as_str).unwrap();
    assert!(text.contains("payload.visto"), "{text}");

    // Sin error, el mensaje sigue su camino y el catch no se entera.
    rt.send("a", Msg::with_payload(json!({}))).await.unwrap();
    let (at, msg) = next(&mut rx).await;
    assert_eq!((at.as_str(), msg.get("payload")), ("ok", Some(&variant!({"visto": true}))));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn catch_scopes_selected_nodes_groups_and_uncaught() {
    let (rt, mut rx) = deploy(json!([
        {"id": "t", "type": "tab"},
        {"id": "g1", "type": "group", "z": "t"},
        {"id": "g2", "type": "group", "z": "t", "g": "g1"},
        fragile("elegido", json!({})),
        fragile("anidado", json!({"g": "g2"})),
        fragile("suelto", json!({})),
        listener("catch", "c-lista", "por lista", json!({"scope": ["elegido"]})),
        listener("catch", "c-grupo", "por grupo", json!({"scope": "group", "g": "g1"})),
        listener("catch", "c-resto", "sin capturar", json!({"scope": null, "uncaught": true})),
        sink("ok"), sink("por lista"), sink("por grupo"), sink("sin capturar")
    ]));

    for (node, expected) in [("elegido", "por lista"), ("anidado", "por grupo"), ("suelto", "sin capturar")] {
        rt.send(node, Msg::with_payload("falla")).await.unwrap();
        let (at, msg) = next(&mut rx).await;
        assert_eq!(at, expected, "error de «{node}»");
        assert_eq!(msg.get("error.source.id"), Some(&variant!(node)));
        // Nadie más lo recibe: el de «sin capturar» solo actúa si no hubo otro.
        assert_quiet(&mut rx).await;
    }
}

#[tokio::test(start_paused = true)]
async fn catch_loops_are_cut_and_old_errors_kept() {
    // El catch devuelve el mensaje al nodo que falla: un bucle.
    let (rt, mut rx) = deploy(json!([
        {"id": "t", "type": "tab"},
        {"id": "fn", "type": "function", "z": "t", "func": "throw new Error('siempre');", "wires": [[]]},
        {"id": "c", "type": "catch", "z": "t", "scope": null, "wires": [["veces", "fn"]]},
        sink("veces")
    ]));

    let mut sent = Msg::with_payload(1);
    sent.set("error", json!("uno anterior")).unwrap();
    rt.send("fn", sent).await.unwrap();

    let (_, first) = next(&mut rx).await;
    assert_eq!(first.get("_error"), Some(&variant!("uno anterior")));
    assert_eq!(first.get("error.message"), Some(&variant!("Error: siempre (línea 1)")));
    assert_eq!(first.get("error.source.count"), Some(&variant!(1)));
    for count in 2..=9 {
        let (_, msg) = next(&mut rx).await;
        assert_eq!(msg.get("error.source.count"), Some(&variant!(count)));
    }
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn function_reports_errors_and_status() {
    let (rt, mut rx) = deploy(json!([
        {"id": "t", "type": "tab"},
        {"id": "fn", "type": "function", "z": "t", "name": "mi fn", "wires": [[]], "func": "
            switch (msg.payload) {
                case 'con mensaje': node.error('fallo avisado', msg); break;
                case 'sin mensaje': node.error('solo al log'); break;
                case 'estado':
                    node.status({fill: 'green', shape: 'dot', text: 7});
                    node.status('texto suelto');
                    node.status({});
                    break;
            }
            return null;"},
        listener("catch", "c", "errores", json!({})),
        listener("status", "s", "estados", json!({"scope": ["fn"]})),
        listener("status", "s2", "estados ajenos", json!({"scope": ["otro"]})),
        sink("errores"), sink("estados"), sink("estados ajenos")
    ]));

    rt.send("fn", Msg::with_payload("sin mensaje")).await.unwrap();
    rt.send("fn", Msg::with_payload("con mensaje")).await.unwrap();
    let (at, msg) = next(&mut rx).await;
    assert_eq!(at, "errores");
    assert_eq!(msg.get("payload"), Some(&variant!("con mensaje")));
    assert_eq!(msg.get("error.message"), Some(&variant!("fallo avisado")));
    assert_eq!(msg.get("error.source.type"), Some(&variant!("function")));

    rt.send("fn", Msg::with_payload("estado")).await.unwrap();
    let source = json!({"id": "fn", "type": "function", "name": "mi fn"});
    for expected in [
        json!({"fill": "green", "shape": "dot", "text": "7", "source": source}),
        json!({"text": "texto suelto", "source": source}),
        json!({"source": source}),
    ] {
        let (at, msg) = next(&mut rx).await;
        assert_eq!(at, "estados");
        assert_eq!(msg.get("status"), Some(&Variant::from(expected)));
    }
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn complete_fires_after_a_message_is_handled() {
    let (rt, mut rx) = deploy(json!([
        {"id": "t", "type": "tab"},
        fragile("a", json!({})),
        fragile("b", json!({})),
        listener("complete", "fin", "terminados", json!({"scope": ["a"]})),
        listener("complete", "vacío", "terminados", json!({})),
        sink("ok"), sink("terminados")
    ]));

    rt.send("a", Msg::with_payload(json!({"n": 1}))).await.unwrap();
    let mut got = [next(&mut rx).await, next(&mut rx).await];
    got.sort_by_key(|(at, _)| at.clone());
    assert_eq!(got[0].0, "ok");
    assert_eq!(got[0].1.get("payload"), Some(&variant!({"n": 1, "visto": true})));
    // El complete recibe el mensaje tal como entró al nodo.
    assert_eq!(got[1].0, "terminados");
    assert_eq!(got[1].1.get("payload"), Some(&variant!({"n": 1})));

    // Ni los errores ni los nodos fuera de su lista cuentan como terminados.
    rt.send("a", Msg::with_payload("falla")).await.unwrap();
    rt.send("b", Msg::with_payload(json!({}))).await.unwrap();
    assert_eq!(next(&mut rx).await.0, "ok");
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn complete_says_which_node_finished() {
    let (rt, mut rx) = deploy(json!([
        {"id": "t", "type": "tab"},
        fragile("a", json!({})),
        {"id": "sin nombre", "type": "function", "z": "t", "func": "return null;", "wires": [[]]},
        listener("complete", "f1", "todos", json!({"scope": ["a", "sin nombre"]})),
        listener("complete", "f2", "solo a", json!({"scope": ["a"]})),
        sink("ok"), sink("todos"), sink("solo a")
    ]));
    let from_a = variant!({"source": {"id": "a", "type": "change", "name": "frágil a"}});

    // Con y sin un `msg.complete` anterior: por el cable sigue el que hubiera.
    for previous in [None, Some(variant!(true)), Some(variant!({"source": {"id": "otro"}, "x": 1}))] {
        let mut sent = Msg::with_payload(json!({"n": 1}));
        if let Some(previous) = &previous {
            sent.set("complete", previous.clone()).unwrap();
        }
        rt.send("a", sent.clone()).await.unwrap();
        let mut got = [next(&mut rx).await, next(&mut rx).await, next(&mut rx).await];
        got.sort_by_key(|(at, _)| at.clone());
        assert_eq!(got.each_ref().map(|(at, _)| at.as_str()), ["ok", "solo a", "todos"]);
        assert_eq!(got[0].1.get("complete"), previous.as_ref());
        for (_, msg) in &got[1..] {
            assert_eq!(msg.get("complete"), Some(&from_a));
            assert_eq!(msg.get("payload"), Some(&variant!({"n": 1})));
            assert_eq!(msg.get("_msgid"), sent.get("_msgid"));
        }
    }

    rt.send("sin nombre", Msg::with_payload(1)).await.unwrap();
    let (at, msg) = next(&mut rx).await;
    assert_eq!(at, "todos");
    let source = variant!({"id": "sin nombre", "type": "function", "name": ""});
    assert_eq!(msg.get("complete.source"), Some(&source));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn complete_after_a_link_call_names_the_call() {
    let (rt, mut rx) = deploy(json!([
        {"id": "t", "type": "tab"},
        {"id": "llama", "type": "link call", "z": "t", "name": "mi llamada", "links": ["entra"],
         "linkType": "static", "timeout": "30", "wires": [["ok"]]},
        {"id": "entra", "type": "link in", "z": "t", "links": [], "wires": [["fn"]]},
        {"id": "fn", "type": "function", "z": "t", "func": "msg.complete = 'del flujo'; return msg;", "wires": [["sale"]]},
        {"id": "sale", "type": "link out", "z": "t", "mode": "return", "links": [], "wires": []},
        listener("complete", "f", "terminados", json!({"scope": ["llama"]})),
        sink("ok"), sink("terminados")
    ]));
    rt.send("llama", Msg::with_payload(1)).await.unwrap();
    let mut got = [next(&mut rx).await, next(&mut rx).await];
    got.sort_by_key(|(at, _)| at.clone());
    assert_eq!(got.each_ref().map(|(at, _)| at.as_str()), ["ok", "terminados"]);
    assert_eq!(got[0].1.get("complete"), Some(&variant!("del flujo")));
    assert_eq!(
        got[1].1.get("complete"),
        Some(&variant!({"source": {"id": "llama", "type": "link call", "name": "mi llamada"}}))
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn invalid_scope_fails_the_deploy() {
    let error = try_deploy(json!([listener("catch", "c", "x", json!({"name": "mi catch", "scope": 5}))]))
        .map(|_| ())
        .unwrap_err();
    let error = format!("{error:#}");
    assert!(error.contains("mi catch") && error.contains("ámbito"), "{error}");
}

fn with_stop_code() -> Value {
    json!([
        {"id": "fn", "type": "function", "wires": [["ok"]],
         "func": "context.set('ultimo', msg.payload); return msg;",
         "finalize": "await new Promise((r) => setTimeout(r, 500));\nglobal.set('despedida', 'último: ' + context.get('ultimo'));"},
        sink("ok")
    ])
}

#[tokio::test(start_paused = true)]
async fn shutdown_runs_the_stop_code() {
    let (rt, mut rx) = deploy(with_stop_code());
    rt.send("fn", Msg::with_payload(7)).await.unwrap();
    next(&mut rx).await;

    let global = rt.global_context();
    assert_eq!(global.get("despedida"), None);
    let started = Instant::now();
    rt.shutdown().await;
    assert_eq!(global.get("despedida"), Some(variant!("último: 7")));
    assert_eq!(started.elapsed(), Duration::from_millis(500));
}

#[tokio::test(start_paused = true)]
async fn dropping_the_runtime_skips_the_stop_code() {
    let (rt, mut rx) = deploy(with_stop_code());
    rt.send("fn", Msg::with_payload(7)).await.unwrap();
    next(&mut rx).await;

    let global = rt.global_context();
    drop(rt);
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(global.get("despedida"), None);
}

/// Nodo cuya parada no termina nunca.
struct Hangs;

#[async_trait]
impl Node for Hangs {
    async fn on_msg(&mut self, _msg: Msg, _ctx: &NodeContext) -> Result<()> {
        Ok(())
    }

    async fn stop(&mut self, _ctx: &NodeContext) -> Result<()> {
        std::future::pending().await
    }
}

#[tokio::test(start_paused = true)]
async fn a_node_that_never_stops_does_not_block_shutdown() {
    let (mut registry, _rx) = registry();
    registry.register("cuelga", |_| Ok(Box::new(Hangs) as Box<dyn Node>));
    let flow = Flow::from_json(&json!([{"id": "x", "type": "cuelga"}]).to_string()).unwrap();
    let rt = Runtime::start(&flow, &registry).unwrap();

    let started = Instant::now();
    rt.shutdown().await;
    assert_eq!(started.elapsed(), Duration::from_secs(10));
}
