//! `ui-switch`: un interruptor con dos valores.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use async_trait::async_trait;
use serde_json::{Value, json};

use super::control::{Command, Common, Control, receive, sendable, serve, tell};
use super::layout::{flag, text};
use super::store::Store;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::TypedValue;
use crate::variant;
use crate::variant::Variant;

struct Switch {
    common: Common,
    on: TypedValue,
    off: TypedValue,
    passthru: bool,
    /// Enseña solo lo que dice la entrada: mandar no lo mueve.
    decouple: bool,
}

pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    Ok(Box::new(SwitchNode(Arc::new(Switch {
        common: Common::build(cfg, store)?,
        on: sendable(cfg, "onvalue", json!(true))?,
        off: sendable(cfg, "offvalue", json!(false))?,
        passthru: flag(cfg, "passthru", false),
        decouple: flag(cfg, "decouple", false),
    }))))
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

impl Control for Switch {
    fn common(&self) -> &Common {
        &self.common
    }

    fn command(&self, args: &Value, ctx: &NodeContext) -> Result<Command> {
        let on = args["on"].as_bool().context("falta «on»")?;
        let value = if on { &self.on } else { &self.off };
        Ok(Command {
            payload: value.eval(&Msg::new(), ctx.scopes())?,
            event: None,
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

struct SwitchNode(Arc<Switch>);

#[async_trait]
impl Node for SwitchNode {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        serve(self.0.clone(), ctx);
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let switch = &self.0;
        receive(&mut msg, &switch.common.store, ctx);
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
            switch.common.show(&**switch, Value::Bool(state), ctx).await;
        }
        switch.common.remember(&msg);
        if switch.passthru {
            switch.common.set_topic(&mut msg, ctx)?;
            ctx.send(msg).await;
        }
        Ok(())
    }
}
