//! `ui-led`: una luz que dice con su color qué valor ha llegado. Es el de
//! `@flowfuse/node-red-dashboard-2-ui-led` 1.1.1.

use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};

use super::layout::{flag, text};
use super::live::{Live, Widget, tell};
use super::store::Store;
use super::text::MAX_CHARS;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::TypedValue;
use crate::variant::Variant;

struct Led {
    /// Cada valor con su color.
    states: Vec<(Value, String)>,
}

pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    Ok(Box::new(LedNode(Live::build(cfg, store)?)))
}

/// Un valor listo para compararlo como en JavaScript: 1 y 1.0 son lo mismo, y
/// unos bytes, lo mismo que un array con sus números.
fn comparable(value: &Variant) -> Value {
    match value {
        Variant::Bytes(bytes) => bytes.iter().map(|byte| json!(byte)).collect(),
        Variant::Number(number) => match number.as_f64() {
            Some(float) if float.fract() == 0.0 && float.abs() < 9e15 => json!(float as i64),
            _ => Value::Number(number.clone()),
        },
        Variant::Array(items) => items.iter().map(comparable).collect(),
        Variant::Object(map) => map
            .iter()
            .map(|(key, value)| (key.clone(), comparable(value)))
            .collect(),
        other => other.to_json(),
    }
}

fn states(cfg: &NodeConfig) -> Result<Vec<(Value, String)>> {
    let Some(states) = cfg.props.get("states").and_then(Value::as_array) else {
        return Ok(vec![
            (json!(false), "#FF0000".into()),
            (json!(true), "#00FF00".into()),
        ]);
    };
    let states = states.iter().map(|state| {
        let value = match state["valueType"].as_str().unwrap_or_default() {
            "" => Variant::from(state["value"].clone()),
            kind => match TypedValue::parse(&state["value"], kind)
                .context("el valor de un estado no es válido")?
            {
                TypedValue::Const(value) => value,
                _ => bail!("el valor de un estado tiene que ser fijo, no de tipo «{kind}»"),
            },
        };
        let color = state["color"].as_str().unwrap_or_default();
        Ok((comparable(&value), color.to_string()))
    });
    states.collect()
}

impl Led {
    /// El color de un valor; `null` si no es el de ningún estado.
    fn color(&self, value: &Value) -> Value {
        let found = self.states.iter().find(|(state, _)| state == value);
        json!(found.map(|(_, color)| color))
    }
}

impl Widget for Led {
    fn updates(_kind: &str) -> &'static [&'static str] {
        &[
            "label",
            "labelPlacement",
            "labelAlignment",
            "states",
            "shape",
            "showBorder",
            "showGlow",
        ]
    }

    fn read(cfg: &NodeConfig, _store: &Arc<Store>) -> Result<Self> {
        Ok(Led {
            states: states(cfg)?,
        })
    }

    fn props(cfg: &NodeConfig) -> Value {
        props(cfg)
    }

    fn settle(&self, store: &Store, id: &str) {
        if let Some(value) = store.get(id, "value") {
            store.set(id, "color", self.color(&value));
        }
    }
}

/// Cómo pintarlo. Los colores van con el valor.
pub fn props(cfg: &NodeConfig) -> Value {
    json!({
        "label": text(cfg, "label"),
        "placement": text(cfg, "labelPlacement"),
        "alignment": text(cfg, "labelAlignment"),
        "shape": text(cfg, "shape"),
        "border": flag(cfg, "showBorder", true),
        "glow": flag(cfg, "showGlow", true),
    })
}

struct LedNode(Arc<Live<Led>>);

#[async_trait]
impl Node for LedNode {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        self.0.start(ctx);
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        self.0.receive(&mut msg, ctx);
        if let Some(payload) = msg.get("payload") {
            let mut value = comparable(payload);
            // Lo que no cabe se enseña cortado, y ya no es igual a ningún estado.
            let long = value.to_string();
            if let Some((end, _)) = long.char_indices().nth(MAX_CHARS) {
                tell(
                    ctx,
                    &format!("msg.payload pasa de {MAX_CHARS} caracteres: no se compara"),
                );
                value = json!(format!("{}…", &long[..end]));
            }
            let store = &self.0.store;
            store.set(ctx.id(), "color", self.0.now().color(&value));
            store.set(ctx.id(), "value", value);
        }
        ctx.send(msg).await;
        Ok(())
    }
}
