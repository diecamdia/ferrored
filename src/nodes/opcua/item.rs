//! `OpcUa-Item`: prepara un mensaje para el nodo OpcUa-Client. Pone el
//! NodeId en `msg.topic`, el tipo en `msg.datatype` y el nombre en
//! `msg.browseName`; si tiene un valor fijo y el payload llega vacío, lo usa
//! como payload.

use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;

use super::convert::{DataType, parse_node_id};
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::variant::Variant;

#[derive(Deserialize)]
struct Config {
    /// NodeId: `ns=2;s=MiVariable`, `ns=3;i=1001`…
    #[serde(default)]
    item: String,
    #[serde(default)]
    datatype: String,
    #[serde(default)]
    value: String,
}

struct Item {
    item: String,
    datatype: String,
    value: Option<String>,
    browse_name: String,
}

pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    if !c.item.is_empty() && !c.item.starts_with("br=") {
        parse_node_id(item_id(&c.item))?;
    }
    // Como en Node-RED, sin espacios: «Double Array» pasa a «DoubleArray».
    let datatype: String = c.datatype.chars().filter(|c| !c.is_whitespace()).collect();
    if !datatype.is_empty() {
        DataType::parse(&datatype)?;
    }
    Ok(Box::new(Item {
        item: c.item,
        datatype,
        value: Some(c.value).filter(|v| !v.is_empty()),
        browse_name: cfg.name.clone(),
    }))
}

/// El NodeId sin los sufijos `;datatype=…` y `;typeId=…` que admite
/// node-red-contrib-opcua.
pub fn item_id(topic: &str) -> &str {
    let end = [";datatype=", ";typeId="]
        .iter()
        .filter_map(|suffix| topic.find(suffix))
        .min();
    end.map_or(topic, |i| &topic[..i])
}

/// El tipo del sufijo `;datatype=…` del topic, si lo hay.
pub fn datatype_suffix(topic: &str) -> Option<&str> {
    let start = topic.find(";datatype=")? + ";datatype=".len();
    let rest = &topic[start..];
    Some(rest.find(";typeId=").map_or(rest, |i| &rest[..i]))
}

/// El NodeId del tipo de una estructura en el sufijo `;typeId=…` del
/// topic: `ns=3;s=Punto;datatype=ExtensionObject;typeId=ns=3;i=3003`.
pub fn type_id_suffix(topic: &str) -> Option<&str> {
    let start = topic.find(";typeId=")? + ";typeId=".len();
    let rest = &topic[start..];
    Some(rest.find(";datatype=").map_or(rest, |i| &rest[..i]))
}

fn is_empty(v: Option<&Variant>) -> bool {
    match v {
        None | Some(Variant::Null) => true,
        Some(Variant::String(s)) => s.is_empty(),
        Some(Variant::Array(a)) => a.is_empty(),
        _ => false,
    }
}

#[async_trait]
impl Node for Item {
    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        msg.set("topic", self.item.as_str())?;
        msg.set("datatype", self.datatype.as_str())?;
        msg.set("browseName", self.browse_name.as_str())?;
        if let Some(value) = &self.value
            && is_empty(msg.get("payload"))
        {
            msg.set("payload", value.as_str())?;
        }
        ctx.send(msg).await;
        Ok(())
    }
}
