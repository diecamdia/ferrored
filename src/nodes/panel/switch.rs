//! `ui-switch`: un interruptor con dos valores.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use async_trait::async_trait;
use serde_json::{Value, json};

use super::control::{Command, Control, sendable, serve};
use super::layout::{flag, text};
use super::live::{Live, Widget, tell};
use super::store::Store;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::TypedValue;
use crate::variant;
use crate::variant::Variant;

struct Switch {
    on: TypedValue,
    off: TypedValue,
    passthru: bool,
    /// Enseña solo lo que dice la entrada: mandar no lo mueve.
    decouple: bool,
}

pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    Ok(Box::new(SwitchNode(Live::build(cfg, store)?)))
}

pub fn props(cfg: &NodeConfig) -> Value {
    json!({
        "label": text(cfg, "label"),
        "layout": text(cfg, "layout"),
        "clickableArea": text(cfg, "clickableArea"),
        "onicon": text(cfg, "onicon"),
        "officon": text(cfg, "officon"),
        "oncolor": text(cfg, "oncolor"),
        "offcolor": text(cfg, "offcolor"),
    })
}

impl Widget for Switch {
    fn updates(_kind: &str) -> &'static [&'static str] {
        &[
            "label",
            "clickableArea",
            "passthru",
            "decouple",
            "oncolor",
            "offcolor",
            "onicon",
            "officon",
            "layout",
        ]
    }

    fn read(cfg: &NodeConfig, _store: &Arc<Store>) -> Result<Self> {
        Ok(Switch {
            on: sendable(cfg, "onvalue", json!(true))?,
            off: sendable(cfg, "offvalue", json!(false))?,
            passthru: flag(cfg, "passthru", false),
            decouple: flag(cfg, "decouple", false),
        })
    }

    fn props(cfg: &NodeConfig) -> Value {
        props(cfg)
    }
}

impl Control for Switch {
    fn command(&self, args: &Value, ctx: &NodeContext) -> Result<Command> {
        let on = args["on"].as_bool().context("falta «on»")?;
        let value = if on { &self.on } else { &self.off };
        Ok(Command {
            payload: value.eval(&Msg::new(), ctx.scopes())?,
            msg: None,
            state: (self.passthru || !self.decouple).then_some(Value::Bool(on)),
        })
    }

    fn status(&self, state: &Value) -> Option<Variant> {
        Some(match state.as_bool()? {
            true => variant!({"fill": "green", "shape": "ring", "text": "on"}),
            false => variant!({"fill": "red", "shape": "ring", "text": "off"}),
        })
    }
}

struct SwitchNode(Arc<Live<Switch>>);

#[async_trait]
impl Node for SwitchNode {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        serve(&self.0, ctx);
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let live = &self.0;
        live.receive(&mut msg, ctx);
        let switch = live.now();
        if let Some(payload) = msg.get("payload") {
            let on = switch.on.eval(&msg, ctx.scopes())?;
            let off = switch.off.eval(&msg, ctx.scopes())?;
            let state = if *payload == Variant::Bool(true) || *payload == on {
                true
            } else if *payload == Variant::Bool(false) || *payload == off {
                false
            } else {
                tell(
                    ctx,
                    "msg.payload no es ninguno de los dos valores del interruptor",
                );
                return Ok(());
            };
            msg.set("payload", if state { on } else { off })?;
            live.show(Value::Bool(state), ctx).await;
        }
        live.remember(&msg);
        if switch.passthru {
            live.set_topic(&mut msg, ctx)?;
            ctx.send(msg).await;
        }
        Ok(())
    }
}
