//! `json`: convierte una propiedad del mensaje entre texto JSON y objeto,
//! como el nodo `json` del núcleo de Node-RED (`core/parsers/70-JSON.js`).

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value as Json;
use serde_json::ser::{PrettyFormatter, Serializer};

use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::{Msg, parse_path};
use crate::runtime::{Node, NodeContext};
use crate::variant::Variant;

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    property: String,
    #[serde(default)]
    action: String,
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    pretty: Option<bool>,
}

/// Qué hace el nodo con la propiedad (`action` en flows.json).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    /// `""`: texto a objeto y objeto a texto.
    Toggle,
    /// `"str"`: siempre texto JSON.
    ToString,
    /// `"obj"`: siempre objeto.
    ToObject,
}

struct JsonNode {
    property: String,
    action: Action,
    pretty: bool,
}

/// Valida la configuración del nodo `json`.
pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let property = if c.property.is_empty() {
        "payload".to_string()
    } else {
        c.property
    };
    parse_path(&property).context("propiedad del nodo json")?;
    let action = match c.action.as_str() {
        "" => Action::Toggle,
        "str" => Action::ToString,
        "obj" => Action::ToObject,
        other => bail!("acción del nodo json desconocida: «{other}»"),
    };
    Ok(Box::new(JsonNode {
        property,
        action,
        pretty: c.pretty.unwrap_or(false),
    }))
}

#[async_trait]
impl Node for JsonNode {
    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        // Node-RED valida con JSON Schema (ajv) si llega `msg.schema`; aquí
        // no hay validador, así que se avisa en vez de dejarlo pasar sin más.
        if msg.get("schema").is_some_and(is_truthy) {
            bail!("la validación con msg.schema (JSON Schema) no está soportada todavía");
        }
        // Sin la propiedad, el mensaje sigue tal cual.
        let Some(value) = msg.get(&self.property) else {
            ctx.send(msg).await;
            return Ok(());
        };
        let converted = match value {
            Variant::String(_) | Variant::Bytes(_) if self.action == Action::ToString => None,
            Variant::String(text) => Some(parse(text)?),
            // Como un Buffer en Node-RED: se lee como texto UTF-8.
            Variant::Bytes(bytes) => Some(parse(&String::from_utf8_lossy(bytes))?),
            _ => match self.action {
                Action::ToObject => None,
                Action::Toggle | Action::ToString => {
                    Some(Variant::String(stringify(value, self.pretty)?))
                }
            },
        };
        if let Some(converted) = converted {
            msg.set(&self.property, converted)?;
        }
        ctx.send(msg).await;
        Ok(())
    }
}

/// `JSON.parse` de un texto.
fn parse(text: &str) -> Result<Variant> {
    let json: Json = serde_json::from_str(text).map_err(|e| anyhow!("JSON no válido: {e}"))?;
    Ok(Variant::from(json))
}

/// `JSON.stringify(valor, null, pretty ? 4 : 0)`.
pub(super) fn stringify(value: &Variant, pretty: bool) -> Result<String> {
    let json = js_numbers(value.to_json());
    if !pretty {
        return Ok(serde_json::to_string(&json)?);
    }
    let mut out = Vec::new();
    let mut ser = Serializer::with_formatter(&mut out, PrettyFormatter::with_indent(b"    "));
    json.serialize(&mut ser)?;
    Ok(String::from_utf8(out)?)
}

/// JavaScript no distingue enteros de decimales: `2.0` se escribe `2`.
fn js_numbers(json: Json) -> Json {
    match json {
        Json::Number(n) if n.is_f64() => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 => {
                Json::from(f as i64)
            }
            _ => Json::Number(n),
        },
        Json::Array(items) => Json::Array(items.into_iter().map(js_numbers).collect()),
        Json::Object(map) => {
            Json::Object(map.into_iter().map(|(k, v)| (k, js_numbers(v))).collect())
        }
        other => other,
    }
}

/// Si un valor cuenta como verdadero en JavaScript.
fn is_truthy(value: &Variant) -> bool {
    match value {
        Variant::Null => false,
        Variant::Bool(b) => *b,
        Variant::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Variant::String(s) => !s.is_empty(),
        Variant::Bytes(_) | Variant::Array(_) | Variant::Object(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant;

    #[test]
    fn stringifies_like_javascript() {
        let v = variant!({"a": [1, 2.0, 2.5], "b": {}, "c": [], "d": null});
        assert_eq!(
            stringify(&v, false).unwrap(),
            r#"{"a":[1,2,2.5],"b":{},"c":[],"d":null}"#
        );
        assert_eq!(
            stringify(&variant!({"a": [1], "b": "x"}), true).unwrap(),
            "{\n    \"a\": [\n        1\n    ],\n    \"b\": \"x\"\n}"
        );
        let bytes = Variant::bytes(&b"hi"[..]);
        assert_eq!(
            stringify(&bytes, false).unwrap(),
            r#"{"type":"Buffer","data":[104,105]}"#
        );
    }
}
