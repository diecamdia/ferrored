//! El nodo `csv`, con sus dos intérpretes.
//!
//! El comportamiento de referencia es el de `70-CSV.js` de Node-RED 5.0,
//! con el que se ha contrastado el nodo.

mod common;

use common::{Arrivals, assert_quiet, deploy, next, try_deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use serde_json::{Value, json};

/// Un nodo `csv` con la configuración dada sobre la que trae el editor.
fn csv(config: Value) -> Value {
    let mut node = json!({
        "id": "n", "type": "csv", "z": "tab", "name": "", "spec": "rfc", "sep": ",", "hdrin": "",
        "hdrout": "none", "multi": "one", "ret": "\\r\\n", "temp": "", "skip": "0",
        "strings": true, "include_empty_strings": "", "include_null_values": "",
        "wires": [["out"]]
    });
    for (key, value) in config.as_object().unwrap() {
        node[key] = value.clone();
    }
    json!([
        {"id": "tab", "type": "tab", "label": "Flujo 1"},
        node,
        {"id": "c", "type": "catch", "z": "tab", "scope": null, "wires": [["errores"]]},
        {"id": "e", "type": "status", "z": "tab", "scope": null, "wires": [["estado"]]},
        {"id": "out", "type": "sink", "z": "tab", "wires": []},
        {"id": "estado", "type": "sink", "z": "tab", "wires": []},
        {"id": "errores", "type": "sink", "z": "tab", "wires": []}
    ])
}

/// Lo siguiente que llega que no sea un estado vacío.
async fn arrival(rx: &mut Arrivals) -> (String, Msg) {
    loop {
        let (sink, msg) = next(rx).await;
        if sink != "estado" || msg.get("status.text").is_some() {
            return (sink, msg);
        }
    }
}

async fn output(rx: &mut Arrivals) -> Msg {
    let (sink, msg) = arrival(rx).await;
    assert_eq!(sink, "out", "{msg}");
    msg
}

async fn send(rt: &Runtime, payload: Value) {
    rt.send("n", Msg::with_payload(payload)).await.unwrap();
}

/// El payload y `msg.columns` de la única salida.
async fn convert(config: Value, payload: Value) -> (Value, String) {
    let (rt, mut rx) = deploy(csv(config));
    send(&rt, payload).await;
    let msg = output(&mut rx).await;
    rt.shutdown().await;
    let columns = msg.get("columns").and_then(Variant::as_str).unwrap();
    (msg.get("payload").unwrap().to_json(), columns.to_string())
}

/// Las filas de un texto, en un solo mensaje.
async fn rows(mut config: Value, text: &str) -> Value {
    config["multi"] = json!("mult");
    convert(config, json!(text)).await.0
}

/// El texto CSV de unos objetos.
async fn text(config: Value, payload: Value) -> String {
    convert(config, payload)
        .await
        .0
        .as_str()
        .unwrap()
        .to_string()
}

fn line(text: &str, index: usize, count: usize) -> Msg {
    let mut msg = Msg::with_payload(text);
    msg.set(
        "parts",
        variant!({"id": "s", "index": index, "count": count, "type": "string"}),
    )
    .unwrap();
    msg
}

#[tokio::test(start_paused = true)]
async fn one_message_per_row() {
    let (rt, mut rx) = deploy(csv(json!({"temp": "a,,b"})));
    let msg = Msg::with_payload("1,x,dos\r\n3,x,\"cuatro, 4\"");
    let id = msg.get("_msgid").cloned().unwrap();
    rt.send("n", msg).await.unwrap();
    let first = output(&mut rx).await;
    assert_eq!(first.get("payload"), Some(&variant!({"a": 1, "b": "dos"})));
    assert_eq!(first.get("columns"), Some(&variant!("a,b")));
    assert_eq!(first.get("parts.id"), Some(&id));
    assert_eq!(first.get("parts.index"), Some(&variant!(0)));
    assert_eq!(first.get("parts.count"), Some(&variant!(2)));
    let second = output(&mut rx).await;
    assert_eq!(
        second.get("payload"),
        Some(&variant!({"a": 3, "b": "cuatro, 4"}))
    );
    assert_eq!(second.get("parts.index"), Some(&variant!(1)));
    assert_eq!(second.get("complete"), None);
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn header_separator_and_quotes() {
    for spec in ["rfc", ""] {
        let config = json!({"spec": spec, "hdrin": "true", "sep": ";", "multi": "mult"});
        let text = "nombre;\"kg; peso\"\n\"dice \"\"hola\"\"\";1.5\n\"dos\nlíneas\";-2\n";
        let (payload, columns) = convert(config, json!(text)).await;
        assert_eq!(
            payload,
            json!([
                {"nombre": "dice \"hola\"", "kg; peso": 1.5},
                {"nombre": "dos\nlíneas", "kg; peso": -2}
            ]),
            "{spec}"
        );
        assert_eq!(columns, "nombre,kg; peso", "{spec}");
    }
    // Un tabulador se escribe `\t` en el editor.
    assert_eq!(
        rows(json!({"sep": "\\t"}), "1\t2").await,
        json!([{"col1": 1, "col2": 2}])
    );
}

#[tokio::test(start_paused = true)]
async fn numbers_and_strings() {
    let data = "1,-2.5,1e3,007,+34,0x1F,x";
    let columns = |values: Value| {
        let values = values.as_array().unwrap().clone().into_iter();
        let object = values
            .enumerate()
            .map(|(i, v)| (format!("col{}", i + 1), v));
        json!([object.collect::<serde_json::Map<_, _>>()])
    };
    assert_eq!(
        rows(json!({"strings": "true"}), data).await,
        columns(json!([1, -2.5, 1000, "007", "+34", 31, "x"]))
    );
    assert_eq!(
        rows(json!({"spec": ""}), data).await,
        columns(json!([1, -2.5, 1000, "007", "+34", "0x1F", "x"]))
    );
    assert_eq!(
        rows(json!({"strings": false}), data).await,
        columns(json!(["1", "-2.5", "1e3", "007", "+34", "0x1F", "x"]))
    );
}

#[tokio::test(start_paused = true)]
async fn empty_strings_and_null_values() {
    for spec in ["rfc", ""] {
        let config = |empty: bool, nulls: bool| {
            json!({"spec": spec, "temp": "a,b,c,d", "include_empty_strings": empty,
                   "include_null_values": nulls})
        };
        let data = "1,,\"\",4";
        assert_eq!(
            rows(config(false, false), data).await,
            json!([{"a": 1, "d": 4}])
        );
        assert_eq!(
            rows(config(true, false), data).await,
            json!([{"a": 1, "c": "", "d": 4}])
        );
        assert_eq!(
            rows(config(false, true), data).await,
            json!([{"a": 1, "b": null, "d": 4}])
        );
    }
}

#[tokio::test(start_paused = true)]
async fn skips_lines() {
    let config = |spec: &str, skip: Value| json!({"spec": spec, "skip": skip, "temp": "a"});
    assert_eq!(
        rows(config("rfc", json!("2")), "x\ny\n1\n2").await,
        json!([{"a": 1}, {"a": 2}])
    );
    assert_eq!(
        rows(config("", json!(2)), "x\r\ny\r\n1\r\n2").await,
        json!([{"a": 1}, {"a": 2}])
    );
    // Como en Node-RED, con `rfc` un `\r\n` cuenta como dos líneas.
    assert_eq!(
        rows(config("rfc", json!(2)), "x\r\ny\r\n1").await,
        json!([{"a": "y"}, {"a": 1}])
    );
}

#[tokio::test(start_paused = true)]
async fn a_file_line_by_line() {
    for spec in ["rfc", ""] {
        // Las líneas de un fichero, con cabecera, en un mensaje por fila.
        let (rt, mut rx) = deploy(csv(json!({"spec": spec, "hdrin": true})));
        for (i, text) in ["a,b", "1,2", "3,4"].iter().enumerate() {
            rt.send("n", line(text, i, 3)).await.unwrap();
        }
        let first = output(&mut rx).await;
        assert_eq!(first.get("payload"), Some(&variant!({"a": 1, "b": 2})));
        assert_eq!(first.get("parts.index"), Some(&variant!(0)));
        assert_eq!(first.get("parts.count"), Some(&variant!(2)));
        assert_eq!(first.get("complete"), None);
        let last = output(&mut rx).await;
        assert_eq!(last.get("payload"), Some(&variant!({"a": 3, "b": 4})));
        assert_eq!(last.get("parts.index"), Some(&variant!(1)));
        assert_eq!(last.get("complete"), Some(&variant!(true)));
        rt.shutdown().await;

        // Y todas juntas, cuando llega la última.
        let (rt, mut rx) = deploy(csv(json!({"spec": spec, "hdrin": true, "multi": "mult"})));
        for (i, text) in ["a,b", "1,2", "3,4"].iter().enumerate() {
            rt.send("n", line(text, i, 3)).await.unwrap();
        }
        let all = output(&mut rx).await;
        assert_eq!(
            all.get("payload"),
            Some(&variant!([{"a": 1, "b": 2}, {"a": 3, "b": 4}]))
        );
        assert_eq!(all.get("columns"), Some(&variant!("a,b")));
        assert_eq!(all.get("parts"), None);
        rt.shutdown().await;

        // Una última línea sin datos avisa de que ya no hay más.
        let (rt, mut rx) = deploy(csv(json!({"spec": spec, "temp": "a"})));
        rt.send("n", line("", 1, 2)).await.unwrap();
        let end = output(&mut rx).await;
        assert_eq!(end.get("complete"), Some(&variant!(true)));
        assert_eq!(end.get("payload"), None);
        rt.shutdown().await;
    }
}

#[tokio::test(start_paused = true)]
async fn objects_to_text() {
    for spec in ["rfc", ""] {
        let config = |temp: &str| json!({"spec": spec, "temp": temp, "sep": ";", "hdrout": "all"});
        let data = json!([
            {"a": 1, "b": "x;y", "c": true},
            {"b": "dice \"no\"", "a": 2.5},
            {"a": {"n": 1}, "b": "l\nm"}
        ]);
        assert_eq!(
            text(config("b,a"), data).await,
            "b;a\r\n\"x;y\";1\r\n\"dice \"\"no\"\"\";2.5\r\n\"l\nm\";\"{\"\"n\"\":1}\"\r\n",
            "{spec}"
        );
        // Sin columnas, las claves del primer objeto.
        assert_eq!(
            text(config(""), json!({"x": 1, "y": "dos"})).await,
            "x;y\r\n1;dos\r\n",
            "{spec}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn arrays_to_text() {
    for spec in ["rfc", ""] {
        let config = json!({"spec": spec, "ret": "\\n"});
        assert_eq!(
            text(config.clone(), json!([1, "a,b", true])).await,
            "1,\"a,b\",true\n"
        );
        assert_eq!(
            text(config, json!([[1, 2], ["x", "y"]])).await,
            "1,2\nx,y\n"
        );
    }
    // Sin `ret`, cada intérprete tiene su final de línea.
    assert_eq!(text(json!({"ret": ""}), json!([1])).await, "1\r\n");
    assert_eq!(
        text(json!({"ret": "", "spec": ""}), json!([1])).await,
        "1\n"
    );
}

#[tokio::test(start_paused = true)]
async fn header_once_until_reset_and_columns_from_the_message() {
    for spec in ["rfc", ""] {
        let (rt, mut rx) = deploy(csv(json!({"spec": spec, "hdrout": "once", "ret": "\\n"})));
        let row = |reset: bool| {
            let mut msg = Msg::with_payload(json!({"a": 1, "b": 2}));
            msg.set("columns", "b,a").unwrap();
            if reset {
                msg.set("reset", true).unwrap();
            }
            msg
        };
        for (reset, expected) in [
            (false, "b,a\n2,1\n"),
            (false, "2,1\n"),
            (true, "b,a\n2,1\n"),
        ] {
            rt.send("n", row(reset)).await.unwrap();
            let msg = output(&mut rx).await;
            assert_eq!(msg.get("payload"), Some(&variant!(expected)), "{spec}");
            assert_eq!(msg.get("columns"), Some(&variant!("b,a")));
        }
        // Un `reset` sin payload no sale; un mensaje sin payload, sí.
        let mut reset = Msg::new();
        reset.set("reset", true).unwrap();
        rt.send("n", reset).await.unwrap();
        let mut plain = Msg::new();
        plain.set("topic", "sin payload").unwrap();
        rt.send("n", plain).await.unwrap();
        assert_eq!(
            output(&mut rx).await.get("topic"),
            Some(&variant!("sin payload"))
        );
        rt.send("n", row(false)).await.unwrap();
        assert_eq!(
            output(&mut rx).await.get("payload"),
            Some(&variant!("b,a\n2,1\n"))
        );
        rt.shutdown().await;
    }
    // `hdrout` era un booleano en los flujos antiguos.
    assert_eq!(
        text(
            json!({"hdrout": true, "spec": null, "ret": "\\n"}),
            json!({"a": 1})
        )
        .await,
        "a\n1\n"
    );
}

#[tokio::test(start_paused = true)]
async fn bytes_in_a_cell_are_text_but_not_a_payload() {
    let (rt, mut rx) = deploy(csv(json!({"temp": "a,b", "ret": "\\n"})));
    let mut msg = Msg::new();
    msg.set("payload.a", Variant::bytes("ñ,".as_bytes()))
        .unwrap();
    msg.set("payload.b", 1).unwrap();
    rt.send("n", msg).await.unwrap();
    assert_eq!(
        output(&mut rx).await.get("payload"),
        Some(&variant!("\"ñ,\",1\n"))
    );
    let data = Variant::bytes(&b"a,b\xff"[..]);
    rt.send("n", Msg::with_payload(data.clone())).await.unwrap();
    let (sink, msg) = arrival(&mut rx).await;
    assert_eq!(sink, "errores");
    assert_eq!(msg.get("payload"), Some(&data));
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn errors_reach_catch() {
    // Una cabecera mal formada: estado rojo y error, solo con `rfc`.
    let (rt, mut rx) = deploy(csv(json!({"hdrin": true})));
    send(&rt, json!("a,b\"c\n1,2")).await;
    let mut sinks = Vec::new();
    for _ in 0..2 {
        let (sink, msg) = arrival(&mut rx).await;
        if sink == "estado" {
            assert_eq!(msg.get("status.fill"), Some(&variant!("red")));
        } else {
            assert_eq!(msg.get("payload"), Some(&variant!("a,b\"c\n1,2")));
            assert_eq!(msg.get("error.source.id"), Some(&variant!("n")));
        }
        sinks.push(sink);
    }
    sinks.sort();
    assert_eq!(sinks, ["errores", "estado"]);
    rt.shutdown().await;

    for bad in [
        json!(null),
        json!([{"a": 1}, null]),
        json!([{"a": 1}, 2]),
        json!([[1], 2]),
    ] {
        for spec in ["rfc", ""] {
            let (rt, mut rx) = deploy(csv(json!({"spec": spec})));
            send(&rt, bad.clone()).await;
            assert_eq!(arrival(&mut rx).await.0, "errores", "{bad}");
            rt.shutdown().await;
        }
    }

    // Un número es un error con `rfc` y un aviso en el log sin él.
    let (rt, mut rx) = deploy(csv(json!({})));
    send(&rt, json!(5)).await;
    let sinks = [arrival(&mut rx).await.0, arrival(&mut rx).await.0];
    assert!(sinks.contains(&"errores".to_string()), "{sinks:?}");
    rt.shutdown().await;
    let (rt, mut rx) = deploy(csv(json!({"spec": ""})));
    send(&rt, json!(5)).await;
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn invalid_config_fails_the_deploy() {
    assert!(try_deploy(csv(json!({}))).is_ok());
    for bad in [
        json!({"spec": "excel"}),
        json!({"hdrout": "twice"}),
        json!({"multi": "many"}),
        json!({"skip": "dos"}),
        json!({"skip": -1}),
        json!({"temp": "a,\"b"}),
        json!({"strings": "quizá"}),
    ] {
        assert!(try_deploy(csv(bad.clone())).is_err(), "{bad}");
    }
    // El intérprete antiguo admite cualquier plantilla.
    assert!(try_deploy(csv(json!({"spec": "", "temp": "a,\"b"}))).is_ok());
}
