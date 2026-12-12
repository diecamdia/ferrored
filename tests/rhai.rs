//! Tests del nodo experimental `rhai`.

mod common;


use common::{assert_quiet, deploy, next, try_deploy};
use ferrored::{Msg, Variant, variant};
use serde_json::{Value, json};

/// Un nodo rhai con id `rh`, conectado a los sinks `a`, `b` y `c`.
fn rhai_flow(func: &str, extra: Value) -> Value {
    let mut node = json!({"id": "rh", "type": "rhai", "z": "tab", "name": "mi script",
        "func": func, "outputs": 3, "wires": [["a"], ["b"], ["c"]]});
    node.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    json!([
        {"id": "tab", "type": "tab", "label": "Flujo"},
        node,
        {"id": "a", "type": "sink", "z": "tab", "wires": []},
        {"id": "b", "type": "sink", "z": "tab", "wires": []},
        {"id": "c", "type": "sink", "z": "tab", "wires": []}
    ])
}

fn payload(msg: &Msg) -> Variant {
    msg.get("payload").cloned().unwrap_or_default()
}

#[tokio::test(start_paused = true)]
async fn returns_the_modified_message() {
    let (rt, mut rx) = deploy(rhai_flow(
        "msg.payload = msg.payload * 2;\nmsg.quien = `${node.name}/${node.id}/${node.outputCount}`;\nmsg",
        json!({}),
    ));

    let sent = Msg::with_payload(21);
    rt.send("rh", sent.clone()).await.unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "a");
    assert_eq!(payload(&msg), variant!(42));
    assert_eq!(msg.get("quien"), Some(&variant!("mi script/rh/3")));
    assert_eq!(msg.get("_msgid"), sent.get("_msgid"));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn routes_to_several_outputs_and_sends_early() {
    let (rt, mut rx) = deploy(rhai_flow(
        r#"if msg.payload == "nada" { return (); }
           node.send(#{payload: "antes"});
           return [msg, (), [#{payload: "uno"}, #{payload: "dos", _msgid: "propio"}]];"#,
        json!({}),
    ));

    let sent = Msg::with_payload("original");
    rt.send("rh", Msg::with_payload("nada")).await.unwrap();
    rt.send("rh", sent.clone()).await.unwrap();
    let mut got: Vec<_> = vec![
        next(&mut rx).await,
        next(&mut rx).await,
        next(&mut rx).await,
        next(&mut rx).await,
    ];
    // El orden entre sinks distintos no está garantizado; dentro de uno, sí.
    got.sort_by_key(|(sink, _)| sink.clone());
    let summary: Vec<_> = got.iter().map(|(sink, msg)| (sink.as_str(), payload(msg))).collect();
    assert_eq!(
        summary,
        vec![
            ("a", variant!("antes")),
            ("a", variant!("original")),
            ("c", variant!("uno")),
            ("c", variant!("dos"))
        ]
    );
    assert_eq!(got[0].1.get("_msgid"), sent.get("_msgid"));
    assert_eq!(got[2].1.get("_msgid"), sent.get("_msgid"));
    assert_eq!(got[3].1.get("_msgid"), Some(&variant!("propio")));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn keeps_bytes_and_numbers() {
    let (rt, mut rx) = deploy(rhai_flow(
        "msg.largo = msg.payload.len();\nmsg.payload.push(33);\nmsg.medio = 7.0 / 2;\nmsg.entero = 7 / 2;\nmsg",
        json!({}),
    ));

    rt.send("rh", Msg::with_payload(Variant::bytes(&b"hola"[..]))).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(payload(&msg), Variant::bytes(&b"hola!"[..]));
    assert_eq!(msg.get("largo"), Some(&variant!(4)));
    assert_eq!(msg.get("medio"), Some(&variant!(3.5)));
    assert_eq!(msg.get("entero"), Some(&variant!(3)));
}

#[tokio::test(start_paused = true)]
async fn context_is_scoped_per_node_flow_and_global() {
    let counter = r#"let n = (context.get("n") ?? 0) + 1; context.set("n", n);
                     flow.set("visto.por", node.id); global.set("total", (global.get("total") ?? 0) + 1);
                     msg.payload = #{n: n, flow: flow.get("visto.por"), total: global.get("total"),
                                     claves: context.keys(), viaContext: context.flow.get("visto")};
                     msg"#;
    let reader = r#"msg.payload = #{n: context.get("n"), flow: flow.get("visto.por"), total: global.get("total")};
                    flow.set("visto", ());
                    msg.borrado = flow.keys();
                    msg"#;
    let node = |id: &str, z: &str, func: &str| {
        json!({"id": id, "type": "rhai", "z": z, "func": func, "wires": [["out"]]})
    };
    let (rt, mut rx) = deploy(json!([
        {"id": "t1", "type": "tab"}, {"id": "t2", "type": "tab"},
        node("cuenta", "t1", counter),
        node("vecino", "t1", reader),
        node("lejano", "t2", reader),
        {"id": "out", "type": "sink", "wires": []}
    ]));

    for n in 1..=2 {
        rt.send("cuenta", Msg::new()).await.unwrap();
        assert_eq!(
            payload(&next(&mut rx).await.1),
            variant!({"n": n, "flow": "cuenta", "total": n, "claves": ["n"], "viaContext": {"por": "cuenta"}})
        );
    }
    // Otra pestaña: ve lo global, pero ni el contexto del nodo ni el del flujo.
    rt.send("lejano", Msg::new()).await.unwrap();
    assert_eq!(payload(&next(&mut rx).await.1), variant!({"n": null, "flow": null, "total": 2}));
    // Misma pestaña: comparte el contexto de flujo, y puede borrar de él.
    rt.send("vecino", Msg::new()).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(payload(&msg), variant!({"n": null, "flow": "cuenta", "total": 2}));
    assert_eq!(msg.get("borrado"), Some(&variant!([])));
}

#[tokio::test(start_paused = true)]
async fn start_and_stop_code() {
    let (rt, mut rx) = deploy(rhai_flow(
        "msg.payload = context.get(\"base\") + msg.payload; msg",
        json!({"initialize": "context.set(\"base\", 100);\nnode.send(#{payload: \"listo\"});"}),
    ));

    rt.send("rh", Msg::with_payload(1)).await.unwrap();
    assert_eq!(payload(&next(&mut rx).await.1), variant!("listo"));
    assert_eq!(payload(&next(&mut rx).await.1), variant!(101));
}

#[tokio::test(start_paused = true)]
async fn errors_reach_catch_nodes_and_the_node_keeps_going() {
    let (rt, mut rx) = deploy(json!([
        {"id": "tab", "type": "tab"},
        {"id": "rh", "type": "rhai", "z": "tab", "wires": [["ok"]], "func":
            r#"switch msg.payload {
                 "lanza" => throw "algo va mal",
                 "no es mensaje" => return "hola",
                 "aviso" => { node.error("a mano", msg); return (); },
                 "indefinida" => return no_existe,
                 "función" => return #{payload: |x| x},
               }
               node.warn(#{aviso: true});
               msg.entorno = [type_of(env.get("PATH")), env.get("FERRORED_NO_EXISTE")];
               msg"#},
        {"id": "atrapa", "type": "catch", "z": "tab", "scope": null, "wires": [["errores"]]},
        {"id": "ok", "type": "sink", "z": "tab", "wires": []},
        {"id": "errores", "type": "sink", "z": "tab", "wires": []}
    ]));

    let bad = ["lanza", "no es mensaje", "aviso", "indefinida", "función"];
    for payload in bad {
        rt.send("rh", Msg::with_payload(payload)).await.unwrap();
    }
    rt.send("rh", Msg::with_payload("bien")).await.unwrap();

    // Los errores dan un rodeo por el nodo catch: pueden llegar después.
    let mut errors = Vec::new();
    let mut good = None;
    while good.is_none() || errors.len() < bad.len() {
        let (sink, msg) = next(&mut rx).await;
        if sink == "ok" {
            good = Some(msg);
            continue;
        }
        let text = msg.get("error.message").and_then(Variant::as_str).unwrap_or_default().to_string();
        errors.push((payload(&msg), text));
    }
    let msg = good.unwrap();
    assert_eq!(payload(&msg), variant!("bien"));
    assert_eq!(msg.get("entorno"), Some(&variant!(["string", null])));

    let got: Vec<_> = errors.iter().map(|(p, _)| p.clone()).collect();
    assert_eq!(got, bad.iter().map(|p| variant!(*p)).collect::<Vec<_>>());
    assert!(errors[0].1.contains("algo va mal"), "{errors:?}");
    assert!(errors[1].1.contains("string"), "{errors:?}");
    assert_eq!(errors[2].1, "a mano");
    assert!(errors[3].1.contains("no_existe"), "{errors:?}");
    assert!(errors[4].1.contains("Fn"), "{errors:?}");
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn timeout_stops_runaway_code() {
    let (rt, mut rx) = deploy(rhai_flow(
        "if msg.payload == \"bucle\" { loop {} }\nmsg",
        json!({"timeout": "0.2"}),
    ));

    rt.send("rh", Msg::with_payload("bucle")).await.unwrap();
    rt.send("rh", Msg::with_payload("normal")).await.unwrap();
    assert_eq!(payload(&next(&mut rx).await.1), variant!("normal"));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn invalid_code_fails_the_deploy() {
    let error = |func: &str, extra: Value| {
        format!("{:#}", try_deploy(rhai_flow(func, extra)).map(|_| ()).unwrap_err())
    };

    let syntax = error("let x = 1;\nmsg +;\n", json!({}));
    assert!(syntax.contains("mi script") && syntax.contains("sintaxis"), "{syntax}");
    assert!(syntax.contains("line 2"), "{syntax}");
    assert!(error("msg", json!({"initialize": "let = ;"})).contains("código de arranque"));
    assert!(error("msg", json!({"finalize": "if ("})).contains("código de parada"));
}

#[tokio::test(start_paused = true)]
async fn top_level_variables_do_not_leak_between_messages() {
    let (rt, mut rx) = deploy(rhai_flow(
        "let previo = if is_def_var(\"visto\") { visto } else { () };\nlet visto = msg.payload;\nmsg.previo = previo;\nmsg",
        json!({}),
    ));
    for n in 1..=2 {
        rt.send("rh", Msg::with_payload(n)).await.unwrap();
        assert_eq!(next(&mut rx).await.1.get("previo"), Some(&Variant::Null));
    }
}
