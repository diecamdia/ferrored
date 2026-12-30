//! `ui-text`: una etiqueta y un valor.

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use serde_json::{Value, json};

use super::layout::{flag, number, text};
use super::live::{Live, Widget};
use super::store::Store;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::{TypedValue, to_js_string};
use crate::variant::Variant;

/// Lo que se enseña de un texto, como mucho: es una línea en un panel.
pub const MAX_CHARS: usize = 10_000;

/// Un valor como texto, para enseñarlo.
pub fn readable(value: &Variant) -> String {
    match value {
        Variant::Null => String::new(),
        // En Dashboard 2 sale «[object Object]».
        Variant::Object(_) | Variant::Array(_) => value.to_json().to_string(),
        other => to_js_string(other),
    }
}

struct Text {
    value: TypedValue,
}

pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    Ok(Box::new(TextNode(Live::build(cfg, store)?)))
}

impl Widget for Text {
    fn updates(_kind: &str) -> &'static [&'static str] {
        &["label", "layout", "font", "fontSize", "color"]
    }

    fn read(cfg: &NodeConfig, _store: &Arc<Store>) -> Result<Self> {
        // Los nodos de versiones viejas no traen `value`: enseñan el payload.
        let (value, kind) = match (text(cfg, "value"), text(cfg, "valueType")) {
            (value, kind) if value.is_empty() || kind.is_empty() => ("payload", "msg"),
            found => found,
        };
        Ok(Text {
            value: TypedValue::parse(&json!(value), kind)?,
        })
    }

    fn props(cfg: &NodeConfig) -> Value {
        props(cfg)
    }
}

/// Cómo pintarlo.
pub fn props(cfg: &NodeConfig) -> Value {
    let layout = match text(cfg, "layout") {
        "" => "row-spread",
        layout => layout,
    };
    let mut props = json!({
        "label": text(cfg, "label"),
        "layout": layout,
        "wrap": flag(cfg, "wrapText", false),
    });
    if flag(cfg, "style", false) {
        props["font"] = json!(text(cfg, "font"));
        props["fontSize"] = json!(number(cfg, "fontSize"));
        props["color"] = json!(text(cfg, "color"));
    }
    props
}

struct TextNode(Arc<Live<Text>>);

impl TextNode {
    fn show(&self, value: &Variant, ctx: &NodeContext) {
        let mut shown = readable(value);
        if let Some((end, _)) = shown.char_indices().nth(MAX_CHARS) {
            shown.truncate(end);
            shown.push('…');
        }
        self.0.store.set(ctx.id(), "value", Value::String(shown));
    }
}

#[async_trait]
impl Node for TextNode {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        self.0.start(ctx);
        // Un valor fijo no espera a ningún mensaje.
        if let TypedValue::Const(value) = &self.0.now().value {
            self.show(value, ctx);
        }
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        self.0.receive(&mut msg, ctx);
        let value = &self.0.now().value;
        if let TypedValue::MsgProp(path) = value
            && msg.get(path).is_none()
        {
            // Sin valor en el mensaje sigue el que había.
            return Ok(());
        }
        self.show(&value.eval(&msg, ctx.scopes())?, ctx);
        Ok(())
    }
}
