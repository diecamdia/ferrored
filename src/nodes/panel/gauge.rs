//! `ui-gauge`: un número en una escala con tramos de color.

use std::sync::Arc;

use anyhow::{Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};

use super::layout::{flag, number, text};
use super::live::{Live, Widget, tell};
use super::store::Store;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::{TypedValue, to_number};
use crate::variant::Variant;

struct Gauge {
    /// `None`: el payload.
    value: Option<TypedValue>,
}

fn range(cfg: &NodeConfig) -> (f64, f64) {
    (
        number(cfg, "min").unwrap_or(0.0),
        number(cfg, "max").unwrap_or(10.0),
    )
}

pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    Ok(Box::new(GaugeNode(Live::build(cfg, store)?)))
}

impl Widget for Gauge {
    fn updates(_kind: &str) -> &'static [&'static str] {
        &[
            "label", "title", "gtype", "gstyle", "prefix", "suffix", "units", "icon", "segments",
            "min", "max",
        ]
    }

    fn read(cfg: &NodeConfig, _store: &Arc<Store>) -> Result<Self> {
        let (min, max) = range(cfg);
        if min >= max {
            bail!("el mínimo ({min}) tiene que ser menor que el máximo ({max})");
        }
        let value = match (text(cfg, "value"), text(cfg, "valueType")) {
            ("", _) | (_, "") => None,
            (value, kind) => Some(TypedValue::parse(&json!(value), kind)?),
        };
        Ok(Gauge { value })
    }

    fn props(cfg: &NodeConfig) -> Value {
        props(cfg)
    }
}

pub fn props(cfg: &NodeConfig) -> Value {
    let (min, max) = range(cfg);
    let mut segments: Vec<(f64, &Value)> = cfg
        .props
        .get("segments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|segment| {
            let from = match &segment["from"] {
                Value::String(from) => from.trim().parse().ok()?,
                from => from.as_f64()?,
            };
            Some((from, segment))
        })
        .collect();
    segments.sort_by(|a, b| a.0.total_cmp(&b.0));
    let segments: Vec<Value> = segments
        .into_iter()
        .map(|(from, segment)| json!({"from": from, "color": segment["color"], "text": segment["text"]}))
        .collect();
    let kind = match text(cfg, "gtype") {
        "" => "gauge-half",
        kind => kind,
    };
    json!({
        "kind": kind,
        "needle": text(cfg, "gstyle") != "rounded",
        // En versiones viejas, `title` no estaba y era `label`.
        "label": Some(text(cfg, "title")).filter(|t| !t.is_empty()).unwrap_or(text(cfg, "label")),
        "units": text(cfg, "units"),
        "prefix": text(cfg, "prefix"),
        "suffix": text(cfg, "suffix"),
        "icon": text(cfg, "icon"),
        "min": min,
        "max": max,
        "segments": segments,
        "thickness": number(cfg, "sizeThickness").unwrap_or(16.0).clamp(2.0, 60.0),
        "gap": number(cfg, "sizeGap").unwrap_or(4.0).clamp(0.0, 30.0),
        "keyThickness": number(cfg, "sizeKeyThickness").unwrap_or(8.0).clamp(0.0, 40.0),
        "rounded": flag(cfg, "styleRounded", true),
    })
}

struct GaugeNode(Arc<Live<Gauge>>);

#[async_trait]
impl Node for GaugeNode {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        self.0.start(ctx);
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        self.0.receive(&mut msg, ctx);
        if let Some(value) = &self.0.now().value {
            // Si no hay valor queda el payload, como en Dashboard 2.
            match value.eval(&msg, ctx.scopes())? {
                Variant::Null => {}
                value => msg.set("payload", value)?,
            }
        }
        if let Some(payload) = msg.get("payload") {
            let blank = payload.as_str().is_some_and(|text| text.trim().is_empty());
            let value = to_number(payload);
            if blank || !value.is_finite() {
                tell(ctx, "el valor no es un número");
            } else {
                self.0.store.set(ctx.id(), "value", json!(value));
            }
        }
        ctx.send(msg).await;
        Ok(())
    }
}
