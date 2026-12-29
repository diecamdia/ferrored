//! `ui-progress`: una barra de 0 a 100.

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use serde_json::{Value, json};

use super::check_place;
use super::control::{receive, tell};
use super::layout::text;
use super::store::Store;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::to_number;

struct Progress(Arc<Store>);

pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    check_place(cfg)?;
    Ok(Box::new(Progress(store.clone())))
}

pub fn props(cfg: &NodeConfig) -> Value {
    // Los nombres que Dashboard 2 admite además de los de CSS.
    let color = match text(cfg, "color") {
        "primary" => "",
        "secondary" => "#26ff8c",
        "success" => "#a5d64c",
        "error" => "#ff5252",
        "warning" => "#ff8e00",
        "info" => "#ff53d0",
        color => color,
    };
    json!({"label": text(cfg, "label"), "color": color})
}

#[async_trait]
impl Node for Progress {
    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        receive(&mut msg, &self.0, ctx);
        if let Some(payload) = msg.get("payload") {
            let blank = payload.is_null() || payload.as_str().is_some_and(|t| t.trim().is_empty());
            let value = to_number(payload);
            if blank || !value.is_finite() {
                tell(ctx, "msg.payload no es un número");
            } else {
                let value = value.clamp(0.0, 100.0);
                self.0.set(ctx.id(), "value", json!(value));
            }
        }
        Ok(())
    }
}
