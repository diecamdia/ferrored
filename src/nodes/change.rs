//! `change`: aplica en orden reglas que fijan, sustituyen, borran o mueven
//! propiedades del mensaje.

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use crate::flow::NodeConfig;
use crate::msg::{Msg, parse_path};
use crate::runtime::{Node, NodeContext};
use crate::value::{TypedValue, loose_eq, to_js_string};
use crate::variant::Variant;

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    rules: Vec<RawRule>,
}

#[derive(Deserialize)]
struct RawRule {
    t: String,
    #[serde(default)]
    p: String,
    #[serde(default = "msg_kind")]
    pt: String,
    #[serde(default)]
    to: Value,
    #[serde(default = "str_kind")]
    tot: String,
    #[serde(default)]
    from: Value,
    #[serde(default = "str_kind")]
    fromt: String,
}

fn msg_kind() -> String {
    "msg".to_string()
}

fn str_kind() -> String {
    "str".to_string()
}

enum Rule {
    Set { path: String, to: TypedValue },
    Change { path: String, from: Pattern, to: TypedValue },
    Delete { path: String },
    Move { path: String, to: String },
}

enum Pattern {
    Exact(Variant),
    Regex(Regex),
}

struct Change {
    rules: Vec<Rule>,
}

pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let rules = c
        .rules
        .into_iter()
        .enumerate()
        .map(|(i, raw)| compile(raw).with_context(|| format!("regla nº {}", i + 1)))
        .collect::<Result<_>>()?;
    Ok(Box::new(Change { rules }))
}

fn compile(raw: RawRule) -> Result<Rule> {
    if raw.pt != "msg" {
        bail!("solo se pueden modificar propiedades de msg, no de «{}»", raw.pt);
    }
    parse_path(&raw.p)?;
    let path = raw.p;
    Ok(match raw.t.as_str() {
        "set" => Rule::Set { path, to: TypedValue::parse(&raw.to, &raw.tot)? },
        "change" => {
            let from = match raw.fromt.as_str() {
                "re" => Pattern::Regex(
                    Regex::new(raw.from.as_str().unwrap_or_default())
                        .context("expresión regular no válida")?,
                ),
                "str" | "num" | "bool" => match TypedValue::parse(&raw.from, &raw.fromt)? {
                    TypedValue::Const(v) => Pattern::Exact(v),
                    _ => unreachable!("str, num y bool siempre dan constantes"),
                },
                other => bail!("tipo de búsqueda no soportado todavía: «{other}»"),
            };
            Rule::Change { path, from, to: TypedValue::parse(&raw.to, &raw.tot)? }
        }
        "delete" => Rule::Delete { path },
        "move" => {
            if raw.tot != "msg" {
                bail!("solo se puede mover a otra propiedad de msg, no de «{}»", raw.tot);
            }
            let to = raw.to.as_str().unwrap_or_default().to_string();
            parse_path(&to)?;
            Rule::Move { path, to }
        }
        other => bail!("tipo de regla desconocido: «{other}»"),
    })
}

impl Rule {
    fn apply(&self, msg: &mut Msg) -> Result<()> {
        match self {
            Rule::Set { path, to } => {
                let value = to.eval(msg);
                msg.set(path, value)?;
            }
            Rule::Delete { path } => {
                msg.remove(path);
            }
            Rule::Move { path, to } => {
                if let Some(value) = msg.remove(path) {
                    msg.set(to, value)?;
                }
            }
            Rule::Change { path, from, to } => {
                let Some(current) = msg.get(path) else {
                    return Ok(());
                };
                if let Some(value) = replace(current, from, to.eval(msg)) {
                    msg.set(path, value)?;
                }
            }
        }
        Ok(())
    }
}

/// Buscar y reemplazar como en Node-RED: dentro de las cadenas se sustituyen
/// todas las apariciones; si el valor entero coincide, se cambia por el nuevo
/// valor conservando su tipo. Devuelve `None` si no hay nada que cambiar.
fn replace(current: &Variant, from: &Pattern, to: Variant) -> Option<Variant> {
    match (current, from) {
        (Variant::String(s), Pattern::Regex(re)) => re
            .is_match(s)
            .then(|| Variant::String(re.replace_all(s, to_js_string(&to).as_str()).into_owned())),
        (Variant::String(s), Pattern::Exact(needle)) => {
            let needle = to_js_string(needle);
            if *s == needle {
                Some(to)
            } else if !needle.is_empty() && s.contains(&needle) {
                Some(Variant::String(s.replace(&needle, &to_js_string(&to))))
            } else {
                None
            }
        }
        (Variant::Number(_), Pattern::Exact(needle @ Variant::Number(_)))
        | (Variant::Bool(_), Pattern::Exact(needle @ Variant::Bool(_))) => {
            loose_eq(current, needle).then_some(to)
        }
        _ => None,
    }
}

#[async_trait]
impl Node for Change {
    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        for rule in &self.rules {
            rule.apply(&mut msg)?;
        }
        ctx.send(msg).await;
        Ok(())
    }
}
