//! `ui-button`: manda un valor al pulsarlo.

use std::sync::Arc;

use anyhow::{Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};

use super::control::{Command, Control, sendable, serve};
use super::layout::{flag, text};
use super::live::{Live, Widget};
use super::store::Store;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::TypedValue;
use crate::variant::{Object, Variant};

/// Lo que se puede hacer con un botón: el nombre del evento, si se atiende
/// (campo y valor de serie) y el valor que manda.
const EVENTS: [(&str, &str, bool, &str); 3] = [
    ("click", "enableClick", true, "payload"),
    (
        "pointerdown",
        "enablePointerdown",
        false,
        "pointerdownPayload",
    ),
    ("pointerup", "enablePointerup", false, "pointerupPayload"),
];

struct Button {
    /// El valor de cada evento de [`EVENTS`] que se atiende.
    values: [Option<TypedValue>; 3],
    emulate_click: bool,
}

pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    Ok(Box::new(ButtonNode(Live::build(cfg, store)?)))
}

pub fn props(cfg: &NodeConfig) -> Value {
    let events: Vec<&str> = EVENTS
        .iter()
        .filter(|(_, enable, default, _)| flag(cfg, enable, *default))
        .map(|(event, ..)| *event)
        .collect();
    json!({
        "label": text(cfg, "label"),
        "tooltip": text(cfg, "tooltip"),
        "icon": text(cfg, "icon"),
        "iconPosition": text(cfg, "iconPosition"),
        "buttonColor": text(cfg, "buttonColor"),
        "textColor": text(cfg, "textColor"),
        "iconColor": text(cfg, "iconColor"),
        "events": events,
    })
}

impl Button {
    /// El valor de un evento, si se atiende.
    fn value(&self, event: &str) -> Option<&TypedValue> {
        let index = EVENTS.iter().position(|(name, ..)| *name == event)?;
        self.values[index].as_ref()
    }
}

impl Widget for Button {
    fn updates(_kind: &str) -> &'static [&'static str] {
        &[
            "label",
            "icon",
            "iconPosition",
            "buttonColor",
            "textColor",
            "iconColor",
        ]
    }

    fn read(cfg: &NodeConfig, _store: &Arc<Store>) -> Result<Self> {
        let mut values = [const { None }; 3];
        for (value, (_, enable, default, payload)) in values.iter_mut().zip(EVENTS) {
            if flag(cfg, enable, default) {
                *value = Some(sendable(cfg, payload, json!(""))?);
            }
        }
        Ok(Button {
            values,
            emulate_click: flag(cfg, "emulateClick", false),
        })
    }

    fn props(cfg: &NodeConfig) -> Value {
        props(cfg)
    }
}

impl Control for Button {
    fn command(&self, args: &Value, ctx: &NodeContext) -> Result<Command> {
        let kind = args["type"].as_str().unwrap_or_default();
        let Some(value) = self.value(kind) else {
            bail!("el botón no atiende a «{kind}»");
        };
        // Solo números y con estos nombres: lo demás no lo ha puesto la página.
        let numbers = |from: &Value, names: &[&str]| -> Object {
            names
                .iter()
                .filter_map(|name| Some((name.to_string(), from[*name].as_f64()?.into())))
                .collect()
        };
        let mut event = numbers(args, &["clientX", "clientY"]);
        event.insert("type".into(), kind.into());
        let bbox = numbers(&args["bbox"], &["left", "top", "right", "bottom"]);
        event.insert("bbox".into(), Variant::Object(bbox));
        let mut msg = Msg::new();
        msg.set("_event", Variant::Object(event))?;
        Ok(Command {
            payload: value.eval(&Msg::new(), ctx.scopes())?,
            msg: Some(msg),
            state: None,
        })
    }
}

struct ButtonNode(Arc<Live<Button>>);

#[async_trait]
impl Node for ButtonNode {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        serve(&self.0, ctx);
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        self.0.receive(&mut msg, ctx);
        let button = self.0.now();
        let Some(click) = button.value("click").filter(|_| button.emulate_click) else {
            return Ok(());
        };
        // Un mensaje de otro botón trae su propio evento.
        let kind = msg.get("_event.type").and_then(Variant::as_str);
        let value = kind.and_then(|kind| button.value(kind)).unwrap_or(click);
        let payload = value.eval(&msg, ctx.scopes())?;
        if msg.get("_event").is_none() {
            msg.set("_event.type", "inject")?;
        }
        msg.set("payload", payload)?;
        self.0.set_topic(&mut msg, ctx)?;
        ctx.send(msg).await;
        Ok(())
    }
}
