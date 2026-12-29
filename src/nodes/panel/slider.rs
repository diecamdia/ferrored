//! `ui-slider`: un número entre un mínimo y un máximo.

use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};

use super::control::{Command, Control, serve};
use super::layout::{flag, number, text};
use super::live::{Live, Widget, tell};
use super::store::Store;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::to_number;
use crate::variant;
use crate::variant::Variant;

struct Slider {
    min: f64,
    max: f64,
    passthru: bool,
}

/// El mínimo, el máximo y el paso.
fn range(cfg: &NodeConfig) -> (f64, f64, f64) {
    let step = number(cfg, "step").filter(|step| *step > 0.0);
    (
        number(cfg, "min").unwrap_or(0.0),
        number(cfg, "max").unwrap_or(10.0),
        step.unwrap_or(1.0),
    )
}

pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    Ok(Box::new(SliderNode(Live::build(cfg, store)?)))
}

pub fn props(cfg: &NodeConfig) -> Value {
    let (min, max, step) = range(cfg);
    json!({
        "label": text(cfg, "label"),
        "tooltip": text(cfg, "tooltip"),
        "min": min,
        "max": max,
        "step": step,
        "continuous": text(cfg, "outs") != "end",
        "showValue": flag(cfg, "thumbLabel", true),
        "showTicks": flag(cfg, "showTicks", true),
        "showTextField": flag(cfg, "showTextField", false),
        "iconPrepend": text(cfg, "iconPrepend"),
        "iconAppend": text(cfg, "iconAppend"),
        "color": text(cfg, "color"),
        "colorTrack": text(cfg, "colorTrack"),
        "colorThumb": text(cfg, "colorThumb"),
    })
}

impl Widget for Slider {
    fn updates(_kind: &str) -> &'static [&'static str] {
        &[
            "label",
            "thumbLabel",
            "showTicks",
            "min",
            "step",
            "max",
            "iconPrepend",
            "iconAppend",
            "color",
            "colorTrack",
            "colorThumb",
            "showTextField",
        ]
    }

    fn read(cfg: &NodeConfig, _store: &Arc<Store>) -> Result<Self> {
        let (min, max, _) = range(cfg);
        if min >= max {
            bail!("el mínimo ({min}) tiene que ser menor que el máximo ({max})");
        }
        Ok(Slider {
            min,
            max,
            passthru: flag(cfg, "passthru", false),
        })
    }

    fn props(cfg: &NodeConfig) -> Value {
        props(cfg)
    }
}

impl Control for Slider {
    fn command(&self, args: &Value, _ctx: &NodeContext) -> Result<Command> {
        let value = args["value"].as_f64().context("falta un número")?;
        if !(self.min..=self.max).contains(&value) {
            bail!("{value} no está entre {} y {}", self.min, self.max);
        }
        Ok(Command {
            payload: args["value"].clone().into(),
            msg: None,
            state: Some(args["value"].clone()),
        })
    }

    fn status(&self, state: &Value) -> Option<Variant> {
        Some(variant!({"fill": "grey", "shape": "dot", "text": state.to_string()}))
    }
}

/// El número como lo escribiría JavaScript: 5 y no 5.0.
pub fn plain(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

struct SliderNode(Arc<Live<Slider>>);

#[async_trait]
impl Node for SliderNode {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        serve(&self.0, ctx);
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let slider = &self.0;
        slider.receive(&mut msg, ctx);
        if let Some(payload) = msg.get("payload") {
            // `to_number` cuenta el texto vacío como un cero.
            let blank = payload.as_str().is_some_and(|text| text.trim().is_empty());
            let value = to_number(payload);
            if blank || !value.is_finite() {
                tell(ctx, "msg.payload no es un número");
                return Ok(());
            }
            slider.show(plain(value), ctx).await;
        }
        slider.remember(&msg);
        if slider.now().passthru {
            slider.set_topic(&mut msg, ctx)?;
            ctx.send(msg).await;
        }
        Ok(())
    }
}
