//! El nodo `trigger`: primer y segundo valor con sus tipos, esperas,
//! `extend`, `msg.delay`, repetición, espera indefinida, reset, topics,
//! segunda salida, estado, errores y bytes.
//!
//! El comportamiento de referencia es el de `89-trigger.js` de Node-RED 4.x.
//! El reloj de tokio va en pausa, así que las esperas son exactas.

mod common;

use std::time::Duration;

use common::{Arrivals, assert_quiet, deploy, next, try_deploy};
use ferrored::{Msg, Variant, variant};
use serde_json::{Value, json};
use tokio::time::Instant;

/// Un `trigger` con la configuración que exporta el editor por defecto,
/// cambiada con `config`, conectado a un sink (y a otro, si tiene dos salidas).
fn trigger(config: Value) -> Value {
    let mut node = json!({
        "id": "t", "type": "trigger", "name": "", "op1": "1", "op2": "0",
        "op1type": "str", "op2type": "str", "duration": "250", "extend": false,
        "overrideDelay": false, "units": "ms", "reset": "", "bytopic": "all",
        "topic": "topic", "outputs": 1, "wires": [["out"]]
    });
    for (key, value) in config.as_object().unwrap() {
        node[key] = value.clone();
    }
    json!([
        node,
        {"id": "out", "type": "sink", "wires": []},
        {"id": "out2", "type": "sink", "wires": []}
    ])
}

fn with_topic(payload: impl Into<Variant>, topic: &str) -> Msg {
    let mut msg = Msg::with_payload(payload);
    msg.set("topic", topic).unwrap();
    msg
}

/// El siguiente mensaje: a qué sink llega, su payload y cuándo, desde `t0`.
async fn arrival(rx: &mut Arrivals, t0: Instant) -> (String, Variant, Duration) {
    let (to, msg) = next(rx).await;
    (
        to,
        msg.get("payload").cloned().unwrap_or_default(),
        t0.elapsed(),
    )
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[tokio::test(start_paused = true)]
async fn sends_op1_then_op2_and_ignores_messages_meanwhile() {
    let (rt, mut rx) = deploy(trigger(json!({})));
    let t0 = Instant::now();
    rt.send("t", with_topic("x", "tema")).await.unwrap();
    assert_eq!(
        arrival(&mut rx, t0).await,
        ("out".into(), variant!("1"), ms(0))
    );
    tokio::time::sleep(ms(100)).await;
    rt.send("t", Msg::with_payload("ignorado")).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    // El segundo mensaje es una copia del primero, con el otro payload.
    assert_eq!(msg.get("payload"), Some(&variant!("0")));
    assert_eq!(msg.get("topic"), Some(&variant!("tema")));
    assert_eq!(t0.elapsed(), ms(250));
    assert_quiet(&mut rx).await;

    // Acabada la espera, otro mensaje vuelve a disparar.
    let t0 = Instant::now();
    rt.send("t", Msg::with_payload("otra vez")).await.unwrap();
    assert_eq!(
        arrival(&mut rx, t0).await,
        ("out".into(), variant!("1"), ms(0))
    );
    assert_eq!(
        arrival(&mut rx, t0).await,
        ("out".into(), variant!("0"), ms(250))
    );
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn typed_values() {
    let cases = [
        (
            json!({"op1": "5", "op1type": "num", "op2": "{\"a\":[1]}", "op2type": "json"}),
            variant!(5),
            variant!({"a": [1]}),
        ),
        (
            json!({"op1": "true", "op1type": "bool", "op2": "false", "op2type": "bool"}),
            variant!(true),
            variant!(false),
        ),
        // Los flujos antiguos guardan `val` y el tipo se deduce del texto.
        (
            json!({"op1": "null", "op1type": "val", "op2": "false", "op2type": "val"}),
            variant!(null),
            variant!(false),
        ),
        (
            json!({"op1": "", "op1type": "", "op2": "", "op2type": ""}),
            variant!("1"),
            variant!("0"),
        ),
        (
            json!({"op1": "[104,105]", "op1type": "bin", "op2": "{{topic}}: {{payload}} & <{{{topic}}}>",
                "op2type": "str"}),
            Variant::bytes(&b"hi"[..]),
            variant!("t: original & <t>"),
        ),
        (
            json!({"op1": "", "op1type": "pay", "op2": "", "op2type": "pay"}),
            variant!("original"),
            variant!("original"),
        ),
    ];
    for (config, first, second) in cases {
        let (rt, mut rx) = deploy(trigger(config.clone()));
        rt.send("t", with_topic("original", "t")).await.unwrap();
        assert_eq!(
            next(&mut rx).await.1.get("payload"),
            Some(&first),
            "{config}"
        );
        assert_eq!(
            next(&mut rx).await.1.get("payload"),
            Some(&second),
            "{config}"
        );
        rt.shutdown().await;
    }
}

#[tokio::test(start_paused = true)]
async fn dates_env_and_context() {
    let (rt, mut rx) = deploy(trigger(json!({
        "op1": "1", "op1type": "date", "op2": "PATH", "op2type": "env"
    })));
    rt.send("t", Msg::new()).await.unwrap();
    let first = next(&mut rx).await.1;
    assert!(first.get("payload").and_then(Variant::as_u64).unwrap() > 1_600_000_000_000);
    assert_eq!(
        next(&mut rx).await.1.get("payload"),
        Some(&variant!(std::env::var("PATH").unwrap_or_default()))
    );
    rt.shutdown().await;

    // El contexto del segundo valor se lee al terminar la espera.
    let (rt, mut rx) = deploy(json!([
        {"id": "tab", "type": "tab", "label": "Flujo 1"},
        {"id": "t", "type": "trigger", "z": "tab", "op1": "estado", "op1type": "global",
         "op2": "estado", "op2type": "flow", "duration": "1", "units": "s", "extend": "false",
         "bytopic": "all", "topic": "topic", "outputs": "1", "wires": [["out"]]},
        {"id": "out", "type": "sink", "z": "tab", "wires": []}
    ]));
    rt.global_context().set("estado", "global").unwrap();
    rt.flow_context("tab").set("estado", "antes").unwrap();
    rt.send("t", Msg::new()).await.unwrap();
    assert_eq!(
        next(&mut rx).await.1.get("payload"),
        Some(&variant!("global"))
    );
    rt.flow_context("tab").set("estado", "después").unwrap();
    assert_eq!(
        next(&mut rx).await.1.get("payload"),
        Some(&variant!("después"))
    );
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn nothing_and_latest_message() {
    // Sin primer valor: solo sale el segundo.
    let (rt, mut rx) = deploy(trigger(json!({"op1type": "nul"})));
    let t0 = Instant::now();
    rt.send("t", Msg::new()).await.unwrap();
    assert_eq!(
        arrival(&mut rx, t0).await,
        ("out".into(), variant!("0"), ms(250))
    );
    assert_quiet(&mut rx).await;
    rt.shutdown().await;

    // Sin segundo valor: solo sale el primero.
    let (rt, mut rx) = deploy(trigger(json!({"op2type": "nul"})));
    rt.send("t", Msg::new()).await.unwrap();
    assert_eq!(next(&mut rx).await.1.get("payload"), Some(&variant!("1")));
    assert_quiet(&mut rx).await;
    rt.shutdown().await;

    // `payl`: al final sale el último mensaje que llegó, entero.
    let (rt, mut rx) = deploy(trigger(json!({"op2type": "payl", "op1type": "nul"})));
    rt.send("t", with_topic("primero", "a")).await.unwrap();
    rt.send("t", with_topic("último", "b")).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(
        (msg.get("payload"), msg.get("topic")),
        (Some(&variant!("último")), Some(&variant!("b")))
    );
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn extend_restarts_the_wait() {
    let (rt, mut rx) = deploy(trigger(json!({
        "duration": "2", "units": "s", "extend": "true", "op2": "fin"
    })));
    let t0 = Instant::now();
    rt.send("t", with_topic("a", "primero")).await.unwrap();
    assert_eq!(
        arrival(&mut rx, t0).await,
        ("out".into(), variant!("1"), ms(0))
    );
    tokio::time::sleep(ms(1500)).await;
    rt.send("t", with_topic("b", "segundo")).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(t0.elapsed(), ms(3500));
    // Al alargar, el segundo envío sale del último mensaje.
    assert_eq!(
        (msg.get("payload"), msg.get("topic")),
        (Some(&variant!("fin")), Some(&variant!("segundo")))
    );
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn msg_delay_overrides_the_duration() {
    let (rt, mut rx) = deploy(trigger(
        json!({"duration": "1", "units": "min", "overrideDelay": "true"}),
    ));
    let t0 = Instant::now();
    let mut msg = Msg::new();
    msg.set("delay", "500").unwrap();
    rt.send("t", msg).await.unwrap();
    assert_eq!(arrival(&mut rx, t0).await.2, ms(0));
    assert_eq!(arrival(&mut rx, t0).await.2, ms(500));
    let t0 = Instant::now();
    rt.send("t", Msg::new()).await.unwrap();
    next(&mut rx).await;
    assert_eq!(arrival(&mut rx, t0).await.2, Duration::from_secs(60));
    rt.shutdown().await;

    // Sin overrideDelay, msg.delay no cuenta.
    let (rt, mut rx) = deploy(trigger(json!({"duration": "0.5", "units": "hr"})));
    let t0 = Instant::now();
    let mut msg = Msg::new();
    msg.set("delay", 10).unwrap();
    rt.send("t", msg).await.unwrap();
    next(&mut rx).await;
    assert_eq!(arrival(&mut rx, t0).await.2, Duration::from_secs(1800));
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn zero_waits_until_reset() {
    let (rt, mut rx) = deploy(trigger(json!({"duration": "0", "reset": "parar"})));
    rt.send("t", Msg::new()).await.unwrap();
    assert_eq!(next(&mut rx).await.1.get("payload"), Some(&variant!("1")));
    rt.send("t", Msg::new()).await.unwrap();
    assert_quiet(&mut rx).await;
    // Un payload igual al valor de reset corta la espera sin enviar nada.
    rt.send("t", Msg::with_payload("parar")).await.unwrap();
    rt.send("t", Msg::new()).await.unwrap();
    assert_eq!(next(&mut rx).await.1.get("payload"), Some(&variant!("1")));
    // msg.reset también, con cualquier valor.
    let mut reset = Msg::with_payload("lo que sea");
    reset.set("reset", Value::Null).unwrap();
    rt.send("t", reset).await.unwrap();
    rt.send("t", Msg::new()).await.unwrap();
    assert_eq!(next(&mut rx).await.1.get("payload"), Some(&variant!("1")));
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn reset_cancels_the_second_value() {
    let (rt, mut rx) = deploy(trigger(json!({"reset": "0"})));
    rt.send("t", Msg::new()).await.unwrap();
    next(&mut rx).await;
    // El valor de reset es texto; un payload numérico se compara como texto.
    rt.send("t", Msg::with_payload(0)).await.unwrap();
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn negative_duration_repeats_op1() {
    let (rt, mut rx) = deploy(trigger(
        json!({"duration": "-1", "units": "s", "op1type": "pay"}),
    ));
    let t0 = Instant::now();
    rt.send("t", Msg::with_payload("a")).await.unwrap();
    for at in [0, 1000, 2000] {
        assert_eq!(
            arrival(&mut rx, t0).await,
            ("out".into(), variant!("a"), ms(at))
        );
    }
    // Un mensaje nuevo empieza de nuevo la repetición con su payload.
    tokio::time::sleep(ms(500)).await;
    rt.send("t", Msg::with_payload("b")).await.unwrap();
    for at in [2500, 3500] {
        assert_eq!(
            arrival(&mut rx, t0).await,
            ("out".into(), variant!("b"), ms(at))
        );
    }
    let mut reset = Msg::new();
    reset.set("reset", true).unwrap();
    rt.send("t", reset).await.unwrap();
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn second_output_topics_and_status() {
    let (rt, mut rx) = deploy(json!([
        {"id": "t", "type": "trigger", "op1": "", "op1type": "nul", "op2": "fin", "op2type": "str",
         "duration": "1", "units": "s", "bytopic": "topic", "topic": "tema", "outputs": "2",
         "wires": [["out"], ["out2"]]},
        {"id": "st", "type": "status", "scope": ["t"], "wires": [["estados"]]},
        {"id": "out", "type": "sink", "wires": []},
        {"id": "out2", "type": "sink", "wires": []},
        {"id": "estados", "type": "sink", "wires": []}
    ]));
    let status = |msg: &Msg| {
        let mut status = msg.get("status").unwrap().clone();
        status.as_object_mut().unwrap().shift_remove("source");
        status
    };
    let por_tema = |tema: &str| {
        let mut msg = Msg::new();
        msg.set("tema", tema).unwrap();
        msg
    };
    let t0 = Instant::now();
    rt.send("t", por_tema("a")).await.unwrap();
    let (to, msg) = next(&mut rx).await;
    assert_eq!(
        (to.as_str(), status(&msg)),
        ("estados", variant!({"fill": "blue", "shape": "dot"}))
    );
    tokio::time::sleep(ms(100)).await;
    rt.send("t", por_tema("b")).await.unwrap();
    let (to, msg) = next(&mut rx).await;
    assert_eq!(
        (to.as_str(), status(&msg)),
        (
            "estados",
            variant!({"fill": "blue", "shape": "dot", "text": "2"})
        )
    );
    rt.send("t", por_tema("a")).await.unwrap();
    // Cada topic termina su espera, sale por la segunda salida y el estado
    // cuenta las esperas que quedan.
    let quedan = [variant!({"fill": "blue", "shape": "dot"}), variant!({})];
    for ((tema, at), quedan) in [("a", 1000), ("b", 1100)].into_iter().zip(quedan) {
        let mut got = [next(&mut rx).await, next(&mut rx).await];
        got.sort_by(|x, y| x.0.cmp(&y.0));
        assert_eq!(t0.elapsed(), ms(at));
        let [(estados, estado), (out2, msg)] = got;
        assert_eq!((estados.as_str(), status(&estado)), ("estados", quedan));
        assert_eq!(
            (out2.as_str(), msg.get("tema"), msg.get("payload")),
            ("out2", Some(&variant!(tema)), Some(&variant!("fin")))
        );
    }
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn bytes_pass_intact() {
    let (rt, mut rx) = deploy(trigger(json!({"op1type": "pay", "op2type": "pay"})));
    let data = Variant::bytes(vec![0, 159, 146, 150, 255]);
    rt.send("t", Msg::with_payload(data.clone())).await.unwrap();
    assert_eq!(next(&mut rx).await.1.get("payload"), Some(&data));
    assert_eq!(next(&mut rx).await.1.get("payload"), Some(&data));
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn evaluation_errors_reach_catch() {
    let (rt, mut rx) = deploy(json!([
        {"id": "tab", "type": "tab", "label": "Flujo 1"},
        {"id": "t", "type": "trigger", "z": "tab", "op1": "#:(file)::x", "op1type": "flow",
         "op2": "0", "op2type": "str", "duration": "250", "units": "ms", "wires": [["out"]]},
        {"id": "c", "type": "catch", "z": "tab", "scope": null, "wires": [["errores"]]},
        {"id": "out", "type": "sink", "z": "tab", "wires": []},
        {"id": "errores", "type": "sink", "z": "tab", "wires": []}
    ]));
    rt.send("t", Msg::with_payload("x")).await.unwrap();
    let (to, msg) = next(&mut rx).await;
    assert_eq!(to, "errores");
    assert_eq!(msg.get("error.source.id"), Some(&variant!("t")));
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn invalid_config_fails_the_deploy() {
    assert!(try_deploy(trigger(json!({}))).is_ok());
    for bad in [
        json!({"units": "days"}),
        json!({"duration": "mucho"}),
        json!({"bytopic": "cada uno"}),
        json!({"outputs": 3}),
        json!({"op1type": "jsonata"}),
        json!({"op1type": "payl"}),
        json!({"op1": "x", "op1type": "num"}),
        json!({"op2": "{{#payload}}sí{{/payload}}", "op2type": "str"}),
        json!({"op2": "iso", "op2type": "date"}),
        json!({"extend": "a veces"}),
        json!({"topic": "a..b"}),
    ] {
        assert!(try_deploy(trigger(bad.clone())).is_err(), "{bad}");
    }
}
