//! Tests del nodo `function` (JavaScript con QuickJS).

mod common;

use std::time::Duration;

use common::{assert_quiet, deploy, next, try_deploy};
use ferrored::{Msg, Variant, variant};
use serde_json::{Value, json};
use tokio::time::Instant;

/// Un nodo function con id `fn`, conectado a los sinks `a`, `b` y `c`.
fn function_flow(func: &str, extra: Value) -> Value {
    let mut node = json!({"id": "fn", "type": "function", "z": "tab", "name": "mi función",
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
    let (rt, mut rx) = deploy(function_flow(
        "msg.payload = msg.payload * 2;\nmsg.quien = node.name + '/' + node.id + '/' + node.outputCount;\nreturn msg;",
        json!({}),
    ));

    let sent = Msg::with_payload(21);
    rt.send("fn", sent.clone()).await.unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "a");
    assert_eq!(payload(&msg), variant!(42));
    assert_eq!(msg.get("quien"), Some(&variant!("mi función/fn/3")));
    assert_eq!(msg.get("_msgid"), sent.get("_msgid"));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn routes_to_several_outputs() {
    let (rt, mut rx) = deploy(function_flow(
        "return [msg, null, [{payload: 'uno'}, {payload: 'dos', _msgid: 'propio'}]];",
        json!({}),
    ));

    let sent = Msg::with_payload("original");
    rt.send("fn", sent.clone()).await.unwrap();
    let mut got = [next(&mut rx).await, next(&mut rx).await, next(&mut rx).await];
    // El orden entre sinks distintos no está garantizado; dentro de uno, sí.
    got.sort_by_key(|(sink, _)| sink.clone());
    let summary: Vec<_> = got.iter().map(|(sink, msg)| (sink.as_str(), payload(msg))).collect();
    assert_eq!(summary, vec![("a", variant!("original")), ("c", variant!("uno")), ("c", variant!("dos"))]);
    // Un mensaje nuevo hereda el id del que lo provocó, salvo que traiga el suyo.
    assert_eq!(got[1].1.get("_msgid"), sent.get("_msgid"));
    assert_eq!(got[2].1.get("_msgid"), Some(&variant!("propio")));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn node_send_and_await() {
    let (rt, mut rx) = deploy(function_flow(
        "node.send({payload: 'primero'});
         await new Promise((resolve) => setTimeout(resolve, 1000));
         node.send([null, {payload: 'por b'}]);
         return {payload: 'último'};",
        json!({}),
    ));

    let started = Instant::now();
    rt.send("fn", Msg::new()).await.unwrap();
    assert_eq!(payload(&next(&mut rx).await.1), variant!("primero"));
    assert_eq!(started.elapsed(), Duration::ZERO);
    let mut rest = [next(&mut rx).await, next(&mut rx).await];
    rest.sort_by_key(|(sink, _)| sink.clone());
    assert_eq!(payload(&rest[0].1), variant!("último"));
    assert_eq!(payload(&rest[1].1), variant!("por b"));
    assert_eq!(started.elapsed(), Duration::from_secs(1));
}

#[tokio::test(start_paused = true)]
async fn timers_fire_between_messages() {
    let (rt, mut rx) = deploy(function_flow(
        "if (msg.payload === 'programar') {
             setTimeout(() => node.send({payload: 'tarde'}), 5000);
             const cancelado = setTimeout(() => node.send({payload: 'nunca'}), 1000);
             clearTimeout(cancelado);
             let n = 0;
             const reloj = setInterval(() => {
                 node.send([null, {payload: ++n}]);
                 if (n === 3) clearInterval(reloj);
             }, 1000);
             return null;
         }
         return msg;",
        json!({}),
    ));

    let started = Instant::now();
    rt.send("fn", Msg::with_payload("programar")).await.unwrap();
    // El nodo sigue atendiendo mensajes mientras los temporizadores esperan.
    rt.send("fn", Msg::with_payload("inmediato")).await.unwrap();
    assert_eq!(payload(&next(&mut rx).await.1), variant!("inmediato"));
    assert_eq!(started.elapsed(), Duration::ZERO);

    for tick in 1..=3 {
        let (sink, msg) = next(&mut rx).await;
        assert_eq!((sink.as_str(), payload(&msg)), ("b", variant!(tick)));
        assert_eq!(started.elapsed(), Duration::from_secs(tick));
    }
    let (sink, msg) = next(&mut rx).await;
    assert_eq!((sink.as_str(), payload(&msg)), ("a", variant!("tarde")));
    assert_eq!(started.elapsed(), Duration::from_secs(5));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn context_is_scoped_per_node_flow_and_global() {
    let counter = "const n = (context.get('n') || 0) + 1; context.set('n', n);
                   flow.set('visto.por', node.id); global.set('total', (global.get('total') || 0) + 1);
                   msg.payload = {n, flow: flow.get('visto.por'), total: global.get('total'),
                                  claves: context.keys(), viaContext: context.flow.get('visto')};
                   return msg;";
    let reader = "msg.payload = {n: context.get('n'), flow: flow.get('visto.por'), total: global.get('total')};
                  flow.set('visto', undefined);
                  msg.borrado = flow.keys();
                  return msg;";
    let node = |id: &str, z: &str, func: &str| {
        json!({"id": id, "type": "function", "z": z, "func": func, "wires": [["out"]]})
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
    assert_eq!(payload(&next(&mut rx).await.1), variant!({"total": 2}));
    // Misma pestaña: comparte el contexto de flujo, y puede borrar de él.
    rt.send("vecino", Msg::new()).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(payload(&msg), variant!({"flow": "cuenta", "total": 2}));
    assert_eq!(msg.get("borrado"), Some(&variant!([])));
}

#[tokio::test(start_paused = true)]
async fn start_code_runs_before_the_first_message() {
    let (rt, mut rx) = deploy(function_flow(
        "msg.payload = context.get('base') + msg.payload; return msg;",
        json!({"initialize": "await new Promise((r) => setTimeout(r, 2000));\ncontext.set('base', 100);\nnode.send({payload: 'listo'});"}),
    ));

    let started = Instant::now();
    rt.send("fn", Msg::with_payload(1)).await.unwrap();
    assert_eq!(payload(&next(&mut rx).await.1), variant!("listo"));
    assert_eq!(payload(&next(&mut rx).await.1), variant!(101));
    assert_eq!(started.elapsed(), Duration::from_secs(2));
}

#[tokio::test(start_paused = true)]
async fn errors_drop_the_message_but_not_the_node() {
    let (rt, mut rx) = deploy(function_flow(
        "switch (msg.payload) {
             case 'excepción': throw new TypeError('algo va mal');
             case 'texto': throw 'un texto suelto';
             case 'indefinido': return noExiste.propiedad;
             case 'no es mensaje': return 'hola';
             case 'rechazo': await Promise.reject(new Error('rechazada'));
             case 'en temporizador': setTimeout(() => { throw new Error('tarde'); }, 10); return null;
             case 'contexto': context.get('a', 'file');
             case 'red': return RED.util.noExiste(msg);
         }
         console.log('llega', msg, [1, 2]); node.warn({aviso: true});
         msg.entorno = [typeof env.get('PATH'), env.get('FERRORED_NO_EXISTE')];
         msg.copia = RED.util.cloneMessage(msg).payload;
         return msg;",
        json!({}),
    ));

    for bad in ["excepción", "texto", "indefinido", "no es mensaje", "rechazo", "en temporizador", "contexto", "red"] {
        rt.send("fn", Msg::with_payload(bad)).await.unwrap();
    }
    rt.send("fn", Msg::with_payload("bien")).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(payload(&msg), variant!("bien"));
    assert_eq!(msg.get("entorno"), Some(&variant!(["string", null])));
    assert_eq!(msg.get("copia"), Some(&variant!("bien")));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn timeout_stops_runaway_code() {
    let (rt, mut rx) = deploy(function_flow(
        "if (msg.payload === 'bucle') { for (;;) {} }
         if (msg.payload === 'espera') { await new Promise(() => {}); }
         return msg;",
        json!({"timeout": "0.2"}),
    ));

    rt.send("fn", Msg::with_payload("bucle")).await.unwrap();
    rt.send("fn", Msg::with_payload("espera")).await.unwrap();
    rt.send("fn", Msg::with_payload("normal")).await.unwrap();
    assert_eq!(payload(&next(&mut rx).await.1), variant!("normal"));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn slow_consumers_hold_the_function_back() {
    // El destino no consume nunca. Entre las dos colas de entrada caben poco
    // más de 500 mensajes: a partir de ahí el nodo function debe frenar a
    // quien le envía, en vez de seguir aceptando y acumular sin límite.
    let (rt, _rx) = deploy(json!([
        {"id": "fn", "type": "function", "func": "return msg;", "wires": [["tapón"]]},
        {"id": "tapón", "type": "stuck", "wires": []}
    ]));

    let flood = async {
        for n in 0..1000 {
            rt.send("fn", Msg::with_payload(n)).await.unwrap();
        }
    };
    let finished = tokio::time::timeout(Duration::from_secs(60), flood).await;
    assert!(finished.is_err(), "el nodo aceptó 1000 mensajes sin que nadie los consumiera");

    // Y un nodo bloqueado en un envío no impide parar.
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn invalid_code_fails_the_deploy() {
    let error = |func: &str, extra: Value| {
        format!("{:#}", try_deploy(function_flow(func, extra)).map(|_| ()).unwrap_err())
    };

    let syntax = error("const x = 1;\nreturn msg +;\n", json!({}));
    assert!(syntax.contains("mi función") && syntax.contains("SyntaxError"), "{syntax}");
    assert!(syntax.contains("línea 2"), "{syntax}");

    let start = error("return msg;", json!({"initialize": "let = ;"}));
    assert!(start.contains("código de arranque"), "{start}");

    let stop = error("return msg;", json!({"finalize": "if ("}));
    assert!(stop.contains("código de parada"), "{stop}");
    assert!(error("return msg;", json!({"libs": [{"var": "os", "module": "os"}]})).contains("npm"));
}

#[tokio::test(start_paused = true)]
async fn synchronous_code_keeps_node_red_ordering() {
    // Sin `await`, el código se ejecuta como función normal; el resultado debe
    // seguir saliendo como en Node-RED: detrás de las microtareas que dejó en
    // cola, y esperando a la promesa si es eso lo que devuelve.
    let (rt, mut rx) = deploy(function_flow(
        "switch (msg.payload) {
             case 'microtarea':
                 Promise.resolve().then(() => node.send({payload: 'antes'}));
                 return {payload: 'después'};
             case 'promesa':
                 return new Promise((resolve) => setTimeout(() => resolve({payload: 'tarde'}), 100));
             case 'error tras microtarea':
                 Promise.resolve().then(() => node.send({payload: 'también antes'}));
                 throw new Error('falla');
             default:
                 node.send({payload: 'enviado'});
                 return msg;
         }",
        json!({}),
    ));

    rt.send("fn", Msg::with_payload("microtarea")).await.unwrap();
    assert_eq!(payload(&next(&mut rx).await.1), variant!("antes"));
    assert_eq!(payload(&next(&mut rx).await.1), variant!("después"));

    let started = Instant::now();
    rt.send("fn", Msg::with_payload("promesa")).await.unwrap();
    assert_eq!(payload(&next(&mut rx).await.1), variant!("tarde"));
    assert_eq!(started.elapsed(), Duration::from_millis(100));

    rt.send("fn", Msg::with_payload("error tras microtarea")).await.unwrap();
    assert_eq!(payload(&next(&mut rx).await.1), variant!("también antes"));

    rt.send("fn", Msg::with_payload("normal")).await.unwrap();
    assert_eq!(payload(&next(&mut rx).await.1), variant!("enviado"));
    assert_eq!(payload(&next(&mut rx).await.1), variant!("normal"));
    assert_quiet(&mut rx).await;
}
