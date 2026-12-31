//! Variables de entorno de la pestaña (`env` del nodo `tab`), que ven los
//! nodos que contiene y los subflujos de dentro.
//!
//! El comportamiento es el de Node-RED 5.0.10 (`runtime/lib/flows/Flow.js` y
//! `flows/util.js`).

mod common;

use common::{assert_quiet, deploy, next, try_deploy};
use ferrored::runtime::NodeFailure;
use ferrored::{Msg, Variant, variant};
use serde_json::{Value, json};

fn function(id: &str, z: &str, func: &str, wires: Value) -> Value {
    json!({"id": id, "type": "function", "z": z, "func": func, "outputs": 1,
        "initialize": "", "finalize": "", "libs": [], "x": 1, "y": 1, "wires": wires})
}

fn tab(id: &str, label: &str, env: Value) -> Value {
    json!({"id": id, "type": "tab", "label": label, "disabled": false, "info": "", "env": env})
}

#[tokio::test(start_paused = true)]
async fn every_type_keeps_its_value_and_each_tab_has_its_own() {
    let names = "['TEXTO', 'N', 'SI', 'NO', 'OBJ', 'BYTES', 'OTRA', 'FUERA', 'CLAVE_API', 'MANO', 'NR_FLOW_NAME', 'NR_FLOW_ID', '$parent.TEXTO', '$parent.PATH']";
    let code = format!("msg.payload = {names}.map((n) => env.get(n) ?? 'nada'); return msg;");
    let mut first = tab(
        "t1",
        "Línea 1",
        json!([
            {"name": "TEXTO", "value": "hola", "type": "str"},
            {"name": "N", "value": "2.5", "type": "num"},
            {"name": "SI", "value": "true", "type": "bool"},
            {"name": "NO", "value": false, "type": "bool"},
            {"name": "OBJ", "value": "{\"a\":[1]}", "type": "json"},
            {"name": "BYTES", "value": "[1,255]", "type": "bin"},
            {"name": "OTRA", "value": "${TEXTO} y ${N}", "type": "env"},
            {"name": "FUERA", "value": "PATH", "type": "env"},
            {"name": "CLAVE_API", "type": "cred"},
            {"name": "MANO", "value": "a mano", "type": "cred"}
        ]),
    );
    first["credentials"] = json!({"CLAVE_API": "s3creta"});
    let (rt, mut rx) = deploy(json!([
        first,
        tab("t2", "Línea 2", json!([{"name": "TEXTO", "value": "adiós", "type": "str"}])),
        function("a", "t1", &code, json!([["out"]])),
        function("b", "t2", &code, json!([["out"]])),
        {"id": "out", "type": "sink", "z": "t1", "wires": []}
    ]));
    let path = std::env::var("PATH").unwrap();

    rt.send("a", Msg::new()).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    let mut expected = variant!([
        "hola", 2.5, true, false, {"a": [1]}, 0, "hola y 2.5", path, "s3creta", "a mano",
        "Línea 1", "t1", "nada", path
    ]);
    expected.as_array_mut().unwrap()[5] = Variant::bytes(vec![1, 255]);
    assert_eq!(msg.get("payload"), Some(&expected));

    rt.send("b", Msg::new()).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    let no = "nada";
    assert_eq!(
        msg.get("payload"),
        Some(&variant!([
            "adiós", no, no, no, no, no, no, no, no, no, "Línea 2", "t2", no, path
        ]))
    );
}

#[tokio::test(start_paused = true)]
async fn every_way_of_reading_them() {
    let mut script = function(
        "fn",
        "t",
        "msg.inicio = context.get('inicio'); return msg;",
        json!([["change"]]),
    );
    script["initialize"] = json!("context.set('inicio', env.get('SI'));");
    script["finalize"] = json!("global.set('fin', env.get('DONDE'));");
    let (rt, mut rx) = deploy(json!([
        tab("t", "T", json!([
            {"name": "SI", "value": "true", "type": "bool"},
            {"name": "DONDE", "value": "payload.x", "type": "str"}])),
        script,
        {"id": "change", "type": "change", "z": "t", "rules": [
            {"t": "set", "p": "${DONDE}", "pt": "msg", "to": "SI", "tot": "env"},
            {"t": "set", "p": "texto", "pt": "msg", "to": "a ${DONDE} b", "tot": "env"}], "wires": [["tpl"]]},
        {"id": "tpl", "type": "template", "z": "t", "field": "plantilla", "fieldType": "msg", "format": "handlebars",
         "syntax": "mustache", "template": "{{env.DONDE}}", "output": "str", "wires": [["rhai"]]},
        {"id": "rhai", "type": "rhai", "z": "t", "func": "msg.rhai = env.get(\"DONDE\"); msg", "outputs": 1, "wires": [["out"]]},
        {"id": "out", "type": "sink", "z": "t", "wires": []}
    ]));
    let global = rt.global_context();
    rt.send("fn", Msg::with_payload(variant!({"x": 0})))
        .await
        .unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("inicio"), Some(&variant!(true)));
    assert_eq!(msg.get("payload.x"), Some(&variant!(true)));
    assert_eq!(msg.get("texto"), Some(&variant!("a payload.x b")));
    assert_eq!(msg.get("plantilla"), Some(&variant!("payload.x")));
    assert_eq!(msg.get("rhai"), Some(&variant!("payload.x")));
    rt.shutdown().await;
    assert_eq!(global.get("fin"), Some(variant!("payload.x")));
}

/// Orden: subflujo, pestaña, proceso.
#[tokio::test(start_paused = true)]
async fn subflows_see_the_variables_of_their_tab() {
    let names =
        "['A', '$parent.A', 'B', 'DESDE', 'NR_FLOW_NAME', 'NR_SUBFLOW_NAME', '$parent.$parent.A']";
    let code = format!(
        "msg.payload = {names}.map((n) => env.get(n) ?? 'nada'); flow.set('x', 1); return msg;"
    );
    let (rt, mut rx) = deploy(json!([
        tab("t", "Pestaña", json!([
            {"name": "A", "value": "pestaña", "type": "str"},
            {"name": "B", "value": "b", "type": "str"}])),
        {"id": "sub", "type": "subflow", "name": "S", "in": [{"wires": [{"id": "f"}]}],
         "out": [{"wires": [{"id": "f", "port": 0}]}],
         "env": [{"name": "A", "value": "subflujo", "type": "str"}, {"name": "DESDE", "value": "A", "type": "env"}]},
        function("f", "sub", &code, json!([[]])),
        {"id": "i", "type": "subflow:sub", "z": "t", "name": "inst", "wires": [["ctx"]],
         "env": [{"name": "DESDE", "value": "B", "type": "env"}]},
        function("ctx", "t", "msg.x = flow.get('x') ?? 'propio'; return msg;", json!([["out"]])),
        {"id": "out", "type": "sink", "z": "t", "wires": []}
    ]));
    rt.send("i", Msg::new()).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(
        msg.get("payload"),
        Some(&variant!([
            "subflujo", "pestaña", "b", "b", "Pestaña", "inst", "nada"
        ]))
    );
    assert_eq!(msg.get("x"), Some(&variant!("propio")));
}

#[tokio::test(start_paused = true)]
async fn a_credential_without_value_comes_from_the_process() {
    let mut flows = json!([
        tab("t", "T", json!([{"name": "PATH", "value": "", "type": "cred"}, {"name": "NO_EXISTE_FERRORED", "type": "cred"}])),
        function("a", "t", "msg.payload = [env.get('PATH'), env.get('NO_EXISTE_FERRORED') === undefined]; return msg;",
            json!([["out"]])),
        {"id": "out", "type": "sink", "z": "t", "wires": []}
    ]);
    flows[0]["credentials"] = json!({"PATH": " "});
    let (rt, mut rx) = deploy(flows);
    rt.send("a", Msg::new()).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    let path = std::env::var("PATH").unwrap();
    assert_eq!(msg.get("payload"), Some(&variant!([path, true])));
    assert_quiet(&mut rx).await;
}

#[tokio::test]
async fn bad_variables_fail_naming_the_tab() {
    for (kind, value, expected) in [
        ("jsonata", "$now()", "no está soportado"),
        ("flow", "x", "no está soportado"),
        ("ui-group", "x", "no está soportado"),
        ("num", "doce", "no es un número"),
        ("json", "{", "JSON no válido"),
    ] {
        let mut flows = json!([
            tab("t9", "Envasado", json!([{"name": "RARA", "value": value, "type": kind}])),
            {"id": "out", "type": "sink", "z": "t9", "wires": []}
        ]);
        let error = try_deploy(flows.clone()).err().expect("debería fallar");
        let node = error.downcast_ref::<NodeFailure>().map(|f| f.id.clone());
        assert_eq!(node.as_deref(), Some("t9"));
        let text = format!("{error:#}");
        for part in ["Envasado", "RARA", expected] {
            assert!(text.contains(part), "falta «{part}» en: {text}");
        }
        // Una pestaña deshabilitada no se mira.
        flows[0]["disabled"] = json!(true);
        assert!(try_deploy(flows).is_ok());
    }
}
