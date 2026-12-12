//! `switch`: encamina cada mensaje por las salidas cuyas reglas cumple.

use std::cmp::Ordering;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::Value;

use crate::context::Scopes;
use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::{TypedValue, compare, loose_eq, to_js_string};
use crate::variant::Variant;

#[derive(Deserialize)]
struct Config {
    #[serde(default = "default_property")]
    property: String,
    #[serde(default = "default_property_type", rename = "propertyType")]
    property_type: String,
    #[serde(default)]
    rules: Vec<RawRule>,
    /// `true`: se evalúan todas las reglas; `false`: se para en la primera que cumple.
    #[serde(default = "yes", deserialize_with = "lenient::bool")]
    checkall: bool,
}

fn default_property() -> String {
    "payload".to_string()
}

fn default_property_type() -> String {
    "msg".to_string()
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
struct RawRule {
    t: String,
    #[serde(default)]
    v: Value,
    #[serde(default)]
    vt: Option<String>,
    #[serde(default)]
    v2: Value,
    #[serde(default)]
    v2t: Option<String>,
    /// En las reglas `regex`: ignorar mayúsculas y minúsculas.
    #[serde(default)]
    case: bool,
}

enum Op {
    Eq(TypedValue),
    Neq(TypedValue),
    Lt(TypedValue),
    Lte(TypedValue),
    Gt(TypedValue),
    Gte(TypedValue),
    Between(TypedValue, TypedValue),
    Contains(TypedValue),
    Regex(Regex),
    True,
    False,
    Null,
    NotNull,
    Empty,
    NotEmpty,
    IsType(String),
    HasKey(TypedValue),
    Else,
}

struct Switch {
    property: TypedValue,
    rules: Vec<Op>,
    checkall: bool,
}

pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let property = TypedValue::parse(&Value::String(c.property), &c.property_type)
        .context("propiedad a evaluar")?;
    let rules = c
        .rules
        .into_iter()
        .enumerate()
        .map(|(i, raw)| compile(raw).with_context(|| format!("regla nº {}", i + 1)))
        .collect::<Result<_>>()?;
    Ok(Box::new(Switch { property, rules, checkall: c.checkall }))
}

fn compile(rule: RawRule) -> Result<Op> {
    let v = || typed(&rule.v, rule.vt.as_deref());
    Ok(match rule.t.as_str() {
        "eq" => Op::Eq(v()?),
        "neq" => Op::Neq(v()?),
        "lt" => Op::Lt(v()?),
        "lte" => Op::Lte(v()?),
        "gt" => Op::Gt(v()?),
        "gte" => Op::Gte(v()?),
        "btwn" => Op::Between(v()?, typed(&rule.v2, rule.v2t.as_deref())?),
        "cont" => Op::Contains(v()?),
        "regex" => {
            let TypedValue::Const(Variant::String(pattern)) = typed(&rule.v, Some("str"))? else {
                unreachable!("str siempre da una cadena constante")
            };
            Op::Regex(
                RegexBuilder::new(&pattern)
                    .case_insensitive(rule.case)
                    .build()
                    .context("expresión regular no válida")?,
            )
        }
        "true" => Op::True,
        "false" => Op::False,
        "null" => Op::Null,
        "nnull" => Op::NotNull,
        "empty" => Op::Empty,
        "nempty" => Op::NotEmpty,
        "istype" => Op::IsType(rule.v.as_str().unwrap_or_default().to_string()),
        "hask" => Op::HasKey(v()?),
        "else" => Op::Else,
        other => bail!("operador no soportado todavía: «{other}»"),
    })
}

/// Sin tipo explícito (flujos antiguos), lo que parece un número es un número.
fn typed(raw: &Value, kind: Option<&str>) -> Result<TypedValue> {
    let kind = kind.unwrap_or_else(|| {
        let numeric = raw.as_str().is_some_and(|s| s.trim().parse::<f64>().is_ok());
        if numeric || raw.is_number() { "num" } else { "str" }
    });
    TypedValue::parse(raw, kind)
}

impl Op {
    /// `a` es el valor de la propiedad evaluada; `matched_before` indica si
    /// alguna regla anterior ya se cumplió (para `else`).
    fn matches(&self, a: &Variant, msg: &Msg, scopes: &Scopes, matched_before: bool) -> Result<bool> {
        use Ordering::{Equal, Greater, Less};
        let eval = |b: &TypedValue| b.eval(msg, scopes);
        let cmp = |b: &TypedValue| eval(b).map(|b| compare(a, &b));
        Ok(match self {
            Op::Eq(b) => loose_eq(a, &eval(b)?),
            Op::Neq(b) => !loose_eq(a, &eval(b)?),
            Op::Lt(b) => cmp(b)? == Some(Less),
            Op::Lte(b) => matches!(cmp(b)?, Some(Less | Equal)),
            Op::Gt(b) => cmp(b)? == Some(Greater),
            Op::Gte(b) => matches!(cmp(b)?, Some(Greater | Equal)),
            // Como en Node-RED, los límites valen en cualquier orden.
            Op::Between(b, c) => match (cmp(b)?, cmp(c)?) {
                (Some(low), Some(high)) => low != high || low == Equal,
                _ => false,
            },
            Op::Contains(b) => to_js_string(a).contains(&to_js_string(&eval(b)?)),
            Op::Regex(re) => re.is_match(&to_js_string(a)),
            Op::True => a == &Variant::Bool(true),
            Op::False => a == &Variant::Bool(false),
            Op::Null => a.is_null(),
            Op::NotNull => !a.is_null(),
            Op::Empty => is_empty(a) == Some(true),
            Op::NotEmpty => is_empty(a) == Some(false),
            Op::IsType(kind) => match kind.as_str() {
                "string" => a.is_string(),
                "number" => a.is_number(),
                "boolean" => a.is_bool(),
                "array" => a.is_array(),
                "buffer" => a.is_bytes(),
                "object" => a.is_object(),
                "null" | "undefined" => a.is_null(),
                "json" => a
                    .as_str()
                    .is_some_and(|s| serde_json::from_str::<Value>(s).is_ok()),
                _ => false,
            },
            Op::HasKey(key) => {
                let key = to_js_string(&eval(key)?);
                a.as_object().is_some_and(|obj| obj.contains_key(&key))
            }
            Op::Else => !matched_before,
        })
    }
}

/// Solo las cadenas, los bytes, los arrays y los objetos pueden estar vacíos o no.
fn is_empty(v: &Variant) -> Option<bool> {
    match v {
        Variant::String(s) => Some(s.is_empty()),
        Variant::Bytes(bytes) => Some(bytes.is_empty()),
        Variant::Array(items) => Some(items.is_empty()),
        Variant::Object(map) => Some(map.is_empty()),
        _ => None,
    }
}

#[async_trait]
impl Node for Switch {
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        let scopes = ctx.scopes();
        let value = self.property.eval(&msg, scopes)?;
        let mut ports = Vec::new();
        for (port, rule) in self.rules.iter().enumerate() {
            if rule.matches(&value, &msg, scopes, !ports.is_empty())? {
                ports.push(port);
                if !self.checkall {
                    break;
                }
            }
        }
        if let Some((last, rest)) = ports.split_last() {
            for port in rest {
                ctx.send_to(*port, msg.clone()).await;
            }
            ctx.send_to(*last, msg).await;
        }
        Ok(())
    }
}
