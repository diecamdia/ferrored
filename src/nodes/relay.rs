//! Nodos que solo reenvían lo que reciben: `junction`, un punto de unión de
//! cables; `link in`, el extremo de llegada de un enlace (ver `link.rs`), y
//! `catch`, `status` y `complete`, a los que el runtime entrega los errores,
//! estados y mensajes terminados de otros nodos (ver `listeners.rs`).

use anyhow::Result;
use async_trait::async_trait;

use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};

pub(super) struct Relay;

pub fn build(_cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    Ok(Box::new(Relay))
}

#[async_trait]
impl Node for Relay {
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        ctx.send(msg).await;
        Ok(())
    }
}
