//! Tests del nodo `template`. El comportamiento de referencia es el de
//! `packages/node_modules/@node-red/nodes/core/function/80-template.js`
//! (Node-RED 4.x) y el de mustache.js, la librería que usa.

mod common;

use common::{assert_quiet, deploy, next, try_deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use serde_json::{Value, json};

/// Un nodo template con id `t` (como lo exporta el editor) conectado al sink
/// `out`, y un catch que envía los errores al sink `err`.
fn template_flow(template: &str, extra: Value) -> Value {
    let mut node = json!({"id": "t", "type": "template", "z": "tab", "name": "",
        "field": "payload", "fieldType": "msg", "format": "handlebars", "syntax": "mustache",
        "template": template, "output": "str", "x": 300, "y": 120, "wires": [["out"]]});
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

async fn run(rt: &Runtime, rx: &mut common::Arrivals, msg: Msg) -> Msg {
    rt.send("t", msg).await.unwrap();
    let (sink, msg) = next(rx).await;
    assert_eq!(sink, "out", "{msg}");
    msg
}

async fn render(template: &str, extra: Value, msg: Msg) -> Msg {
    let (rt, mut rx) = deploy(template_flow(template, extra));
    let msg = run(&rt, &mut rx, msg).await;
    assert_quiet(&mut rx).await;
    msg
}

fn payload(msg: &Msg) -> Variant {
    msg.get("payload").cloned().unwrap_or_default()
}

#[tokio::test(start_paused = true)]
async fn fills_mustache_from_the_message() {
    let mut sent = Msg::with_payload("<mundo>");
    sent.set("topic", "saludo").unwrap();
    sent.set("datos", variant!({"n": 3, "t": 21.5})).unwrap();
    let msg = render(
        "{{topic}}: hola {{payload}} / {{{payload}}} / {{datos.n}} y {{datos.t}}{{! nada }}{{falta}}",
        json!({}),
        sent,
    )
    .await;
    assert_eq!(
        payload(&msg),
        variant!("saludo: hola &lt;mundo&gt; / <mundo> / 3 y 21.5")
    );
    assert_eq!(msg.get("topic"), Some(&variant!("saludo")));
}

#[tokio::test(start_paused = true)]
async fn sections_lists_and_inverted() {
    let template = "Lista:\n{{#payload}}\n- {{nombre}} ({{edad}})\n{{/payload}}\n{{^payload}}\nvacía\n{{/payload}}\n";
    let msg = render(
        template,
        json!({}),
        Msg::with_payload(
            variant!([{"nombre": "Ana", "edad": 30}, {"nombre": "Luis", "edad": 41}]),
        ),
    )
    .await;
    assert_eq!(payload(&msg), variant!("Lista:\n- Ana (30)\n- Luis (41)\n"));

    let msg = render(template, json!({}), Msg::with_payload(variant!([]))).await;
    assert_eq!(payload(&msg), variant!("Lista:\nvacía\n"));

    let msg = render(
        "{{#activo}}sí{{/activo}}{{^activo}}no{{/activo}} {{#obj}}{{x}}{{/obj}}",
        json!({}),
        Msg::from_object(
            variant!({"activo": false, "obj": {"x": "dentro"}})
                .as_object()
                .unwrap()
                .clone(),
        ),
    )
    .await;
    assert_eq!(payload(&msg), variant!("no dentro"));
}

#[tokio::test(start_paused = true)]
async fn reads_flow_global_and_env() {
    // Una variable que siempre existe, para no tocar el entorno desde el test.
    let path = std::env::var("PATH").unwrap();
    let (rt, mut rx) = deploy(template_flow(
        "{{flow.color}} {{global.cfg.nombre}} {{flow[default].color}} {{{env.PATH}}} [{{env.NO_EXISTE_XYZ}}] {{#flow.lista}}{{.}};{{/flow.lista}}",
        json!({}),
    ));
    rt.flow_context("tab").set("color", "rojo").unwrap();
    rt.flow_context("tab")
        .set("lista", variant!([1, 2]))
        .unwrap();
    rt.global_context()
        .set("cfg", variant!({"nombre": "ferrored"}))
        .unwrap();
    let msg = run(&rt, &mut rx, Msg::new()).await;
    assert_eq!(
        payload(&msg),
        Variant::from(format!("rojo ferrored rojo {path} [] 1;2;"))
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn plain_syntax_keeps_the_text() {
    let msg = render(
        "{{payload}} tal cual",
        json!({"syntax": "plain", "format": "text"}),
        Msg::with_payload("x"),
    )
    .await;
    assert_eq!(payload(&msg), variant!("{{payload}} tal cual"));
}

#[tokio::test(start_paused = true)]
async fn json_output_parses_the_result() {
    // Las cadenas del mensaje se escapan para caber en un literal JSON.
    let mut sent = Msg::with_payload("línea 1\nlínea 2");
    sent.set("n", 5).unwrap();
    let msg = render(
        r#"{"texto": "{{{payload}}}", "n": {{n}}, "lista": [1, 2]}"#,
        json!({"output": "json", "format": "json"}),
        sent,
    )
    .await;
    assert_eq!(
        payload(&msg),
        variant!({"texto": "línea 1\nlínea 2", "n": 5, "lista": [1, 2]})
    );
}

#[tokio::test(start_paused = true)]
async fn stores_in_other_property_or_context() {
    let msg = render(
        "hola {{payload}}",
        json!({"field": "resultado.texto"}),
        Msg::with_payload("tú"),
    )
    .await;
    assert_eq!(msg.get("resultado.texto"), Some(&variant!("hola tú")));
    assert_eq!(payload(&msg), variant!("tú"));

    let (rt, mut rx) = deploy(template_flow(
        "valor {{payload}}",
        json!({"field": "guardado", "fieldType": "flow"}),
    ));
    let msg = run(&rt, &mut rx, Msg::with_payload(7)).await;
    assert_eq!(payload(&msg), variant!(7));
    assert_eq!(
        rt.flow_context("tab").get("guardado"),
        Some(variant!("valor 7"))
    );

    let (rt, mut rx) = deploy(template_flow(
        "{\"a\": {{payload}}}",
        json!({"field": "#:(default)::cfg.valor", "fieldType": "global", "output": "json"}),
    ));
    run(&rt, &mut rx, Msg::with_payload(1)).await;
    assert_eq!(
        rt.global_context().get("cfg.valor"),
        Some(variant!({"a": 1}))
    );
}

#[tokio::test(start_paused = true)]
async fn template_from_the_message_when_node_has_none() {
    let mut sent = Msg::with_payload("mundo");
    sent.set("template", "hola {{payload}}").unwrap();
    let msg = render("", json!({}), sent.clone()).await;
    assert_eq!(payload(&msg), variant!("hola mundo"));

    // Si el nodo tiene plantilla, msg.template no cuenta.
    let msg = render("fija", json!({}), sent).await;
    assert_eq!(payload(&msg), variant!("fija"));
}

#[tokio::test(start_paused = true)]
async fn bytes_render_as_their_text() {
    let mut sent = Msg::with_payload(Variant::bytes("año".as_bytes().to_vec()));
    sent.set("crudo", Variant::bytes(vec![1, 2, 3])).unwrap();
    let msg = render("{{{payload}}} {{crudo.length}}", json!({}), sent.clone()).await;
    assert_eq!(payload(&msg), variant!("año 3"));

    // Con la sintaxis plain y la plantilla en msg.template, el valor pasa
    // tal cual, aunque sean bytes.
    let raw = Variant::bytes(vec![0, 255, 10]);
    let mut sent = Msg::new();
    sent.set("template", raw.clone()).unwrap();
    let msg = render("", json!({"syntax": "plain"}), sent).await;
    assert_eq!(payload(&msg), raw);
}

#[tokio::test(start_paused = true)]
async fn runtime_errors_reach_catch() {
    // Salida JSON que no es JSON.
    let (rt, mut rx) = deploy(template_flow("{{payload}}", json!({"output": "json"})));
    rt.send("t", Msg::with_payload("no es json")).await.unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "err");
    assert_eq!(payload(&msg), variant!("no es json"));
    let error = msg.get("error.message").and_then(Variant::as_str).unwrap();
    assert!(error.contains("JSON"), "{error}");
    assert_eq!(msg.get("error.source.type"), Some(&variant!("template")));
    assert_quiet(&mut rx).await;

    // Plantilla mal formada en msg.template.
    let (rt, mut rx) = deploy(template_flow("", json!({})));
    let mut sent = Msg::new();
    sent.set("template", "{{#abierta}} sin cerrar").unwrap();
    rt.send("t", sent).await.unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "err");
    let error = msg.get("error.message").and_then(Variant::as_str).unwrap();
    assert!(error.contains("abierta"), "{error}");

    // Almacén de contexto que no existe.
    let (rt, mut rx) = deploy(template_flow("{{flow[otro].x}}", json!({})));
    rt.send("t", Msg::new()).await.unwrap();
    assert_eq!(next(&mut rx).await.0, "err");
}

#[tokio::test(start_paused = true)]
async fn invalid_config_fails_to_deploy() {
    for (template, extra) in [
        ("x", json!({"output": "yaml"})),
        ("x", json!({"output": "xml"})),
        ("x", json!({"syntax": "handlebars"})),
        ("x", json!({"fieldType": "env"})),
        ("x", json!({"field": "a..b"})),
        ("{{#sin}} cerrar", json!({})),
        ("{{abierta", json!({})),
    ] {
        let result = try_deploy(template_flow(template, extra.clone()));
        assert!(result.is_err(), "debería fallar: {template:?} {extra}");
    }
}
