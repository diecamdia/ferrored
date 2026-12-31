//! Tests del nodo `function` (JavaScript con QuickJS).

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Arrivals, assert_quiet, deploy, next, registry, try_deploy};
use ferrored::context::ContextStores;
use ferrored::nodes::function::{self, FunctionSettings};
use ferrored::{Flow, Msg, Runtime, Variant, variant};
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

/// Como `function_flow`, con un `catch` hacia el sink `errores` y un límite de
/// memoria en MiB.
fn deploy_with_memory(func: &str, extra: Value, mib: usize) -> (Runtime, Arrivals) {
    let mut flow = function_flow(func, extra);
    flow.as_array_mut().unwrap().extend([
        json!({"id": "catch", "type": "catch", "z": "tab", "scope": null, "uncaught": false, "wires": [["errores"]]}),
        json!({"id": "errores", "type": "sink", "z": "tab", "wires": []}),
    ]);
    let (mut registry, rx) = registry();
    function::register(&mut registry, FunctionSettings { memory_limit: Some(mib * 1024 * 1024), ..Default::default() });
    let flow = Flow::from_json(&flow.to_string()).unwrap();
    (Runtime::start(&flow, &registry).unwrap(), rx)
}

/// Espera el error de memoria de un mensaje, que tiene que llegar al `catch`.
async fn assert_out_of_memory(rx: &mut Arrivals, sent: &str) {
    let (sink, msg) = next(rx).await;
    assert_eq!(sink, "errores", "{sent}: {msg:?}");
    assert_eq!(payload(&msg), variant!(sent));
    let text = msg.get("error.message").and_then(Variant::as_str).unwrap().to_string();
    assert!(text.contains("límite de memoria de 16 MiB"), "{sent}: {text}");
}

#[tokio::test(start_paused = true)]
async fn running_out_of_memory_is_an_error_of_that_message() {
    let (rt, mut rx) = deploy_with_memory(
        "switch (msg.payload) {
             case 'array': { const a = []; for (;;) a.push(a.length); }
             case 'objetos': { const a = []; for (;;) a.push({n: a.length, t: 'x' + a.length}); }
             case 'cadena': { let s = 'abc'; for (;;) { s += s; s.charCodeAt(0); } }
             case 'cadena al salir': msg.payload = 'x'; for (let i = 0; i < 28; i++) msg.payload += msg.payload; return msg;
             case 'repeat': msg.payload = 'x'.repeat(100 * 1024 * 1024); return msg;
             case 'buffer': msg.payload = new ArrayBuffer(1024 * 1024 * 1024); return msg;
             case 'bytes': { const a = []; for (;;) a.push(new Uint8Array(1024 * 1024)); }
             case 'microtarea': return Promise.resolve().then(() => { const a = []; for (;;) a.push([a.length]); });
         }
         return msg;",
        json!({}),
        16,
    );

    let cases = ["array", "objetos", "cadena", "cadena al salir", "repeat", "buffer", "bytes", "microtarea"];
    for case in cases {
        rt.send("fn", Msg::with_payload(case)).await.unwrap();
        assert_out_of_memory(&mut rx, case).await;
        // El siguiente mensaje se atiende como si nada.
        rt.send("fn", Msg::with_payload("bien")).await.unwrap();
        let (sink, msg) = next(&mut rx).await;
        assert_eq!((sink.as_str(), payload(&msg)), ("a", variant!("bien")), "tras {case}");
    }
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn running_out_of_memory_after_an_await_never_hangs_the_node() {
    // Con `await` de por medio, lo que falla al faltar memoria puede ser la
    // propia microtarea que haría avanzar la función.
    let (rt, mut rx) = deploy_with_memory(
        "if (msg.payload === 'bien') return msg;
         const a = [];
         for (;;) {
             for (let i = 0; i < 5000; i++) a.push({n: a.length, relleno: 'x'.repeat(msg.payload)});
             await (msg.payload % 2 ? null : new Promise((resolve) => setTimeout(resolve, 1)));
         }",
        json!({}),
        16,
    );
    for size in [1, 2, 7, 50, 101, 200, 333] {
        rt.send("fn", Msg::with_payload(size)).await.unwrap();
        let (sink, msg) = next(&mut rx).await;
        assert_eq!((sink.as_str(), payload(&msg)), ("errores", variant!(size)));
        let text = msg.get("error.message").and_then(Variant::as_str).unwrap();
        assert!(text.contains("límite de memoria"), "{text}");
        rt.send("fn", Msg::with_payload("bien")).await.unwrap();
        assert_eq!(payload(&next(&mut rx).await.1), variant!("bien"));
    }
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn memory_kept_between_messages_restarts_the_engine() {
    let (rt, mut rx) = deploy_with_memory(
        "context.set('n', (context.get('n') || 0) + 1);
         globalThis.guardado.push(new Uint8Array(3 * 1024 * 1024));
         msg.payload = [context.get('n'), guardado.length, globalThis.arranques];
         return msg;",
        json!({"initialize": "globalThis.guardado = [];
                              context.set('arranques', (context.get('arranques') || 0) + 1);
                              globalThis.arranques = context.get('arranques');
                              setInterval(() => node.send([null, {payload: arranques}]), 1000);"}),
        16,
    );
    let mut send = async || {
        rt.send("fn", Msg::with_payload("va")).await.unwrap();
        let (sink, msg) = next(&mut rx).await;
        (sink, payload(&msg))
    };
    for n in 1..=5 {
        assert_eq!(send().await, ("a".to_string(), variant!([n, n, 1])));
    }
    // Aquí ya no cabe: falla este mensaje y el motor se rehace.
    assert_eq!(send().await, ("errores".to_string(), variant!("va")));
    // El contexto sigue; las variables globales empiezan de cero y el código
    // de arranque se ha vuelto a ejecutar.
    assert_eq!(send().await, ("a".to_string(), variant!([7, 1, 2])));
    drop(send);

    // Del temporizador del motor viejo no queda nada: solo late el nuevo.
    for _ in 0..3 {
        let (sink, msg) = next(&mut rx).await;
        assert_eq!((sink.as_str(), payload(&msg)), ("b", variant!(2)));
    }
}

#[tokio::test(start_paused = true)]
async fn a_failed_message_keeps_timers_if_the_engine_is_healthy() {
    let (rt, mut rx) = deploy_with_memory(
        "if (msg.payload === 'grande') { new ArrayBuffer(1024 * 1024 * 1024); }
         setTimeout(() => node.send({payload: 'despertador'}), 1000);",
        json!({}),
        16,
    );
    rt.send("fn", Msg::with_payload("va")).await.unwrap();
    rt.send("fn", Msg::with_payload("grande")).await.unwrap();
    assert_out_of_memory(&mut rx, "grande").await;
    assert_eq!(payload(&next(&mut rx).await.1), variant!("despertador"));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn a_timer_that_fills_the_memory_does_not_break_the_node() {
    let (rt, mut rx) = deploy_with_memory(
        "if (msg.payload === 'llena') {
             globalThis.a = [];
             setTimeout(() => { for (;;) a.push({n: a.length}); }, 1000);
             setTimeout(() => node.send({payload: 'lleno'}), 2000);
             return;
         }
         return msg;",
        json!({}),
        16,
    );
    rt.send("fn", Msg::with_payload("llena")).await.unwrap();
    // El error del temporizador va al log: no hay mensaje al que cargárselo.
    tokio::time::sleep(Duration::from_secs(5)).await;
    while rx.try_recv().is_ok() {}
    for n in 0..3 {
        rt.send("fn", Msg::with_payload(n)).await.unwrap();
        let (sink, msg) = next(&mut rx).await;
        assert_eq!((sink.as_str(), payload(&msg)), ("a", variant!(n)));
    }
    assert_quiet(&mut rx).await;
}

/// Los errores que el nodo ha dado hasta ahora, estén o no en un `catch`: son
/// los que salen en la barra de depuración.
type Errors = Arc<Mutex<Vec<String>>>;

/// Despliega con un `catch` hacia el sink `c` y apunta los errores del nodo.
fn deploy_watching_errors(func: &str, extra: Value) -> (Runtime, Arrivals, Errors) {
    let mut flow = function_flow(func, extra);
    flow.as_array_mut().unwrap().push(
        json!({"id": "catch", "type": "catch", "z": "tab", "scope": null, "uncaught": false, "wires": [["c"]]}),
    );
    let errors = Errors::default();
    let seen = errors.clone();
    let events = move |topic: &str, data: Variant| {
        if topic == "debug" {
            assert_eq!(data.get("id"), Some(&variant!("fn")));
            let text = data.get("msg").and_then(Variant::as_str).unwrap().to_string();
            seen.lock().unwrap().push(text);
        }
    };
    let (registry, rx) = registry();
    let flow = Flow::from_json(&flow.to_string()).unwrap();
    let rt = Runtime::start_with_events(&flow, &registry, ContextStores::default(), Some(Arc::new(events)));
    (rt.unwrap(), rx, errors)
}

/// Una promesa rechazada que nadie captura es un error del nodo; el mensaje
/// sigue su camino y no llega nada a `catch`. En Node-RED 5.0.12 va al log y
/// termina el proceso (`uncaughtException` en `red.js`).
#[tokio::test(start_paused = true)]
async fn reports_uncaught_rejections() {
    for (code, error) in [
        ("Promise.reject(new Error('uy'));", "Error: uy (línea 2)"),
        ("(async () => { throw new TypeError('uy'); })();", "TypeError: uy (línea 2)"),
        ("(async () => { null.x; })(); await 0;", "TypeError: cannot read property 'x' of null (línea 2)"),
        ("Promise.reject('texto');", "Error: texto"),
        ("Promise.reject({a: 1});", "Error: {\"a\":1}"),
        ("Promise.reject();", "Error: undefined"),
        // Solo avisa la última de la cadena.
        ("Promise.reject(new Error('uy')).then(() => 1).finally(() => 2);", "Error: uy (línea 2)"),
        // Capturarla cuando ya se ha avisado no lo retira.
        ("const p = Promise.reject('tarde'); setTimeout(() => p.catch(() => {}), 10);", "Error: tarde"),
        // Fuera de la llamada, desde un temporizador.
        ("setTimeout(() => { Promise.reject('luego'); }, 10);", "Error: luego"),
        ("node.linkcall('nadie', msg);", "Error: no se encuentra"),
    ] {
        let (rt, mut rx, errors) = deploy_watching_errors(&format!("\n{code} return msg;"), json!({}));
        for n in 0..2 {
            rt.send("fn", Msg::with_payload(n)).await.unwrap();
            let (sink, msg) = next(&mut rx).await;
            assert_eq!((sink.as_str(), payload(&msg)), ("a", variant!(n)), "{code}");
        }
        assert_quiet(&mut rx).await;
        let errors = errors.lock().unwrap();
        assert_eq!(errors.len(), 2, "{code}: {errors:?}");
        let expected = format!("promesa rechazada sin capturar: {error}");
        assert!(errors.iter().all(|e| e.starts_with(&expected)), "{code}: {errors:?}");
    }
}

/// Las que se capturan antes de que acabe la vuelta no dan aviso, ni tampoco
/// las que ya son el error del mensaje o del temporizador.
#[tokio::test(start_paused = true)]
async fn does_not_report_caught_rejections() {
    let (rt, mut rx, errors) = deploy_watching_errors(
        "const falla = async () => { throw new Error('uy'); };
         falla().catch(() => {});
         try { await falla(); } catch {}
         await Promise.allSettled([falla(), falla()]);
         const luego = falla();
         await null; await null;
         luego.catch(() => {});
         try { await node.linkcall('nadie', msg); } catch {}
         setTimeout(falla, 10);
         if (msg.payload === 'devuelve') return falla();
         if (msg.payload === 'espera') await falla();
         if (msg.payload === 'lanza') throw new Error('uy');
         return msg;",
        json!({}),
    );
    rt.send("fn", Msg::with_payload("bien")).await.unwrap();
    assert_eq!(next(&mut rx).await.0, "a");
    assert_quiet(&mut rx).await;
    // El del temporizador, una sola vez y sin contar como promesa.
    assert_eq!(*errors.lock().unwrap(), ["Error: uy"]);

    for payload in ["devuelve", "espera", "lanza"] {
        errors.lock().unwrap().clear();
        rt.send("fn", Msg::with_payload(payload)).await.unwrap();
        assert_eq!(next(&mut rx).await.0, "c");
        assert_quiet(&mut rx).await;
        let errors = errors.lock().unwrap();
        assert_eq!(errors.len(), 2, "{payload}: {errors:?}");
        assert!(errors.iter().all(|e| e.starts_with("Error: uy")), "{payload}: {errors:?}");
    }
}

/// También en el código de arranque y en el de parada, que no espera a nadie.
#[tokio::test(start_paused = true)]
async fn reports_uncaught_rejections_when_starting_and_stopping() {
    let (rt, mut rx, errors) = deploy_watching_errors(
        "return msg;",
        json!({"initialize": "Promise.reject('al iniciar');", "finalize": "Promise.reject('al parar');"}),
    );
    rt.send("fn", Msg::with_payload(1)).await.unwrap();
    assert_eq!(next(&mut rx).await.0, "a");
    rt.shutdown().await;
    let prefix = "promesa rechazada sin capturar: Error:";
    assert_eq!(*errors.lock().unwrap(), [format!("{prefix} al iniciar"), format!("{prefix} al parar")]);
}
