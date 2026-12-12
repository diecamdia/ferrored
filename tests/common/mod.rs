//! Arnés compartido por los tests de extremo a extremo: despliega un flujo y
//! deja observar lo que llega a unos nodos «sink» de prueba.
#![allow(dead_code)]

use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use ferrored::{Flow, Msg, Node, NodeContext, Registry, Runtime};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::timeout;

/// Nodo de prueba: apunta qué ha llegado y a qué sink.
struct Sink {
    tx: mpsc::UnboundedSender<(String, Msg)>,
}

#[async_trait]
impl Node for Sink {
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        let _ = self.tx.send((ctx.id().to_string(), msg));
        Ok(())
    }
}

/// Nodo de prueba que se queda para siempre con el primer mensaje que recibe.
struct Stuck;

#[async_trait]
impl Node for Stuck {
    async fn on_msg(&mut self, _msg: Msg, _ctx: &NodeContext) -> Result<()> {
        std::future::pending().await
    }
}

pub type Arrivals = mpsc::UnboundedReceiver<(String, Msg)>;

pub fn registry() -> (Registry, Arrivals) {
    let (tx, rx) = mpsc::unbounded_channel();
    let mut registry = Registry::with_builtins();
    registry.register("sink", move |_| Ok(Box::new(Sink { tx: tx.clone() }) as Box<dyn Node>));
    registry.register("stuck", |_| Ok(Box::new(Stuck) as Box<dyn Node>));
    (registry, rx)
}

pub fn try_deploy(flow: Value) -> Result<(Runtime, Arrivals)> {
    let (registry, rx) = registry();
    let flow = Flow::from_json(&flow.to_string())?;
    Ok((Runtime::start(&flow, &registry)?, rx))
}

pub fn deploy(flow: Value) -> (Runtime, Arrivals) {
    try_deploy(flow).unwrap()
}

pub async fn next(rx: &mut Arrivals) -> (String, Msg) {
    timeout(Duration::from_secs(3600), rx.recv())
        .await
        .expect("no llegó ningún mensaje")
        .expect("canal cerrado")
}

pub async fn assert_quiet(rx: &mut Arrivals) {
    let extra = timeout(Duration::from_secs(3600), rx.recv()).await;
    assert!(extra.is_err(), "llegó un mensaje inesperado: {extra:?}");
}
