//! Subflujos: instancias, variables, contexto propio, errores y estados.
//!
//! El comportamiento es el de Node-RED 5.0.10 (`runtime/lib/flows/Subflow.js`);
//! algunos casos son los de `test/unit/@node-red/runtime/lib/flows/Subflow_spec.js`.

mod common;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use common::{Arrivals, assert_quiet, deploy, next, registry, try_deploy};
use ferrored::context::ContextStores;
use ferrored::runtime::NodeFailure;
use ferrored::{Events, Flow, Msg, Runtime, Variant, variant};
use serde_json::{Value, json};

/// Los nodos de un flujo con una plantilla `sub`, que tiene una entrada hacia
/// `first` y una salida por cada elemento de `outputs`.
fn template(first: &str, outputs: Value, extra: Value) -> Value {
    let mut def = json!({
        "id": "sub", "type": "subflow", "name": "Plantilla", "info": "",
        "in": [{"x": 50, "y": 30, "wires": [{"id": first}]}],
        "out": outputs,
    });
    for (key, value) in extra.as_object().unwrap() {
        def[key] = value.clone();
    }
    def
}

fn flow(parts: &[Value]) -> Value {
    let mut all = Vec::new();
    for part in parts {
        match part {
            Value::Array(nodes) => all.extend(nodes.iter().cloned()),
            node => all.push(node.clone()),
        }
    }
    Value::Array(all)
}

fn output(id: &str, port: u64) -> Value {
    json!({"x": 300, "y": 30, "wires": [{"id": id, "port": port}]})
}

async fn send(rt: &Runtime, id: &str, payload: impl Into<Variant>) {
    rt.send(id, Msg::with_payload(payload.into()))
        .await
        .unwrap();
}

async fn payload(rx: &mut Arrivals) -> (String, Variant) {
    let (id, msg) = next(rx).await;
    (id, msg.get("payload").cloned().unwrap_or(Variant::Null))
}

fn function(id: &str, z: &str, func: &str, wires: Value) -> Value {
    json!({"id": id, "type": "function", "z": z, "func": func, "outputs": 1,
        "initialize": "", "finalize": "", "libs": [], "x": 1, "y": 1, "wires": wires})
}

#[tokio::test(start_paused = true)]
async fn instances_have_their_own_nodes_and_outputs() {
    let flow = flow(&[
        template(
            "sw",
            json!([output("sw", 0), output("fn", 0)]),
            json!({"env": []}),
        ),
        json!([
            {"id": "sw", "type": "switch", "z": "sub", "property": "payload", "propertyType": "msg",
             "rules": [{"t": "lt", "v": "0", "vt": "num"}, {"t": "else"}], "checkall": "false",
             "outputs": 2, "x": 1, "y": 1, "wires": [[], ["j"]]},
            {"id": "j", "type": "junction", "z": "sub", "x": 1, "y": 1, "wires": [["fn"]]},
        ]),
        function(
            "fn",
            "sub",
            "const n = (context.get('n') || 0) + 1; context.set('n', n);\nmsg.payload = `${node.id}:${n}`; return msg;",
            json!([[]]),
        ),
        json!([
            {"id": "tab", "type": "tab", "label": "Flujo 1"},
            {"id": "a", "type": "subflow:sub", "z": "tab", "name": "", "x": 1, "y": 1, "wires": [["neg"], ["pos"]]},
            {"id": "b", "type": "subflow:sub", "z": "tab", "name": "", "x": 1, "y": 1, "wires": [[], ["pos"]]},
            {"id": "neg", "type": "sink", "z": "tab", "wires": []},
            {"id": "pos", "type": "sink", "z": "tab", "wires": []},
        ]),
    ]);
    let (rt, mut rx) = deploy(flow);
    send(&rt, "a", -1).await;
    assert_eq!(payload(&mut rx).await, ("neg".into(), variant!(-1)));
    for expected in ["a-fn:1", "a-fn:2"] {
        send(&rt, "a", 1).await;
        assert_eq!(payload(&mut rx).await, ("pos".into(), variant!(expected)));
    }
    // La otra instancia tiene su propia función, que empieza de cero.
    send(&rt, "b", 1).await;
    assert_eq!(payload(&mut rx).await, ("pos".into(), variant!("b-fn:1")));
    // Su salida 1 no va a ningún sitio.
    send(&rt, "b", -1).await;
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn the_input_can_go_straight_to_an_output_and_bytes_survive() {
    let mut def = template("sub", json!([output("sub", 0)]), json!({}));
    def["in"][0]["wires"] = json!([]);
    let (rt, mut rx) = deploy(json!([
        def,
        {"id": "a", "type": "subflow:sub", "z": "t", "wires": [["out"]]},
        {"id": "out", "type": "sink", "z": "t", "wires": []},
    ]));
    let bytes = Variant::bytes(vec![0, 255, 7]);
    send(&rt, "a", bytes.clone()).await;
    assert_eq!(payload(&mut rx).await.1, bytes);
}

#[tokio::test(start_paused = true)]
async fn a_subflow_without_input_runs_by_itself() {
    let (_rt, mut rx) = deploy(json!([
        {"id": "sub", "type": "subflow", "name": "S", "in": [], "out": [output("i", 0)],
         "env": [{"name": "QUIEN", "type": "str", "value": "nadie"}]},
        {"id": "i", "type": "inject", "z": "sub", "once": true, "onceDelay": 0.1, "repeat": "", "crontab": "",
         "props": [{"p": "payload"}], "payload": "QUIEN", "payloadType": "env", "x": 1, "y": 1, "wires": [[]]},
        {"id": "a", "type": "subflow:sub", "z": "t", "wires": [["out"]],
         "env": [{"name": "QUIEN", "type": "str", "value": "ana"}]},
        {"id": "b", "type": "subflow:sub", "z": "t", "wires": [["out"]]},
        {"id": "out", "type": "sink", "z": "t", "wires": []},
    ]));
    let got = HashSet::from([
        payload(&mut rx).await.1.to_string(),
        payload(&mut rx).await.1.to_string(),
    ]);
    assert_eq!(
        got,
        HashSet::from(["\"ana\"".to_string(), "\"nadie\"".to_string()])
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn variables_keep_their_types_and_can_be_overridden() {
    let env = json!([
        {"name": "TEXTO", "type": "str", "value": "de fábrica"},
        {"name": "NUM", "type": "num", "value": "5"},
        {"name": "SI", "type": "bool", "value": "true"},
        {"name": "OBJ", "type": "json", "value": "{\"a\":[1,2]}"},
        {"name": "CONF", "type": "conf-type", "value": "c1", "ui": {"type": "conf-types"}},
        {"name": "COPIA", "type": "env", "value": "NUM"},
        {"name": "MEZCLA", "type": "env", "value": "n=${NUM} t=${TEXTO}"},
    ]);
    let code = "msg.payload = [flow.get('inicio'), env.get('TEXTO'), env.get('NUM'), env.get('SI'), env.get('OBJ').a[1], \
        env.get('CONF'), env.get('COPIA'), env.get('MEZCLA'), env.get('NADA') === undefined]; return msg;";
    let mut f = function("f", "sub", code, json!([[]]));
    f["initialize"] = json!("flow.set('inicio', env.get('NUM') * 2);");
    let (rt, mut rx) = deploy(flow(&[
        template("f", json!([output("f", 0)]), json!({"env": env})),
        f,
        json!([
            {"id": "a", "type": "subflow:sub", "z": "t", "env": [], "wires": [["out"]]},
            {"id": "b", "type": "subflow:sub", "z": "t", "wires": [["out"]], "env": [
                {"name": "NUM", "type": "num", "value": 7}, {"name": "SI", "type": "bool", "value": "false"},
                {"name": "TEXTO", "type": "str", "value": "otro"}, {"name": "CONF", "type": "conf-type", "value": "c2"}]},
            {"id": "out", "type": "sink", "z": "t", "wires": []},
        ]),
    ]));
    send(&rt, "a", 0).await;
    assert_eq!(
        payload(&mut rx).await.1,
        variant!([
            10,
            "de fábrica",
            5,
            true,
            2,
            "c1",
            5,
            "n=5 t=de fábrica",
            true
        ])
    );
    send(&rt, "b", 0).await;
    assert_eq!(
        payload(&mut rx).await.1,
        variant!([14, "otro", 7, false, 2, "c2", 7, "n=7 t=otro", true])
    );
}

#[tokio::test(start_paused = true)]
async fn variables_reach_every_way_of_reading_them() {
    let (rt, mut rx) = deploy(flow(&[
        template(
            "c",
            json!([output("r", 0)]),
            json!({"env": [{"name": "V", "type": "num", "value": "3"}, {"name": "P", "type": "str", "value": "payload.x"}]}),
        ),
        json!([
            // El tipo `env` y `${P}` como campo entero, también dentro de las reglas.
            {"id": "c", "type": "change", "z": "sub", "rules": [
                {"t": "set", "p": "${P}", "pt": "msg", "to": "V", "tot": "env"}], "wires": [["tpl"]]},
            {"id": "tpl", "type": "template", "z": "sub", "field": "plantilla", "fieldType": "msg", "format": "handlebars",
             "syntax": "mustache", "template": "v={{env.V}}", "output": "str", "wires": [["r"]]},
            {"id": "r", "type": "rhai", "z": "sub", "func": "msg.rhai = env.get(\"V\") + 1; msg", "outputs": 1, "wires": [[]]},
            {"id": "a", "type": "subflow:sub", "z": "t", "wires": [["out"]]},
            {"id": "out", "type": "sink", "z": "t", "wires": []},
        ]),
    ]));
    send(&rt, "a", variant!({"x": 0})).await;
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload.x"), Some(&variant!(3)));
    assert_eq!(msg.get("plantilla"), Some(&variant!("v=3")));
    assert_eq!(msg.get("rhai"), Some(&variant!(4)));
}

#[tokio::test(start_paused = true)]
async fn process_variables_fill_whole_fields_outside_subflows_too() {
    // PATH existe siempre; NO_EXISTE_FERRORED, no: el campo se queda como está.
    let (rt, mut rx) = deploy(json!([
        {"id": "c", "type": "change", "z": "t", "rules": [
            {"t": "set", "p": "a", "pt": "msg", "to": "${PATH}", "tot": "str"},
            {"t": "set", "p": "b", "pt": "msg", "to": "${NO_EXISTE_FERRORED}", "tot": "str"},
            {"t": "set", "p": "c", "pt": "msg", "to": "x ${PATH}", "tot": "str"}], "wires": [["out"]]},
        {"id": "out", "type": "sink", "z": "t", "wires": []},
    ]));
    send(&rt, "c", 0).await;
    let (_, msg) = next(&mut rx).await;
    let path = std::env::var("PATH").unwrap();
    assert_eq!(msg.get("a"), Some(&variant!(path)));
    assert_eq!(msg.get("b"), Some(&variant!("${NO_EXISTE_FERRORED}")));
    assert_eq!(msg.get("c"), Some(&variant!("x ${PATH}")));
}

/// Una plantilla `outer` que contiene una instancia (`in1`) de `sub`.
fn nested(code: &str, outer_env: Value, inner_env: Value) -> Value {
    flow(&[
        template(
            "f",
            json!([output("f", 0)]),
            json!({"env": [{"name": "V", "type": "str", "value": "dentro"}]}),
        ),
        function("f", "sub", code, json!([[]])),
        json!([
            {"id": "outer", "type": "subflow", "name": "Fuera", "in": [{"wires": [{"id": "in1"}]}],
             "out": [output("in1", 0)], "env": outer_env},
            {"id": "in1", "type": "subflow:sub", "z": "outer", "name": "interior", "env": inner_env, "x": 1, "y": 1, "wires": [[]]},
            {"id": "tab", "type": "tab", "label": "T"},
            {"id": "a", "type": "subflow:outer", "z": "tab", "name": "exterior", "x": 1, "y": 1, "wires": [["out"]]},
            {"id": "out", "type": "sink", "z": "tab", "wires": []},
        ]),
    ])
}

#[tokio::test(start_paused = true)]
async fn nested_subflows_see_the_outer_variables() {
    let code = "msg.payload = [env.get('V'), env.get('$parent.V'), env.get('W'), env.get('G'), \
        env.get('NR_SUBFLOW_NAME'), env.get('NR_SUBFLOW_ID'), env.get('NR_SUBFLOW_PATH'), \
        env.get('$parent.NR_SUBFLOW_NAME')]; return msg;";
    let (rt, mut rx) = deploy(nested(
        code,
        json!([{"name": "V", "type": "str", "value": "fuera"}, {"name": "W", "type": "num", "value": "1"},
               {"name": "grupo", "type": "ui-group", "value": "g7"}]),
        // `W` se nombra a sí misma: es la de fuera. `G` recibe el nodo de configuración de fuera.
        json!([{"name": "W", "type": "env", "value": "W"}, {"name": "G", "type": "conf-type", "value": "${grupo}"}]),
    ));
    send(&rt, "a", 0).await;
    assert_eq!(
        payload(&mut rx).await.1,
        variant!([
            "dentro",
            "fuera",
            1,
            "g7",
            "interior",
            "a-in1",
            "tab/a/in1",
            "exterior"
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn each_instance_has_its_flow_context_and_reaches_the_parent() {
    let code = "const n = (flow.get('n') || 0) + 1; flow.set('n', n);\n\
        flow.set('$parent.n', (flow.get('$parent.n') || 0) + 10);\n\
        flow.set('$parent.$parent.hondo', n);\n\
        msg.payload = [n, flow.get('$parent.n'), flow.get('$parent.$parent.$parent.nada') === undefined]; return msg;";
    let (rt, mut rx) = deploy(nested(code, json!([]), json!([])));
    for expected in [variant!([1, 10, true]), variant!([2, 20, true])] {
        send(&rt, "a", 0).await;
        assert_eq!(payload(&mut rx).await.1, expected);
    }
    assert_eq!(rt.flow_context("a-in1").get("n"), Some(variant!(2)));
    assert_eq!(rt.flow_context("a").get("n"), Some(variant!(20)));
    assert_eq!(rt.flow_context("tab").get("hondo"), Some(variant!(2)));
    // En una pestaña no hay contexto de fuera.
    assert_eq!(rt.flow_context("tab").get("$parent.n"), None);
}

#[tokio::test(start_paused = true)]
async fn change_and_switch_use_the_parent_context() {
    let (rt, mut rx) = deploy(flow(&[
        template("c", json!([output("s", 0)]), json!({})),
        json!([
            {"id": "c", "type": "change", "z": "sub", "rules": [
                {"t": "set", "p": "$parent.visto", "pt": "flow", "to": "payload", "tot": "msg"},
                {"t": "set", "p": "limite", "pt": "msg", "to": "$parent.limite", "tot": "flow"}], "wires": [["s"]]},
            {"id": "s", "type": "switch", "z": "sub", "property": "payload", "propertyType": "msg", "checkall": "true",
             "rules": [{"t": "gt", "v": "$parent.limite", "vt": "flow"}], "outputs": 1, "wires": [[]]},
            {"id": "a", "type": "subflow:sub", "z": "tab", "wires": [["out"]]},
            {"id": "out", "type": "sink", "z": "tab", "wires": []},
        ]),
    ]));
    rt.flow_context("tab").set("limite", 5).unwrap();
    send(&rt, "a", 3).await;
    send(&rt, "a", 8).await;
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!(8)));
    assert_eq!(msg.get("limite"), Some(&variant!(5)));
    assert_eq!(rt.flow_context("tab").get("visto"), Some(variant!(8)));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn links_stay_inside_each_instance() {
    let (rt, mut rx) = deploy(flow(&[
        template("lo", json!([output("li", 0), output("lc", 0)]), json!({})),
        json!([
            {"id": "lo", "type": "link out", "z": "sub", "mode": "link", "links": ["li", "li2"], "x": 1, "y": 1, "wires": []},
            {"id": "li", "type": "link in", "z": "sub", "links": ["lo"], "x": 1, "y": 1, "wires": [[]]},
            {"id": "li2", "type": "link in", "z": "sub", "links": ["lo"], "x": 1, "y": 1, "wires": [["lc"]]},
            {"id": "lc", "type": "link call", "z": "sub", "links": ["serv"], "linkType": "static", "timeout": "5", "x": 1, "y": 1, "wires": [[]]},
            {"id": "serv", "type": "link in", "z": "sub", "name": "servicio", "links": [], "x": 1, "y": 1, "wires": [["mark"]]},
            {"id": "ret", "type": "link out", "z": "sub", "mode": "return", "links": [], "x": 1, "y": 1, "wires": []},
        ]),
        function(
            "mark",
            "sub",
            "msg.payload = node.id; return msg;",
            json!([["ret"]]),
        ),
        json!([
            {"id": "a", "type": "subflow:sub", "z": "t", "wires": [["out"], ["out2"]]},
            {"id": "b", "type": "subflow:sub", "z": "t", "wires": [["out"], ["out2"]]},
            {"id": "out", "type": "sink", "z": "t", "wires": []},
            {"id": "out2", "type": "sink", "z": "t", "wires": []},
            // Desde fuera, un `link in` de un subflujo no se encuentra por su nombre.
            {"id": "call", "type": "link call", "z": "t", "links": [], "linkType": "dynamic", "timeout": "5", "wires": [[]]},
            {"id": "catch", "type": "catch", "z": "t", "scope": ["call"], "wires": [["err"]]},
            {"id": "err", "type": "sink", "z": "t", "wires": []},
        ]),
    ]));
    for instance in ["a", "b"] {
        send(&rt, instance, "hola").await;
        let mut got = [payload(&mut rx).await, payload(&mut rx).await];
        got.sort_by(|x, y| x.0.cmp(&y.0));
        assert_eq!(got[0], ("out".into(), variant!("hola")));
        assert_eq!(
            got[1],
            ("out2".into(), variant!(format!("{instance}-mark")))
        );
    }
    let mut msg = Msg::with_payload(1);
    msg.set("target", "servicio").unwrap();
    rt.send("call", msg).await.unwrap();
    let (id, msg) = next(&mut rx).await;
    assert_eq!(id, "err");
    assert!(
        msg.get("error.message")
            .unwrap()
            .to_string()
            .contains("servicio")
    );
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn errors_are_caught_inside_or_go_up() {
    let build = |inside: Value| {
        flow(&[
            template("f", json!([]), json!({})),
            function("f", "sub", "throw new Error('roto');", json!([[]])),
            function("g", "sub", "node.error('sin recoger', msg);", json!([[]])),
            inside,
            json!([
                {"id": "a", "type": "subflow:sub", "z": "t", "name": "inst", "wires": []},
                {"id": "c1", "type": "catch", "z": "t", "scope": ["a"], "wires": [["sc1"]]},
                {"id": "c2", "type": "catch", "z": "t", "scope": ["otro"], "wires": [["sc2"]]},
                {"id": "sc1", "type": "sink", "z": "t", "wires": []},
                {"id": "sc2", "type": "sink", "z": "t", "wires": []},
            ]),
        ])
    };
    // Nadie lo captura dentro: sube a quien escucha a la instancia, y dice qué nodo falló.
    let (rt, mut rx) = deploy(build(json!([])));
    send(&rt, "a", 1).await;
    let (id, msg) = next(&mut rx).await;
    assert_eq!(id, "sc1");
    assert_eq!(msg.get("error.source.id"), Some(&variant!("a-f")));
    assert_eq!(msg.get("error.source.type"), Some(&variant!("function")));
    assert_quiet(&mut rx).await;

    // Con un `catch` dentro para ese nodo, no sale.
    let (rt, mut rx) = deploy(build(json!([
        {"id": "ci", "type": "catch", "z": "sub", "scope": ["f"], "x": 1, "y": 1, "wires": [["si"]]},
        {"id": "si", "type": "sink", "z": "sub", "x": 1, "y": 1, "wires": []},
    ])));
    send(&rt, "a", 1).await;
    assert_eq!(next(&mut rx).await.0, "a-si");
    assert_quiet(&mut rx).await;
    // Uno que escucha a otro nodo no lo recoge.
    rt.send("a-g", Msg::with_payload(1)).await.unwrap();
    assert_eq!(next(&mut rx).await.0, "sc1");
}

#[tokio::test(start_paused = true)]
async fn errors_climb_through_nested_subflows() {
    let mut nodes = nested("throw new Error('hondo');", json!([]), json!([]));
    nodes.as_array_mut().unwrap().extend([
        json!({"id": "c", "type": "catch", "z": "tab", "scope": null, "wires": [["out"]]}),
    ]);
    let (rt, mut rx) = deploy(nodes);
    send(&rt, "a", 1).await;
    let (id, msg) = next(&mut rx).await;
    assert_eq!(id, "out");
    assert_eq!(msg.get("error.source.id"), Some(&variant!("a-in1-f")));
}

#[tokio::test(start_paused = true)]
async fn complete_and_status_listen_to_an_inner_node() {
    let (rt, mut rx) = deploy(flow(&[
        template("f", json!([]), json!({})),
        function(
            "f",
            "sub",
            "node.status({fill: 'red', shape: 'dot', text: 'x'}); return msg;",
            json!([["g"]]),
        ),
        function("g", "sub", "return null;", json!([[]])),
        json!([
            {"id": "ok", "type": "complete", "z": "sub", "scope": ["f"], "uncaught": false, "x": 1, "y": 1, "wires": [["s1"]]},
            {"id": "st", "type": "status", "z": "sub", "scope": ["f"], "x": 1, "y": 1, "wires": [["s2"]]},
            {"id": "s1", "type": "sink", "z": "sub", "x": 1, "y": 1, "wires": []},
            {"id": "s2", "type": "sink", "z": "sub", "x": 1, "y": 1, "wires": []},
            {"id": "a", "type": "subflow:sub", "z": "t", "wires": []},
            // Como en Node-RED, una instancia no avisa de que ha terminado.
            {"id": "ok2", "type": "complete", "z": "t", "scope": ["a"], "wires": [["s3"]]},
            {"id": "s3", "type": "sink", "z": "t", "wires": []},
        ]),
    ]));
    send(&rt, "a", 1).await;
    let mut got = [next(&mut rx).await, next(&mut rx).await];
    got.sort_by(|x, y| x.0.cmp(&y.0));
    assert_eq!(got[0].0, "a-s1");
    assert_eq!(got[0].1.get("complete.source.id"), Some(&variant!("a-f")));
    assert_eq!(got[1].0, "a-s2");
    assert_eq!(got[1].1.get("status.text"), Some(&variant!("x")));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn status_goes_up_unless_the_template_has_a_status_output() {
    let build = |extra: Value| {
        flow(&[
            template("f", json!([]), extra),
            function(
                "f",
                "sub",
                "node.status({fill: 'red', shape: 'dot', text: 'interno'}); return msg;",
                json!([[]]),
            ),
            json!([
                {"id": "a", "type": "subflow:sub", "z": "t", "name": "inst", "wires": []},
                {"id": "st", "type": "status", "z": "t", "scope": ["a"], "wires": [["out"]]},
                {"id": "out", "type": "sink", "z": "t", "wires": []},
            ]),
        ])
    };
    let (rt, mut rx) = deploy(build(json!({})));
    send(&rt, "a", "hola").await;
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("status.text"), Some(&variant!("interno")));
    assert_eq!(msg.get("status.source.id"), Some(&variant!("a-f")));
    assert_quiet(&mut rx).await;

    // Con salida de estado, solo cuenta lo que llega a ella.
    let status = json!({"status": {"x": 1, "y": 1, "wires": [{"id": "f", "port": 0}]}});
    let (rt, mut rx) = deploy(build(status));
    let cases = [
        (variant!("hola"), variant!("hola")),
        (
            variant!({"fill": "green", "shape": "ring", "text": "bien"}),
            variant!("bien"),
        ),
        (variant!(42), variant!("42")),
        (
            variant!([
                "un array muy largo que no cabe",
                "en el estado de una instancia"
            ]),
            variant!("[\"un array muy largo que no cabe..."),
        ),
    ];
    for (payload, text) in cases {
        send(&rt, "a", payload).await;
        let (_, msg) = next(&mut rx).await;
        assert_eq!(msg.get("status.text"), Some(&text));
        assert_eq!(msg.get("status.source.id"), Some(&variant!("a")));
        assert_eq!(msg.get("status.source.name"), Some(&variant!("inst")));
    }
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn config_nodes_and_groups_inside_are_copied() {
    let (rt, mut rx) = deploy(flow(&[
        template("f", json!([]), json!({})),
        json!([
            {"id": "g", "type": "group", "z": "sub", "name": "", "nodes": ["f", "ci"], "x": 1, "y": 1, "w": 1, "h": 1},
            {"id": "ci", "type": "catch", "z": "sub", "g": "g", "scope": "group", "x": 1, "y": 1, "wires": [["si"]]},
            {"id": "si", "type": "sink", "z": "sub", "x": 1, "y": 1, "wires": []},
            {"id": "a", "type": "subflow:sub", "z": "t", "wires": []},
        ]),
        json!({"id": "f", "type": "function", "z": "sub", "g": "g", "func": "throw new Error('x')",
            "outputs": 1, "x": 1, "y": 1, "wires": [[]]}),
    ]));
    send(&rt, "a", 1).await;
    assert_eq!(next(&mut rx).await.0, "a-si");
}

#[tokio::test(start_paused = true)]
async fn unused_or_disabled_subflows_do_not_run() {
    let bad = json!({"id": "bad", "type": "debug", "z": "sub", "targetType": "jsonata", "complete": "x", "x": 1, "y": 1, "wires": []});
    let nodes = |instance: Value| {
        flow(&[
            template(
                "bad",
                json!([]),
                json!({"env": [{"name": "X", "type": "num", "value": "no es un número"}]}),
            ),
            bad.clone(),
            json!([{"id": "off", "type": "tab", "label": "apagada", "disabled": true}, {"id": "t", "type": "tab", "label": "T"}]),
            instance,
        ])
    };
    assert!(try_deploy(nodes(json!([]))).is_ok());
    let off = json!([{"id": "a", "type": "subflow:sub", "z": "t", "d": true, "wires": []},
        {"id": "b", "type": "subflow:sub", "z": "off", "wires": []}]);
    let (rt, _rx) = deploy(nodes(off));
    assert_eq!(rt.node_count(), 0);
    // Y una instancia de una plantilla que no existe se ignora, como cualquier tipo desconocido.
    assert!(
        try_deploy(json!([{"id": "a", "type": "subflow:nada", "z": "t", "wires": []}])).is_ok()
    );
}

/// El error al desplegar: a qué nodo señala y qué dice.
fn failure(nodes: Value) -> (String, String) {
    let error = try_deploy(nodes).err().expect("debería fallar");
    let node = error
        .downcast_ref::<NodeFailure>()
        .map(|failure| failure.id.clone())
        .unwrap_or_default();
    (node, format!("{error:#}"))
}

#[tokio::test]
async fn a_bad_inner_node_points_to_the_instance() {
    let nodes = flow(&[
        template("bad", json!([]), json!({})),
        json!([
            {"id": "bad", "type": "debug", "z": "sub", "name": "Mirilla", "targetType": "jsonata", "complete": "x", "wires": []},
            {"id": "outer", "type": "subflow", "name": "Fuera", "in": [], "out": []},
            {"id": "in1", "type": "subflow:sub", "z": "outer", "name": "interior", "wires": []},
            {"id": "a", "type": "subflow:outer", "z": "t", "name": "exterior", "wires": []},
        ]),
    ]);
    let (id, text) = failure(nodes);
    assert_eq!(id, "a", "señala lo que está dibujado en la pestaña");
    for part in ["Mirilla", "id bad", "Plantilla", "interior", "exterior"] {
        assert!(text.contains(part), "falta «{part}» en: {text}");
    }

    // Un ámbito mal escrito de un nodo que escucha también lo dice.
    let (id, text) =
        failure(json!([{"id": "c", "type": "catch", "z": "t", "scope": 5, "wires": []}]));
    assert_eq!(id, "c");
    assert!(text.contains("ámbito no válido"), "{text}");
}

#[tokio::test]
async fn bad_variables_and_cycles_fail() {
    for (env, expected) in [
        (
            json!({"name": "X", "type": "num", "value": "z"}),
            "variable «X»",
        ),
        (
            json!({"name": "X", "type": "json", "value": "{"}),
            "variable «X»",
        ),
        (
            json!({"name": "X", "type": "cred", "value": ""}),
            "no está soportado",
        ),
        (
            json!({"name": "X", "type": "jsonata", "value": "1"}),
            "no está soportado",
        ),
    ] {
        let (id, text) = failure(json!([
            template("sub", json!([]), json!({"env": [env]})),
            {"id": "a", "type": "subflow:sub", "z": "t", "wires": []},
        ]));
        assert_eq!(id, "a");
        assert!(text.contains(expected), "{text}");
    }

    let (id, text) = failure(json!([
        {"id": "s1", "type": "subflow", "name": "Uno", "in": [], "out": []},
        {"id": "s2", "type": "subflow", "name": "Dos", "in": [], "out": []},
        {"id": "x", "type": "subflow:s2", "z": "s1", "wires": []},
        {"id": "y", "type": "subflow:s1", "z": "s2", "wires": []},
        {"id": "a", "type": "subflow:s1", "z": "t", "wires": []},
    ]));
    assert_eq!(id, "a");
    assert!(text.contains("se contiene a sí mismo"), "{text}");

    // Ocho niveles de diez instancias serían cien millones de nodos.
    let mut nodes = vec![json!({"id": "a", "type": "subflow:s0", "z": "t", "wires": []})];
    for level in 0..8 {
        nodes.push(
            json!({"id": format!("s{level}"), "type": "subflow", "name": "", "in": [], "out": []}),
        );
        for i in 0..10 {
            let kind = format!("subflow:s{}", level + 1);
            nodes.push(json!({"id": format!("n{level}{i}"), "type": kind, "z": format!("s{level}"), "wires": []}));
        }
    }
    nodes.push(json!({"id": "s8", "type": "subflow", "name": "", "in": [], "out": []}));
    let (_, text) = failure(Value::Array(nodes));
    assert!(text.contains("suman más de"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn debug_events_say_where_the_inner_node_is() {
    let seen: Arc<Mutex<Vec<Variant>>> = Arc::default();
    let log = seen.clone();
    let events: Events = Arc::new(move |topic, data| {
        if topic == "debug" {
            log.lock().unwrap().push(data);
        }
    });
    let (registry, mut rx) = registry();
    let flow = nested("node.error('ay'); return msg;", json!([]), json!([]));
    let flow = Flow::from_json(&flow.to_string()).unwrap();
    let rt = Runtime::start_with_events(&flow, &registry, ContextStores::default(), Some(events))
        .unwrap();
    send(&rt, "a", 1).await;
    next(&mut rx).await;
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].get("id"), Some(&variant!("a-in1-f")));
    assert_eq!(seen[0].get("_alias"), Some(&variant!("f")));
    assert_eq!(seen[0].get("z"), Some(&variant!("a-in1")));
    assert_eq!(seen[0].get("path"), Some(&variant!("tab/a/in1")));
}
