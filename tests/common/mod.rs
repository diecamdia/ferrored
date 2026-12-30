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

/// Un puente de websockets a TCP delante de un broker MQTT (el rumqttd de los
/// tests no trae su feature `websocket`): acepta en `ws://127.0.0.1:<puerto>/…` con
/// el subprotocolo `mqtt`, como un broker con websockets, y pasa los bytes al
/// broker. Por `seen` avisa de la ruta y los subprotocolos de cada saludo.
#[cfg(feature = "websocket")]
pub async fn ws_bridge(broker_port: u16, seen: tokio::sync::mpsc::UnboundedSender<(String, String)>) -> u16 {
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
    use tokio_tungstenite::tungstenite::http::HeaderValue;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let seen = seen.clone();
            tokio::spawn(async move {
                let ws = tokio_tungstenite::accept_hdr_async(tcp, |req: &Request, mut res: Response| {
                    let protocols = req.headers().get("sec-websocket-protocol");
                    let protocols = protocols.and_then(|p| p.to_str().ok()).unwrap_or_default();
                    let _ = seen.send((req.uri().path().to_string(), protocols.to_string()));
                    res.headers_mut().insert("sec-websocket-protocol", HeaderValue::from_static("mqtt"));
                    Ok(res)
                })
                .await;
                let Ok(ws) = ws else { return };
                let broker = tokio::net::TcpStream::connect(("127.0.0.1", broker_port)).await.unwrap();
                let (mut from_broker, mut to_broker) = broker.into_split();
                let (mut sink, mut stream) = ws.split();
                let up = async {
                    while let Some(Ok(message)) = stream.next().await {
                        if let Message::Binary(data) = message
                            && to_broker.write_all(&data).await.is_err()
                        {
                            break;
                        }
                    }
                };
                let down = async {
                    let mut buf = vec![0; 64 * 1024];
                    while let Ok(n) = from_broker.read(&mut buf).await {
                        if n == 0 || sink.send(Message::binary(buf[..n].to_vec())).await.is_err() {
                            break;
                        }
                    }
                };
                tokio::select! {
                    _ = up => {}
                    _ = down => {}
                }
            });
        }
    });
    port
}

/// Un puerto libre, distinto en cada llamada: dos tests a la vez no pueden
/// recibir el mismo antes de que el primero lo ocupe.
pub fn free_port() -> u16 {
    static GIVEN: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());
    let mut given = GIVEN.lock().unwrap();
    loop {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        if !given.contains(&port) {
            given.push(port);
            return port;
        }
    }
}
