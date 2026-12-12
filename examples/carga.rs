//! Prueba de carga: hace pasar N mensajes por varios flujos y mide cuánto tardan.
//!
//! `cargo run --release --example carga -- [N] [filtro]`
//!
//! Con `CARGA_UN_HILO=1` usa el planificador de un solo hilo de tokio, que
//! deja ver el coste de CPU sin los saltos entre hilos.

use std::time::Instant;

use anyhow::Result;
use async_trait::async_trait;
use ferrored::{Flow, Msg, Node, NodeContext, Registry, Runtime, Variant};
use serde_json::{Value, json};
use tokio::sync::mpsc;

struct Sink(mpsc::UnboundedSender<Msg>);

#[async_trait]
impl Node for Sink {
    async fn on_msg(&mut self, msg: Msg, _ctx: &NodeContext) -> Result<()> {
        let _ = self.0.send(msg);
        Ok(())
    }
}

fn node(id: &str, kind: &str, extra: Value, wires: Value) -> Value {
    let mut node = json!({"id": id, "type": kind, "z": "t", "wires": wires});
    node.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    node
}

/// Una cadena lineal de nodos que acaba en el sink.
fn chain(nodes: &[(&str, Value)]) -> Value {
    let mut flow = vec![json!({"id": "t", "type": "tab"})];
    for (i, (kind, extra)) in nodes.iter().enumerate() {
        let next = if i + 1 == nodes.len() {
            "sink".to_string()
        } else {
            format!("n{}", i + 1)
        };
        flow.push(node(&format!("n{i}"), kind, extra.clone(), json!([[next]])));
    }
    flow.push(node("sink", "sink", json!({}), json!([])));
    Value::Array(flow)
}

fn function(code: &str) -> (&'static str, Value) {
    ("function", json!({"func": code, "outputs": 1}))
}

fn rhai(code: &str) -> (&'static str, Value) {
    ("rhai", json!({"func": code, "outputs": 1}))
}

async fn run(name: &str, flow: Value, n: i64) -> Result<()> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut registry = Registry::with_builtins();
    registry.register("sink", move |_| {
        Ok(Box::new(Sink(tx.clone())) as Box<dyn Node>)
    });
    let flow = Flow::from_json(&flow.to_string())?;
    let runtime = Runtime::start(&flow, &registry)?;

    let start = Instant::now();
    let feeder = async {
        for i in 0..n {
            // Pares en positivo e impares en negativo: la suma de la tanda es 0.
            let value = if i % 2 == 0 { i } else { -(i - 1) };
            runtime
                .send("n0", Msg::with_payload(Variant::from(value)))
                .await
                .unwrap();
        }
    };
    let collector = async {
        let mut sum = 0i64;
        for _ in 0..n {
            let msg = rx.recv().await.expect("canal cerrado");
            sum += msg.get("payload").and_then(Variant::as_i64).unwrap_or(0);
        }
        sum
    };
    let ((), sum) = tokio::join!(feeder, collector);
    let elapsed = start.elapsed();
    println!(
        "{name:<28} {n:>7} msgs  {:>9.1} ms  {:>9.0} msgs/s  suma {sum}",
        elapsed.as_secs_f64() * 1000.0,
        n as f64 / elapsed.as_secs_f64(),
    );
    runtime.shutdown().await;
    Ok(())
}

fn main() -> Result<()> {
    let runtime = if std::env::var_os("CARGA_UN_HILO").is_some() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
    } else {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?
    };
    runtime.block_on(scenarios())
}

async fn scenarios() -> Result<()> {
    let n: i64 = std::env::args().nth(1).map_or(Ok(10_000), |s| s.parse())?;
    let only = std::env::args().nth(2);
    let change = (
        "change",
        json!({"rules": [{"t": "set", "p": "topic", "pt": "msg", "to": "carga", "tot": "str"}]}),
    );
    let switch = (
        "switch",
        json!({"property": "payload", "rules": [{"t": "nnull"}], "checkall": "true", "outputs": 1}),
    );
    let scenarios: Vec<(&str, Value)> = vec![
        (
            "vacío (solo sink)",
            chain(&[("change", json!({"rules": []}))]),
        ),
        (
            "change+switch",
            chain(&[
                change.clone(),
                switch.clone(),
                change.clone(),
                switch.clone(),
            ]),
        ),
        ("function return msg", chain(&[function("return msg;")])),
        (
            "function contexto",
            chain(&[function(
                "const s = (context.get('s') || 0) + msg.payload; context.set('s', s); return msg;",
            )]),
        ),
        (
            "mixto (2 function)",
            chain(&[
                function("msg.payload = msg.payload * 2; return msg;"),
                change.clone(),
                switch.clone(),
                function("msg.payload = msg.payload / 2; return msg;"),
            ]),
        ),
        // Lo mismo con el nodo experimental `rhai`, para comparar.
        ("rhai return msg", chain(&[rhai("msg")])),
        (
            "rhai contexto",
            chain(&[rhai(
                r#"let s = (context.get("s") ?? 0) + msg.payload; context.set("s", s); msg"#,
            )]),
        ),
        (
            "mixto (2 rhai)",
            chain(&[
                rhai("msg.payload = msg.payload * 2; msg"),
                change.clone(),
                switch.clone(),
                rhai("msg.payload = msg.payload / 2; msg"),
            ]),
        ),
    ];
    for (name, flow) in scenarios {
        if only.as_deref().is_some_and(|o| !name.contains(o)) {
            continue;
        }
        run(name, flow, n).await?;
    }
    Ok(())
}
