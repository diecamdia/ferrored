//! Los dos nodos que tiene cada instancia de un subflujo: la entrada, que pasa
//! a los nodos de dentro lo que llega, y la salida de estado, que publica como
//! estado de la instancia lo que recibe. Lo demás son copias de los nodos de la
//! plantilla (ver `subflow.rs` del runtime).

use anyhow::Result;
use async_trait::async_trait;

use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::to_js_string;
use crate::variant::Variant;

use super::relay::Relay;

/// Lo que se enseña como mucho de un valor que no es un estado ni un texto.
const MAX_TEXT: usize = 32;

/// La entrada de una instancia.
pub(crate) fn entry() -> Box<dyn Node> {
    Box::new(Relay)
}

/// La salida de estado de una instancia: su [`NodeContext`] es el de ella.
pub(crate) fn status() -> Box<dyn Node> {
    Box::new(Status)
}

struct Status;

/// El estado que hay en un mensaje: `msg.payload` si lo tiene (un texto, un
/// estado o cualquier otra cosa, que se enseña recortada) y si no, `msg.status`,
/// que es lo que manda un nodo `status`.
fn status_of(msg: &Msg) -> Option<Variant> {
    let Some(payload) = msg.get("payload") else {
        return msg.get("status").cloned();
    };
    let is_status = match payload {
        Variant::String(_) => true,
        Variant::Object(map) => {
            map.is_empty()
                || ["text", "fill", "shape"]
                    .iter()
                    .any(|k| map.contains_key(*k))
        }
        _ => false,
    };
    if is_status {
        return Some(payload.clone());
    }
    let text = to_js_string(payload);
    Some(Variant::String(match text.char_indices().nth(MAX_TEXT) {
        Some((cut, _)) => format!("{}...", &text[..cut]),
        None => text,
    }))
}

#[async_trait]
impl Node for Status {
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        if let Some(status) = status_of(&msg) {
            ctx.status(status).await;
        }
        Ok(())
    }
}
