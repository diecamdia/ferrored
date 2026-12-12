//! Datos binarios de extremo a extremo: por los nodos de serie, por el
//! contexto y a través del nodo `function`, donde son `Uint8Array`.

mod common;

use common::{assert_quiet, deploy, next, try_deploy};
use ferrored::{Bytes, Msg, Variant, variant};
use serde_json::{Value, json};

fn bytes(data: &'static [u8]) -> Variant {
    Variant::bytes(data)
}

/// Un nodo function «fn» conectado a «out», con un catch que lleva a «errores».
fn function_flow(func: &str) -> Value {
    json!([
        {"id": "tab", "type": "tab"},
        {"id": "fn", "type": "function", "z": "tab", "func": func, "wires": [["out"]]},
        {"id": "c", "type": "catch", "z": "tab", "wires": [["errores"]]},
        {"id": "out", "type": "sink", "z": "tab", "wires": []},
        {"id": "errores", "type": "sink", "z": "tab", "wires": []}
    ])
}

#[tokio::test(start_paused = true)]
async fn bytes_flow_through_builtin_nodes() {
    let (rt, mut rx) = deploy(json!([
        {"id": "in", "type": "inject", "wires": [["ch"]],
         "props": [{"p": "payload"}, {"p": "saludo", "v": "\"hola\"", "vt": "bin"}],
         "payload": "[0, 255, 16]", "payloadType": "bin"},
        {"id": "ch", "type": "change", "wires": [["sw"]], "rules": [
            {"t": "set", "p": "copia", "pt": "msg", "to": "payload", "tot": "msg"},
            {"t": "move", "p": "saludo", "pt": "msg", "to": "datos.saludo", "tot": "msg"}
        ]},
        {"id": "sw", "type": "switch", "property": "datos.saludo", "propertyType": "msg",
         "checkall": "true", "wires": [["buffer"], ["texto"], ["igual"], ["lleno"], ["vacio"]],
         "rules": [
            {"t": "istype", "v": "buffer", "vt": "buffer"},
            {"t": "istype", "v": "string", "vt": "string"},
            {"t": "eq", "v": "hola", "vt": "str"},
            {"t": "nempty"},
            {"t": "empty"}
        ]},
        {"id": "buffer", "type": "sink", "wires": []},
        {"id": "texto", "type": "sink", "wires": []},
        {"id": "igual", "type": "sink", "wires": []},
        {"id": "lleno", "type": "sink", "wires": []},
        {"id": "vacio", "type": "sink", "wires": []}
    ]));

    rt.send("in", Msg::new()).await.unwrap();
    let mut got = [next(&mut rx).await, next(&mut rx).await, next(&mut rx).await];
    got.sort_by_key(|(sink, _)| sink.clone());
    let sinks: Vec<&str> = got.iter().map(|(sink, _)| sink.as_str()).collect();
    assert_eq!(sinks, ["buffer", "igual", "lleno"]);
    assert_quiet(&mut rx).await;

    let msg = &got[0].1;
    assert_eq!(msg.get("payload"), Some(&bytes(&[0, 255, 16])));
    assert_eq!(msg.get("datos.saludo"), Some(&bytes(b"hola")));
    assert_eq!(msg.get("saludo"), None);
    // Ni copiar la propiedad ni repartir el mensaje por tres salidas han
    // duplicado los datos: todas las copias apuntan a la misma memoria.
    let address = |msg: &Msg, path: &str| msg.get(path).and_then(Variant::as_bytes).map(|b: &Bytes| b.as_ptr());
    let original = address(msg, "payload");
    assert!(original.is_some());
    assert_eq!(address(msg, "copia"), original);
    assert_eq!(address(&got[1].1, "payload"), original);
    assert_eq!(address(&got[2].1, "copia"), original);
}

#[tokio::test(start_paused = true)]
async fn function_sees_bytes_as_uint8array() {
    let (rt, mut rx) = deploy(function_flow(
        "const entrada = msg.payload;
         const texto = new TextDecoder().decode(entrada);
         msg.info = {
             esUint8Array: entrada instanceof Uint8Array,
             largo: entrada.length,
             primero: entrada[0],
             texto,
             copiaEsBytes: RED.util.cloneMessage(msg).payload instanceof Uint8Array,
         };
         msg.payload = new TextEncoder().encode(texto.toUpperCase() + ' ñ');
         msg.trozo = entrada.subarray(1, 3);
         msg.buffer = new Uint8Array([1, 2, 3]).buffer;
         msg.vacio = new Uint8Array(0);
         msg.anidado = {lista: [entrada, 'texto']};
         msg.otros = new Uint16Array([1, 2]);
         return msg;",
    ));

    rt.send("fn", Msg::with_payload(bytes(b"hola"))).await.unwrap();
    let (at, msg) = next(&mut rx).await;
    assert_eq!(at, "out");
    assert_eq!(
        msg.get("info"),
        Some(&variant!({"esUint8Array": true, "largo": 4, "primero": 104, "texto": "hola",
                        "copiaEsBytes": true}))
    );
    assert_eq!(msg.get("payload"), Some(&bytes("HOLA ñ".as_bytes())));
    assert_eq!(msg.get("trozo"), Some(&bytes(b"ol")));
    assert_eq!(msg.get("buffer"), Some(&bytes(&[1, 2, 3])));
    assert_eq!(msg.get("vacio"), Some(&bytes(b"")));
    assert_eq!(msg.get("anidado.lista[0]"), Some(&bytes(b"hola")));
    assert_eq!(msg.get("anidado.lista[1]"), Some(&variant!("texto")));
    // Solo los arrays de bytes son bytes; el resto de arrays tipados salen
    // como los serializaría JSON.
    assert_eq!(msg.get("otros"), Some(&variant!({"0": 1, "1": 2})));
}

#[tokio::test(start_paused = true)]
async fn context_keeps_bytes() {
    let (rt, mut rx) = deploy(function_flow(
        "const antes = global.get('semilla');
         context.set('ultimo', msg.payload);
         const guardado = context.get('ultimo');
         guardado[0] = 0; // es una copia: lo guardado no cambia
         global.set('eco', context.get('ultimo'));
         msg.payload = {semilla: antes instanceof Uint8Array ? antes.length : null,
                        guardado: context.get('ultimo')[0]};
         return msg;",
    ));
    let global = rt.global_context();
    global.set("semilla", bytes(&[9, 9])).unwrap();

    rt.send("fn", Msg::with_payload(bytes(&[7, 8]))).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!({"semilla": 2, "guardado": 7})));
    assert_eq!(global.get("eco"), Some(bytes(&[7, 8])));
}

#[tokio::test(start_paused = true)]
async fn js_values_convert_like_json() {
    let (rt, mut rx) = deploy(function_flow(
        "const raro = {};
         Object.defineProperty(raro, 'oculto', {value: 1, enumerable: false});
         raro.visible = 2;
         return {payload: {
             fecha: new Date(0),
             entero: 42, decimal: 1.5, grande: 2 ** 53, negativo: -7, menosCero: -0,
             nan: NaN, infinito: Infinity,
             indefinido: undefined, funcion() {}, simbolo: Symbol('s'),
             lista: [1, undefined, () => 1, null],
             raro,
             conToJSON: {toJSON() { return {toJSON() { return 'no'; }, a: 1}; }},
             profundo: {a: {b: {c: [[['fondo']]]}}},
             ['__proto__']: {contaminado: true},
             unicode: 'ñ 😀',
         }};",
    ));

    rt.send("fn", Msg::new()).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(
        msg.get("payload"),
        Some(&variant!({
            "fecha": "1970-01-01T00:00:00.000Z",
            "entero": 42, "decimal": 1.5, "grande": 9007199254740992.0, "negativo": -7, "menosCero": 0,
            "nan": null, "infinito": null,
            "lista": [1, null, null, null],
            "raro": {"visible": 2},
            "conToJSON": {"a": 1},
            "profundo": {"a": {"b": {"c": [[["fondo"]]]}}},
            "__proto__": {"contaminado": true},
            "unicode": "ñ 😀",
        }))
    );
}

#[tokio::test(start_paused = true)]
async fn rust_values_reach_js_intact() {
    let (rt, mut rx) = deploy(function_flow(
        "const p = msg.payload;
         msg.payload = {
             tipos: [typeof p.entero, typeof p.grande, typeof p.texto, typeof p.si, p.nulo === null,
                     Array.isArray(p.lista), p.bin instanceof Uint8Array],
             suma: p.entero + p.decimal,
             grande: p.grande === 1700000000000,
             // Una clave __proto__ es un dato más: no cambia el prototipo.
             proto: Object.getPrototypeOf(p.trampa) === Object.prototype,
             propia: Object.keys(p.trampa),
             contaminado: ({}).contaminado === undefined,
         };
         return msg;",
    ));

    let mut payload = variant!({
        "entero": 40, "decimal": 2.5, "grande": 1700000000000u64, "texto": "t", "si": true,
        "nulo": null, "lista": [1, 2], "trampa": {"__proto__": {"contaminado": true}},
    });
    payload.as_object_mut().unwrap().insert("bin".into(), bytes(b"x"));
    rt.send("fn", Msg::with_payload(payload)).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(
        msg.get("payload"),
        Some(&variant!({
            "tipos": ["number", "number", "string", "boolean", true, true, true],
            "suma": 42.5, "grande": true, "proto": true, "propia": ["__proto__"], "contaminado": true,
        }))
    );
}

#[tokio::test(start_paused = true)]
async fn unsendable_values_are_errors() {
    let (rt, mut rx) = deploy(function_flow(
        "switch (msg.payload) {
             case 'circular': { const a = {}; a.yo = {dentro: a}; return {payload: a}; }
             case 'compartido': { const hoja = {n: 1}; return {payload: [hoja, hoja, {hoja}]}; }
             case 'bigint': return {payload: 10n};
             case 'bytes': return new Uint8Array(2);
             case 'contexto': context.set('a', {f: 1n}); return msg;
             case 'anidado': { let v = 1; for (let i = 0; i < 500; i++) v = [v]; return {payload: v}; }
             case 'lote': node.send([{payload: 'no debe salir'}, {payload: 1n}]); return null;
         }",
    ));

    for (case, expected) in [
        ("circular", "circular"),
        ("bigint", "BigInt"),
        ("bytes", "no es un mensaje"),
        ("contexto", "BigInt"),
        ("anidado", "demasiado anidada"),
        ("lote", "BigInt"),
    ] {
        rt.send("fn", Msg::with_payload(case)).await.unwrap();
        let (at, msg) = next(&mut rx).await;
        let text = msg.get("error.message").and_then(Variant::as_str).unwrap_or_default().to_string();
        assert_eq!(at, "errores", "{case}: {msg}");
        assert!(text.contains(expected), "{case}: {text}");
    }

    // Repetir un mismo objeto no es un ciclo.
    rt.send("fn", Msg::with_payload("compartido")).await.unwrap();
    let (at, msg) = next(&mut rx).await;
    assert_eq!(at, "out");
    assert_eq!(msg.get("payload"), Some(&variant!([{"n": 1}, {"n": 1}, {"hoja": {"n": 1}}])));
    assert_quiet(&mut rx).await;
}

#[test]
fn invalid_binary_config_fails_to_deploy() {
    let deploy = |payload: &str| {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let _guard = rt.enter();
        try_deploy(json!([{"id": "in", "type": "inject", "name": "binario",
                           "payload": payload, "payloadType": "bin", "wires": [[]]}]))
        .map(drop)
        .map_err(|e| format!("{e:#}"))
    };
    assert!(deploy("[1, 2, 3]").is_ok());
    let error = deploy("[1, 300]").unwrap_err();
    assert!(error.contains("binario") && error.contains("entre 0 y 255"), "{error}");
    assert!(deploy("no es json").is_err());
}
