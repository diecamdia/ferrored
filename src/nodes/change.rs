//! `change`: aplica en orden reglas que fijan, sustituyen, borran o mueven
//! propiedades del mensaje o claves del contexto `flow` y `global`.

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use crate::context::{ContextKey, Scope, Scopes};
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
    Set { target: Target, to: TypedValue },
    Change { target: Target, from: Pattern, to: TypedValue },
    Delete { target: Target },
    Move { target: Target, to: Target },
}

/// Lo que modifica una regla: una propiedad del mensaje o una clave del contexto.
enum Target {
    Msg(String),
    Context(Scope, ContextKey),
}

impl Target {
    fn parse(path: &str, kind: &str) -> Result<Self> {
        Ok(match kind {
            "msg" => {
                parse_path(path)?;
                Target::Msg(path.to_string())
            }
            "flow" => Target::Context(Scope::Flow, ContextKey::parse(path)?),
            "global" => Target::Context(Scope::Global, ContextKey::parse(path)?),
            other => bail!("solo se pueden modificar propiedades de msg, flow o global, no de «{other}»"),
        })
    }

    fn get(&self, msg: &Msg, scopes: &Scopes) -> Result<Option<Variant>> {
        Ok(match self {
            Target::Msg(path) => msg.get(path).cloned(),
            Target::Context(scope, key) => key.context(scopes, *scope)?.get(&key.path),
        })
    }

    fn set(&self, msg: &mut Msg, scopes: &Scopes, value: Variant) -> Result<()> {
        match self {
            Target::Msg(path) => msg.set(path, value),
            Target::Context(scope, key) => key.context(scopes, *scope)?.set(&key.path, value),
        }
    }

    fn remove(&self, msg: &mut Msg, scopes: &Scopes) -> Result<Option<Variant>> {
        Ok(match self {
            Target::Msg(path) => msg.remove(path),
            Target::Context(scope, key) => key.context(scopes, *scope)?.remove(&key.path),
        })
    }
}

enum Pattern {
    Exact(Variant),
    Regex(Regex),
    /// Lo que se busca sale de otra propiedad (`msg`, `flow`, `global`, `env`).
    Dynamic(TypedValue),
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
    let target = Target::parse(&raw.p, &raw.pt)?;
    Ok(match raw.t.as_str() {
        "set" => Rule::Set { target, to: TypedValue::parse(&raw.to, &raw.tot)? },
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
                "msg" | "flow" | "global" | "env" => {
                    Pattern::Dynamic(TypedValue::parse(&raw.from, &raw.fromt)?)
                }
                other => bail!("tipo de búsqueda no soportado todavía: «{other}»"),
            };
            Rule::Change { target, from, to: TypedValue::parse(&raw.to, &raw.tot)? }
        }
        "delete" => Rule::Delete { target },
        "move" => {
            let to = Target::parse(raw.to.as_str().unwrap_or_default(), &raw.tot)
                .context("destino del movimiento")?;
            Rule::Move { target, to }
        }
        other => bail!("tipo de regla desconocido: «{other}»"),
    })
}

impl Rule {
    fn apply(&self, msg: &mut Msg, scopes: &Scopes) -> Result<()> {
        match self {
            Rule::Set { target, to } => {
                let value = to.eval(msg, scopes)?;
                target.set(msg, scopes, value)?;
            }
            Rule::Delete { target } => {
                target.remove(msg, scopes)?;
            }
            Rule::Move { target, to } => {
                if let Some(value) = target.remove(msg, scopes)? {
                    to.set(msg, scopes, value)?;
                }
            }
            Rule::Change { target, from, to } => {
                let Some(current) = target.get(msg, scopes)? else {
                    return Ok(());
                };
                let from = match from {
                    Pattern::Dynamic(value) => &Pattern::Exact(value.eval(msg, scopes)?),
                    other => other,
                };
                if let Some(value) = replace(&current, from, to.eval(msg, scopes)?) {
                    target.set(msg, scopes, value)?;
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
            rule.apply(&mut msg, ctx.scopes())?;
        }
        ctx.send(msg).await;
        Ok(())
    }
}
