//! Tests de `node.linkcall`, las llamadas a otros flujos desde un `function`.
//!
//! El comportamiento es el de `node.linkcall` en el
//! `core/function/10-function.js` de Node-RED 5.0.12.

mod common;

use std::time::Duration;

use common::{Arrivals, assert_quiet, deploy, next, registry};
use ferrored::nodes::function::{self, FunctionSettings};
use ferrored::{Flow, Msg, Runtime, Variant, variant};
use serde_json::{Value, json};
use tokio::time::Instant;

fn payload(msg: &Msg) -> Variant {
    msg.get("payload").cloned().unwrap_or_default()
}

fn error(msg: &Msg) -> String {
    let text = msg.get("error.message").and_then(Variant::as_str);
    text.unwrap_or_default().to_string()
}

fn function(id: &str, code: &str, to: &str) -> Value {
    json!({"id": id, "type": "function", "z": "biblioteca", "func": code, "outputs": 1, "wires": [[to]]})
}

fn link_in(id: &str, name: &str, to: &str) -> Value {
    json!({"id": id, "type": "link in", "z": "biblioteca", "name": name, "links": [], "wires": [[to]]})
}

/// El nodo `fn`, en la pestaña «principal», con un `catch` y un `complete`, y
/// una «biblioteca» con los flujos `doble`, `lento` (contesta a los
/// `msg.delay` ms) y `mudo` (no contesta).
fn library(code: &str, extra: Value, more: Vec<Value>) -> Value {
    let mut caller = json!({"id": "fn", "type": "function", "z": "principal", "name": "quien llama",
        "func": code, "outputs": 1, "wires": [["salida"]]});
    let caller_map = caller.as_object_mut().unwrap();
    caller_map.extend(extra.as_object().unwrap().clone());
    let mut flow = json!([
        {"id": "principal", "type": "tab"}, {"id": "biblioteca", "type": "tab"},
        caller,
        link_in("doble", "doblar", "por dos"),
        function("por dos", "msg.payload *= 2; return msg;", "volver"),
        link_in("lento", "", "espera"),
        {"id": "espera", "type": "delay", "z": "biblioteca", "pauseType": "delayv",
         "timeout": "1", "timeoutUnits": "seconds", "wires": [["volver"]]},
        {"id": "mudo", "type": "link in", "z": "biblioteca", "wires": [[]]},
        {"id": "volver", "type": "link out", "z": "biblioteca", "name": "", "mode": "return", "links": [], "wires": []},
        {"id": "c", "type": "catch", "z": "principal", "scope": null, "uncaught": false, "wires": [["errores"]]},
        {"id": "f", "type": "complete", "z": "principal", "scope": ["fn"], "uncaught": false, "wires": [["completados"]]},
        {"id": "salida", "type": "sink", "z": "principal", "wires": []},
        {"id": "errores", "type": "sink", "z": "principal", "wires": []},
        {"id": "completados", "type": "sink", "z": "principal", "wires": []}
    ]);
    flow.as_array_mut().unwrap().extend(more);
    flow
}

/// Lo mismo, sin nodo `complete`: cada mensaje da una sola llegada.
fn quiet_library(code: &str, extra: Value, more: Vec<Value>) -> Value {
    let mut flow = library(code, extra, more);
    let nodes = flow.as_array_mut().unwrap();
    nodes.retain(|node| node["type"] != "complete");
    flow
}

async fn send(rt: &Runtime, rx: &mut Arrivals, msg: Msg) -> (String, Msg) {
    rt.send("fn", msg).await.unwrap();
    next(rx).await
}

#[tokio::test(start_paused = true)]
async fn awaits_the_answer_and_keeps_its_own_message() {
    let (rt, mut rx) = deploy(library(
        "const antes = JSON.stringify(msg);
         const r = await node.linkcall(msg.destino, msg, msg.opciones);
         return {respuesta: r, igual: JSON.stringify(msg) === antes, distinto: r !== msg};",
        json!({}),
        vec![],
    ));
    // Por id y por nombre; `clone: false` también copia.
    for (target, options) in [
        ("doble", variant!(null)),
        ("doblar", variant!({})),
        ("doble", variant!({"clone": false})),
        ("doble", variant!({"clone": true, "timeout": 100})),
    ] {
        let mut sent = Msg::with_payload(21);
        sent.set("destino", target).unwrap();
        sent.set("opciones", options).unwrap();
        let (sink, msg) = send(&rt, &mut rx, sent.clone()).await;
        assert_eq!(sink, "salida", "{msg}");
        assert_eq!(msg.get("respuesta.payload"), Some(&variant!(42)));
        assert_eq!(msg.get("respuesta._msgid"), sent.get("_msgid"));
        assert_eq!(msg.get("respuesta._event"), Some(&variant!("node:volver")));
        // De la llamada no queda rastro, ni aquí ni allí.
        assert_eq!(msg.get("respuesta._linkSource"), None);
        assert_eq!(msg.get("igual"), Some(&variant!(true)));
        assert_eq!(msg.get("distinto"), Some(&variant!(true)));
        assert_eq!(next(&mut rx).await.0, "completados");
    }
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn the_message_is_copied_when_calling_and_bytes_stay_intact() {
    let all: Vec<u8> = (0..=255).collect();
    let (rt, mut rx) = deploy(quiet_library(
        "const datos = {payload: msg.payload, dentro: {b: new Uint8Array([0, 255, 128])}};
         const llamada = node.linkcall('lento', datos, {clone: msg.clone});
         datos.payload = 'cambiado';
         const r = await llamada;
         msg.payload = r.payload;
         msg.dentro = r.dentro.b;
         msg.tipo = r.payload instanceof Uint8Array;
         msg.id = typeof r._msgid;
         return msg;",
        json!({}),
        vec![],
    ));
    for clone in [true, false] {
        let mut sent = Msg::with_payload(Variant::bytes(all.clone()));
        sent.set("clone", clone).unwrap();
        let (sink, msg) = send(&rt, &mut rx, sent).await;
        assert_eq!(sink, "salida", "{msg}");
        assert_eq!(payload(&msg), Variant::bytes(all.clone()));
        assert_eq!(
            msg.get("dentro"),
            Some(&Variant::bytes(vec![0u8, 255, 128]))
        );
        assert_eq!(msg.get("tipo"), Some(&variant!(true)));
        // Un mensaje sin id recibe uno, como en `node.receive`.
        assert_eq!(msg.get("id"), Some(&variant!("string")));
    }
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
async fn finds_the_target_like_link_call() {
    let mut nodes = vec![json!({"id": "otra", "type": "tab"})];
    for (id, tab, name) in [
        ("cerca", "principal", "repetido fuera"),
        ("lejos", "otra", "repetido fuera"),
        ("gemelo 1", "principal", "gemelo"),
        ("gemelo 2", "principal", "gemelo"),
        ("apagado", "principal", "doblar"),
        ("tapado", "principal", "salida"),
    ] {
        nodes.extend(named(id, tab, name));
    }
    for node in &mut nodes {
        if node["id"] == "apagado" {
            node["d"] = json!(true);
        }
    }
    let (rt, mut rx) = deploy(quiet_library(
        "return node.linkcall(msg.destino, msg);",
        json!({}),
        nodes,
    ));
    let mut call = async |target: &str| {
        let mut sent = Msg::with_payload(4);
        sent.set("destino", target).unwrap();
        send(&rt, &mut rx, sent).await
    };
    for (target, expected) in [
        ("lejos", variant!("lejos")),
        ("repetido fuera", variant!("cerca")),
        ("gemelo 2", variant!("gemelo 2")),
        // El otro que se llama así está deshabilitado.
        ("doblar", variant!(8)),
    ] {
        let (sink, msg) = call(target).await;
        assert_eq!((sink.as_str(), payload(&msg)), ("salida", expected));
    }
    for (target, reason) in [
        ("gemelo", "varios nodos link in"),
        ("nadie", "no se encuentra"),
        ("apagado", "no se encuentra"),
        // Es el id de otro nodo: no se busca por nombre, aunque lo haya.
        ("salida", "no se encuentra"),
        ("__proto__", "no se encuentra"),
    ] {
        let (sink, msg) = call(target).await;
        assert_eq!((sink.as_str(), payload(&msg)), ("errores", variant!(4)));
        assert!(error(&msg).contains(reason), "{}", error(&msg));
        assert_eq!(msg.get("_linkSource"), None);
    }
}

#[tokio::test(start_paused = true)]
async fn bad_arguments_reject_the_promise() {
    let (rt, mut rx) = deploy(quiet_library(
        "const errores = [];
         const destinos = [undefined, null, 7, {}, '', '  '];
         const mensajes = [undefined, null, 'texto', 7, [], true];
         const raros = [new Uint8Array(2), {b: 1n}, {_linkSource: 'raro'}];
         for (const args of [...destinos.map((d) => [d, msg]),
                             ...[...mensajes, ...raros].map((m) => ['doble', m])]) {
             // No lanza: devuelve una promesa que falla.
             const promesa = node.linkcall(...args);
             try { await promesa; errores.push('nada'); }
             catch (e) { errores.push(e instanceof Error ? e.message : 'no es un Error'); }
         }
         return {payload: errores};",
        json!({}),
        vec![],
    ));
    let (sink, msg) = send(&rt, &mut rx, Msg::with_payload(1)).await;
    assert_eq!(sink, "salida", "{msg}");
    let errors = payload(&msg);
    let expected = [vec!["destino"; 6], vec!["mensaje"; 6]].concat();
    let expected = [expected, vec!["objeto", "BigInt", "_linkSource"]].concat();
    let errors = errors.as_array().unwrap();
    assert_eq!(errors.len(), expected.len());
    for (error, reason) in errors.iter().zip(expected) {
        let error = error.as_str().unwrap();
        assert!(error.contains(reason), "«{error}» no habla de «{reason}»");
    }
}

#[tokio::test(start_paused = true)]
async fn no_answer_is_a_timeout() {
    let (rt, mut rx) = deploy(library(
        "return node.linkcall('mudo', {}, msg.opciones);",
        json!({}),
        vec![],
    ));
    for (options, millis) in [
        (variant!(null), 5000),
        (variant!({}), 5000),
        (variant!({"timeout": 0}), 5000),
        (variant!({"timeout": 250}), 250),
        (variant!({"timeout": "250"}), 250),
        // Como en un `setTimeout` de Node.js.
        (variant!({"timeout": -5}), 1),
        (variant!({"timeout": "pronto"}), 1),
        (variant!({"timeout": 1e12}), 1),
    ] {
        let mut sent = Msg::with_payload(1);
        sent.set("opciones", options.clone()).unwrap();
        let started = Instant::now();
        let (sink, msg) = send(&rt, &mut rx, sent).await;
        assert_eq!(
            started.elapsed(),
            Duration::from_millis(millis),
            "{options}"
        );
        // Sin capturar, es un error del nodo con el mensaje que atendía.
        assert_eq!((sink.as_str(), payload(&msg)), ("errores", variant!(1)));
        assert_eq!(error(&msg), "Error: timeout");
        assert_eq!(msg.get("error.source.id"), Some(&variant!("fn")));
    }
    // Un mensaje que falla no se completa.
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn late_and_repeated_answers_are_ignored() {
    let (rt, mut rx) = deploy(quiet_library(
        "try {
             const r = await node.linkcall(msg.destino, msg, {timeout: 1000});
             return {payload: r.payload};
         } catch (e) { return {payload: e.message}; }",
        json!({}),
        vec![
            link_in("eco", "", "repite"),
            function(
                "repite",
                "return [[1, 2, 3].map((n) => ({...msg, payload: n}))];",
                "volver",
            ),
        ],
    ));
    let mut late = Msg::with_payload("tarde");
    late.set("destino", "lento").unwrap();
    late.set("delay", 3000).unwrap();
    let (_, msg) = send(&rt, &mut rx, late).await;
    assert_eq!(payload(&msg), variant!("timeout"));
    assert_quiet(&mut rx).await;

    for _ in 0..3 {
        let mut repeated = Msg::with_payload(0);
        repeated.set("destino", "eco").unwrap();
        let (_, msg) = send(&rt, &mut rx, repeated).await;
        assert_eq!(payload(&msg), variant!(1));
    }
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn calls_nest_with_other_functions_and_link_calls() {
    let link_call = |id: &str, target: &str, to: &str| {
        json!({"id": id, "type": "link call", "z": "biblioteca", "links": [target],
            "linkType": "static", "timeout": "30", "wires": [[to]]})
    };
    // fn → A (function que llama) → B (link call) → C (function que llama) → doble
    let (rt, mut rx) = deploy(quiet_library(
        "return node.linkcall('A', msg);",
        json!({}),
        vec![
            link_in("A", "", "fA"),
            function(
                "fA",
                "const r = await node.linkcall('B', msg); r.payload += 1; r.pila = r._linkSource.map((s) => s.node); return r;",
                "volver",
            ),
            link_in("B", "", "cB"),
            link_call("cB", "C", "volver"),
            link_in("C", "", "fC"),
            function(
                "fC",
                "msg.payload += 0.5; msg.honda = msg._linkSource.map((s) => s.node);
                 return node.linkcall('doble', msg);",
                "volver",
            ),
        ],
    ));
    let (sink, msg) = send(&rt, &mut rx, Msg::with_payload(4)).await;
    assert_eq!(
        (sink.as_str(), payload(&msg)),
        ("salida", variant!(10)),
        "{msg}"
    );
    assert_eq!(msg.get("honda"), Some(&variant!(["fn", "fA", "cB"])));
    assert_eq!(msg.get("pila"), Some(&variant!(["fn"])));
    assert_eq!(msg.get("_linkSource"), None);
}

#[tokio::test(start_paused = true)]
async fn several_calls_at_once() {
    let (rt, mut rx) = deploy(quiet_library(
        "const llamadas = [];
         for (let n = 0; n < 40; n++) {
             llamadas.push(node.linkcall('apunta', {payload: n, delay: (40 - n) * 10}));
         }
         const mudas = Promise.allSettled([node.linkcall('mudo', msg, {timeout: 900}), node.linkcall('nadie', msg)]);
         const todas = (await Promise.all(llamadas)).map((r) => r.payload);
         return {payload: todas, llegada: flow.get('llegada'), mudas: (await mudas).map((r) => r.status)};",
        json!({"z": "biblioteca"}),
        vec![
            link_in("apunta", "", "apuntar"),
            function(
                "apuntar",
                "flow.set('llegada', [...(flow.get('llegada') || []), msg.payload]); return msg;",
                "espera",
            ),
        ],
    ));
    let started = Instant::now();
    let (sink, msg) = send(&rt, &mut rx, Msg::new()).await;
    assert_eq!(sink, "salida", "{msg}");
    // Esperan a la vez, y no una detrás de otra.
    assert_eq!(started.elapsed(), Duration::from_millis(900));
    let order: Vec<i64> = (0..40).collect();
    assert_eq!(payload(&msg), variant!(order));
    // Salen en el orden en que se hacen.
    assert_eq!(msg.get("llegada"), Some(&variant!(order)));
    assert_eq!(msg.get("mudas"), Some(&variant!(["rejected", "rejected"])));
}

#[tokio::test(start_paused = true)]
async fn without_await_the_call_goes_on_and_a_failure_is_harmless() {
    let (rt, mut rx) = deploy(quiet_library(
        "node.linkcall('nadie', msg);
         node.linkcall('mudo', msg, {timeout: 100});
         node.linkcall('', msg);
         node.linkcall('doble', msg).then((r) => node.send({payload: ['luego', r.payload]}));
         return msg;",
        json!({}),
        vec![],
    ));
    for n in 1..=3 {
        // La respuesta llega con el mensaje ya terminado.
        let mut got = vec![payload(&send(&rt, &mut rx, Msg::with_payload(n)).await.1)];
        got.push(payload(&next(&mut rx).await.1));
        assert_eq!(got, [variant!(n), variant!(["luego", n * 2])]);
        assert_quiet(&mut rx).await;
    }
}

#[tokio::test(start_paused = true)]
async fn works_from_timers() {
    let (rt, mut rx) = deploy(quiet_library(
        "setTimeout(async () => {
             const r = await node.linkcall('doble', msg);
             node.send({payload: r.payload});
             try { await node.linkcall('mudo', msg, {timeout: 500}); } catch (e) { node.error(e, msg); }
         }, 1000);
         // El error de este temporizador va al log.
         setTimeout(() => node.linkcall('nadie', msg), 100);",
        json!({}),
        vec![],
    ));
    let started = Instant::now();
    let (sink, msg) = send(&rt, &mut rx, Msg::with_payload(5)).await;
    assert_eq!((sink.as_str(), payload(&msg)), ("salida", variant!(10)));
    assert_eq!(started.elapsed(), Duration::from_secs(1));
    let (sink, msg) = next(&mut rx).await;
    assert_eq!((sink.as_str(), payload(&msg)), ("errores", variant!(5)));
    assert_eq!(error(&msg), "Error: timeout");
    assert_eq!(started.elapsed(), Duration::from_millis(1500));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn start_and_stop_code_do_not_have_it() {
    let (rt, mut rx) = deploy(quiet_library(
        "return {payload: [global.get('inicio'), typeof node.linkcall]};",
        json!({"initialize": "global.set('inicio', typeof node.linkcall);",
            "finalize": "global.set('fin', typeof node.linkcall);"}),
        vec![],
    ));
    let (_, msg) = send(&rt, &mut rx, Msg::new()).await;
    assert_eq!(payload(&msg), variant!(["undefined", "function"]));
    let global = rt.global_context();
    rt.shutdown().await;
    assert_eq!(global.get("fin"), Some(variant!("undefined")));
}

#[tokio::test(start_paused = true)]
async fn a_flow_that_calls_itself_times_out() {
    // El `function` atiende los mensajes de uno en uno: el de dentro no se
    // atiende hasta que el de fuera se cansa de esperar.
    let (rt, mut rx) = deploy(quiet_library(
        "if (msg.payload === 0) return msg;
         msg.payload--;
         return node.linkcall('yo', msg, {timeout: 2000});",
        json!({"wires": [["volver", "salida"]]}),
        vec![link_in("yo", "", "fn")],
    ));
    let started = Instant::now();
    // Cuando falla el de fuera se atiende el de dentro, y sale; su respuesta ya
    // no la espera nadie. Llegan casi a la vez, por caminos distintos.
    rt.send("fn", Msg::with_payload(1)).await.unwrap();
    let mut got = [next(&mut rx).await, next(&mut rx).await];
    got.sort_by_key(|(sink, _)| sink.clone());
    assert_eq!(started.elapsed(), Duration::from_secs(2));
    assert_eq!(got[0].0, "errores");
    assert_eq!(error(&got[0].1), "Error: timeout");
    assert_eq!(got[1].0, "salida");
    assert_eq!(payload(&got[1].1), variant!(0));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn a_flood_of_recursive_calls_ends() {
    // Con más mensajes de los que caben en la entrada, la llamada ni siquiera
    // puede entrar en el destino: el tiempo máximo cuenta igual.
    const COUNT: usize = 700;
    let (rt, mut rx) = deploy(quiet_library(
        "if (msg.payload === 0) return;
         msg.payload--;
         try { await node.linkcall('yo', msg, {timeout: 100}); } catch (e) { msg.payload = e.message; }
         return msg;",
        json!({}),
        vec![link_in("yo", "", "fn")],
    ));
    let flood = async {
        for _ in 0..COUNT {
            rt.send("fn", Msg::with_payload(1)).await.unwrap();
        }
    };
    let collect = async {
        for _ in 0..COUNT {
            assert_eq!(payload(&next(&mut rx).await.1), variant!("timeout"));
        }
    };
    tokio::join!(flood, collect);
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn stopping_does_not_wait_for_pending_calls() {
    // La parada espera a una llamada que ya no va a contestar nadie.
    let (rt, mut rx) = deploy(quiet_library(
        "globalThis.llamada = node.linkcall('mudo', msg, {timeout: 1e9});
         setInterval(() => node.linkcall('mudo', msg, {timeout: 1e9}).catch(() => {}), 10);
         node.send(msg);
         await llamada;",
        json!({"finalize": "
             const pendiente = llamada.catch((e) => e.message);
             await new Promise((r) => setTimeout(r, 25));
             global.set('fin', await pendiente);"}),
        vec![],
    ));
    send(&rt, &mut rx, Msg::new()).await;
    tokio::time::sleep(Duration::from_millis(105)).await;
    let global = rt.global_context();
    let started = Instant::now();
    rt.shutdown().await;
    assert_eq!(global.get("fin"), Some(variant!("el nodo se está parando")));
    assert_eq!(started.elapsed(), Duration::from_millis(25));

    // Sin código de parada, y también soltándolo en seco.
    for shutdown in [true, false] {
        let (rt, mut rx) = deploy(quiet_library(
            "node.send(msg); await node.linkcall('mudo', msg, {timeout: 1e9});",
            json!({}),
            vec![],
        ));
        send(&rt, &mut rx, Msg::new()).await;
        let started = Instant::now();
        if shutdown {
            rt.shutdown().await;
        } else {
            drop(rt);
        }
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert_quiet_or_closed(&mut rx).await;
    }
}

/// Como `assert_quiet`, con el runtime ya parado: el canal puede cerrarse.
async fn assert_quiet_or_closed(rx: &mut Arrivals) {
    let extra = tokio::time::timeout(Duration::from_secs(3600), rx.recv()).await;
    assert!(!matches!(extra, Ok(Some(_))), "llegó algo: {extra:?}");
}

#[tokio::test(start_paused = true)]
async fn the_timeout_of_the_node_cuts_the_wait() {
    let (rt, mut rx) = deploy(quiet_library(
        "if (msg.payload === 'bien') return node.linkcall('lento', msg);
         await node.linkcall('mudo', msg, {timeout: 20000});",
        json!({"timeout": 1}),
        vec![],
    ));
    // El límite del nodo se mide con el reloj de verdad en los bucles y con el
    // de tokio en las esperas: aquí solo hay espera.
    let started = Instant::now();
    let (sink, msg) = send(&rt, &mut rx, Msg::with_payload("corta")).await;
    assert_eq!(sink, "errores");
    assert!(error(&msg).contains("tiempo máximo de 1 s"), "{msg}");
    assert_eq!(started.elapsed(), Duration::from_secs(1));

    let mut sent = Msg::with_payload("bien");
    sent.set("delay", 500).unwrap();
    let (sink, msg) = send(&rt, &mut rx, sent).await;
    assert_eq!((sink.as_str(), payload(&msg)), ("salida", variant!("bien")));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn answers_for_an_engine_that_was_replaced_are_dropped() {
    let (mut registry, mut rx) = registry();
    let memory_limit = Some(16 * 1024 * 1024);
    function::register(&mut registry, FunctionSettings { memory_limit, ..Default::default() });
    let flow = quiet_library(
        "if (msg.payload === 'llama') {
             node.linkcall('lento', msg).then(() => node.send({payload: 'del motor viejo'}));
             return;
         }
         if (msg.payload === 'llena') {
             globalThis.a = [];
             for (;;) a.push({n: a.length});
         }
         return node.linkcall('doble', msg);",
        json!({}),
        vec![],
    );
    let rt = Runtime::start(&Flow::from_json(&flow.to_string()).unwrap(), &registry).unwrap();
    let mut first = Msg::with_payload("llama");
    first.set("delay", 1000).unwrap();
    rt.send("fn", first).await.unwrap();
    let (sink, msg) = send(&rt, &mut rx, Msg::with_payload("llena")).await;
    assert_eq!(sink, "errores");
    assert!(error(&msg).contains("límite de memoria"), "{msg}");
    // El motor nuevo llama con normalidad, y de lo anterior no llega nada.
    let (sink, msg) = send(&rt, &mut rx, Msg::with_payload(3)).await;
    assert_eq!((sink.as_str(), payload(&msg)), ("salida", variant!(6)));
    assert_quiet(&mut rx).await;
}

#[tokio::test(start_paused = true)]
async fn a_huge_answer_is_a_memory_error() {
    let (mut registry, mut rx) = registry();
    let memory_limit = Some(16 * 1024 * 1024);
    function::register(&mut registry, FunctionSettings { memory_limit, ..Default::default() });
    let flow = quiet_library(
        "return {payload: (await node.linkcall(msg.destino, msg)).payload.length};",
        json!({}),
        // Tres copias de 7 MiB: pasan del límite de quien llama, no del suyo.
        vec![
            link_in("crece", "", "engorda"),
            json!({"id": "engorda", "type": "change", "z": "biblioteca", "wires": [["volver"]], "rules": [
                {"t": "set", "p": "payload", "pt": "msg", "to": "[1]", "tot": "json"},
                {"t": "set", "p": "payload[0]", "pt": "msg", "to": "grande", "tot": "msg"},
                {"t": "set", "p": "payload[1]", "pt": "msg", "to": "grande", "tot": "msg"},
                {"t": "set", "p": "payload[2]", "pt": "msg", "to": "grande", "tot": "msg"},
                {"t": "set", "p": "payload[3]", "pt": "msg", "to": "grande", "tot": "msg"}]}),
        ],
    );
    let rt = Runtime::start(&Flow::from_json(&flow.to_string()).unwrap(), &registry).unwrap();
    for (size, expected) in [(7 << 20, "errores"), (10, "salida"), (7 << 20, "errores")] {
        let mut sent = Msg::with_payload(size);
        sent.set("destino", "crece").unwrap();
        sent.set("grande", Variant::bytes(vec![1u8; size])).unwrap();
        let (sink, msg) = send(&rt, &mut rx, sent).await;
        assert_eq!(sink, expected);
        if sink == "errores" {
            assert!(error(&msg).contains("límite de memoria"), "{}", error(&msg));
        }
    }
    assert_quiet(&mut rx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_flood_of_calls_from_several_functions() {
    const COUNT: i64 = 2000;
    let (rt, mut rx) = deploy(quiet_library(
        "return node.linkcall('doble', msg);",
        json!({"wires": [["fn2"]]}),
        vec![
            json!({"id": "fn2", "type": "function", "z": "principal", "outputs": 1, "wires": [["salida"]],
                "func": "const [a, b] = await Promise.all([node.linkcall('doble', msg), node.linkcall('doblar', msg)]);
                         return {payload: a.payload + b.payload};"}),
        ],
    ));
    let flood = async {
        for n in 0..COUNT {
            rt.send("fn", Msg::with_payload(n)).await.unwrap();
        }
    };
    let collect = async {
        for n in 0..COUNT {
            let (sink, msg) = next(&mut rx).await;
            assert_eq!((sink.as_str(), payload(&msg)), ("salida", variant!(n * 8)));
        }
    };
    let both = async { tokio::join!(flood, collect) };
    let finished = tokio::time::timeout(Duration::from_secs(60), both).await;
    finished.expect("las llamadas se han bloqueado");
    rt.shutdown().await;
}
