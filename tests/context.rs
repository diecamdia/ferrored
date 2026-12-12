//! Contexto `flow` y `global` compartido entre nodos: change, switch, inject,
//! function y rhai, con varios almacenes y persistencia en fichero.

mod common;

use common::{assert_quiet, deploy, next, registry};
use ferrored::context::{ContextStores, FileStorage, MemoryStorage};
use ferrored::{Flow, Msg, Runtime, variant};
use serde_json::{Value, json};

fn tabs() -> Vec<Value> {
    vec![
        json!({"id": "t1", "type": "tab", "label": "Uno"}),
        json!({"id": "t2", "type": "tab", "label": "Dos"}),
    ]
}

fn sink(id: &str, z: &str) -> Value {
    json!({"id": id, "type": "sink", "z": z, "wires": []})
}

fn deploy_with(nodes: Value, stores: ContextStores) -> (Runtime, common::Arrivals) {
    let (registry, rx) = registry();
    let flow = Flow::from_json(&nodes.to_string()).unwrap();
    (Runtime::start_with_context(&flow, &registry, stores).unwrap(), rx)
}

fn flow(mut nodes: Vec<Value>) -> Value {
    let mut all = tabs();
    all.append(&mut nodes);
    Value::Array(all)
}

#[tokio::test(start_paused = true)]
async fn change_shares_flow_per_tab_and_global_for_all() {
    let (rt, mut rx) = deploy(flow(vec![
        // Pestaña 1: guarda en flow y en global.
        json!({"id": "guarda", "type": "change", "z": "t1", "rules": [
            {"t": "set", "p": "ultimo", "pt": "flow", "to": "payload", "tot": "msg"},
            {"t": "set", "p": "config.nombre", "pt": "global", "to": "ferrored", "tot": "str"},
            {"t": "move", "p": "topic", "pt": "msg", "to": "tema", "tot": "global"}
        ], "wires": [["s1"]]}),
        sink("s1", "t1"),
        // Lectores en las dos pestañas.
        json!({"id": "lee1", "type": "change", "z": "t1", "rules": [
            {"t": "set", "p": "flujo", "pt": "msg", "to": "ultimo", "tot": "flow"},
            {"t": "set", "p": "nombre", "pt": "msg", "to": "config.nombre", "tot": "global"},
            {"t": "set", "p": "tema", "pt": "msg", "to": "tema", "tot": "global"}
        ], "wires": [["s1"]]}),
        json!({"id": "lee2", "type": "change", "z": "t2", "rules": [
            {"t": "set", "p": "flujo", "pt": "msg", "to": "ultimo", "tot": "flow"},
            {"t": "set", "p": "nombre", "pt": "msg", "to": "config.nombre", "tot": "global"}
        ], "wires": [["s2"]]}),
        sink("s2", "t2"),
    ]));

    let mut msg = Msg::with_payload(42);
    msg.set("topic", "sensores").unwrap();
    rt.send("guarda", msg).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("topic"), None, "move lo quita del mensaje");

    rt.send("lee1", Msg::new()).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("flujo"), Some(&variant!(42)));
    assert_eq!(msg.get("nombre"), Some(&variant!("ferrored")));
    assert_eq!(msg.get("tema"), Some(&variant!("sensores")));

    rt.send("lee2", Msg::new()).await.unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "s2");
    assert_eq!(msg.get("flujo"), Some(&variant!(null)), "otra pestaña, otro flow");
    assert_eq!(msg.get("nombre"), Some(&variant!("ferrored")));

    assert_eq!(rt.flow_context("t1").get("ultimo"), Some(variant!(42)));
    assert_eq!(rt.flow_context("t2").get("ultimo"), None);
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn change_deletes_moves_and_replaces_in_context() {
    let (rt, mut rx) = deploy(flow(vec![
        json!({"id": "ch", "type": "change", "z": "t1", "rules": [
            {"t": "delete", "p": "borrame", "pt": "flow"},
            {"t": "move", "p": "origen", "pt": "flow", "to": "destino", "tot": "global"},
            {"t": "change", "p": "texto", "pt": "global", "from": "buscar", "fromt": "msg",
             "to": "OK", "tot": "str"}
        ], "wires": [["s1"]]}),
        sink("s1", "t1"),
    ]));
    let (flow1, global) = (rt.flow_context("t1"), rt.global_context());
    flow1.set("borrame", 1).unwrap();
    flow1.set("origen", variant!({"a": [1, 2]})).unwrap();
    global.set("texto", "esto va bien").unwrap();

    let mut msg = Msg::new();
    msg.set("buscar", "va bien").unwrap();
    rt.send("ch", msg).await.unwrap();
    next(&mut rx).await;

    assert_eq!(flow1.get("borrame"), None);
    assert_eq!(flow1.get("origen"), None);
    assert_eq!(global.get("destino"), Some(variant!({"a": [1, 2]})));
    assert_eq!(global.get("texto"), Some(variant!("esto OK")));
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn switch_and_inject_read_context() {
    let (rt, mut rx) = deploy(flow(vec![
        json!({"id": "in", "type": "inject", "z": "t1",
               "props": [{"p": "payload", "v": "temperatura", "vt": "flow"},
                         {"p": "limite", "v": "#:(default)::limites.max", "vt": "global"}],
               "wires": [["sw"]]}),
        json!({"id": "sw", "type": "switch", "z": "t1", "property": "modo", "propertyType": "flow",
               "rules": [{"t": "eq", "v": "auto", "vt": "str"}, {"t": "else"}],
               "checkall": "false", "outputs": 2, "wires": [["sw2"], ["manual"]]}),
        json!({"id": "sw2", "type": "switch", "z": "t1", "property": "payload", "propertyType": "msg",
               "rules": [{"t": "gt", "v": "limites.max", "vt": "global"}, {"t": "else"}],
               "checkall": "false", "outputs": 2, "wires": [["alto"], ["normal"]]}),
        sink("alto", "t1"),
        sink("normal", "t1"),
        sink("manual", "t1"),
    ]));
    let (flow1, global) = (rt.flow_context("t1"), rt.global_context());
    global.set("limites", variant!({"max": 30})).unwrap();
    flow1.set("modo", "auto").unwrap();

    for (temp, expected) in [(35, "alto"), (20, "normal")] {
        flow1.set("temperatura", temp).unwrap();
        rt.send("in", Msg::new()).await.unwrap();
        let (sink, msg) = next(&mut rx).await;
        assert_eq!(sink, expected);
        assert_eq!(msg.get("payload"), Some(&variant!(temp)));
        assert_eq!(msg.get("limite"), Some(&variant!(30)));
    }

    flow1.set("modo", "manual").unwrap();
    rt.send("in", Msg::new()).await.unwrap();
    assert_eq!(next(&mut rx).await.0, "manual");
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn function_rhai_and_change_share_flow() {
    let stores = ContextStores::default().with("otro", MemoryStorage::default());
    let (rt, mut rx) = deploy_with(flow(vec![
        json!({"id": "js", "type": "function", "z": "t1", "wires": [["s1"]], "func": r#"
            flow.set("cuenta", (flow.get("cuenta") || 0) + 1);
            flow.set(["a", "b"], [1, 2]);
            msg.varios = flow.get(["a", "b"]);
            flow.get("cuenta", (err, valor) => { msg.cb = valor; });
            msg.claves = flow.keys().sort();
            global.set("visto", true, "otro");
            msg.otro = global.get("visto", "otro");
            msg.defecto = global.get("visto");
            try { flow.get("x", "nada"); } catch (e) { msg.error = e.message; }
            return msg;
        "#}),
        json!({"id": "rh", "type": "rhai", "z": "t1", "wires": [["s1"]], "func": r#"
            flow.set("cuenta", flow.get("cuenta") + 10);
            msg.otro = global.get("visto", "otro");
            msg.claves = global.keys("otro");
            msg
        "#}),
        json!({"id": "ch", "type": "change", "z": "t1", "rules": [
            {"t": "set", "p": "payload", "pt": "msg", "to": "cuenta", "tot": "flow"},
            {"t": "set", "p": "otro", "pt": "msg", "to": "#:(otro)::visto", "tot": "global"}
        ], "wires": [["s1"]]}),
        sink("s1", "t1"),
    ]), stores);

    rt.send("js", Msg::new()).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("varios"), Some(&variant!([1, 2])));
    assert_eq!(msg.get("cb"), Some(&variant!(1)));
    assert_eq!(msg.get("claves"), Some(&variant!(["a", "b", "cuenta"])));
    assert_eq!(msg.get("otro"), Some(&variant!(true)));
    assert_eq!(msg.get("defecto"), None, "el almacén predeterminado es otro");
    let error = msg.get("error").and_then(|e| e.as_str()).unwrap_or_default();
    assert!(error.contains("nada"), "{error}");

    rt.send("rh", Msg::new()).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("otro"), Some(&variant!(true)));
    assert_eq!(msg.get("claves"), Some(&variant!(["visto"])));

    rt.send("ch", Msg::new()).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!(11)));
    assert_eq!(msg.get("otro"), Some(&variant!(true)));
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn unknown_store_is_an_error_of_the_message() {
    let (rt, mut rx) = deploy(flow(vec![
        json!({"id": "ch", "type": "change", "z": "t1", "rules": [
            {"t": "set", "p": "#:(file)::x", "pt": "flow", "to": "1", "tot": "num"}
        ], "wires": [["s1"]]}),
        json!({"id": "cat", "type": "catch", "z": "t1", "scope": null, "wires": [["errores"]]}),
        sink("s1", "t1"),
        sink("errores", "t1"),
    ]));
    rt.send("ch", Msg::new()).await.unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "errores");
    let text = msg.get("error.message").and_then(|e| e.as_str()).unwrap_or_default();
    assert!(text.contains("file"), "{text}");
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn file_store_survives_a_restart() {
    let dir = std::env::temp_dir().join(format!("ferrored-test-{}", fastrand::u64(..)));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("contexto.json");
    let stores = || {
        ContextStores::new("memory", MemoryStorage::default())
            .with("file", FileStorage::open(&path).unwrap())
    };
    let nodes = flow(vec![
        json!({"id": "js", "type": "function", "z": "t1", "wires": [["s1"]], "func": r#"
            const n = (flow.get("arranques", "file") || 0) + 1;
            flow.set("arranques", n, "file");
            global.set("volatil", n);
            msg.payload = [n, global.get("volatil")];
            return msg;
        "#}),
        sink("s1", "t1"),
    ]);
    let flow = Flow::from_json(&nodes.to_string()).unwrap();

    for expected in 1..=2 {
        let (registry, mut rx) = registry();
        let rt = Runtime::start_with_context(&flow, &registry, stores()).unwrap();
        rt.send("js", Msg::new()).await.unwrap();
        let (_, msg) = next(&mut rx).await;
        assert_eq!(msg.get("payload"), Some(&variant!([expected, expected])));
        rt.shutdown().await;
    }
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved, json!({"flow:t1": {"arranques": 2}}));
    std::fs::remove_dir_all(&dir).unwrap();
}
