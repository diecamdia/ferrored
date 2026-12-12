//! `debug`: imprime por stdout el mensaje entero o una de sus propiedades.

use anyhow::{Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;

use crate::flow::NodeConfig;
use crate::msg::{Msg, parse_path};
use crate::runtime::{Node, NodeContext};

#[derive(Deserialize)]
struct Config {
    #[serde(default = "yes")]
    active: bool,
    /// `"true"` para el mensaje completo o la propiedad a mostrar.
    #[serde(default)]
    complete: Value,
    #[serde(default, rename = "targetType")]
    target_type: Option<String>,
}

fn yes() -> bool {
    true
}

enum Target {
    Full,
    Prop(String),
}

struct Debug {
    active: bool,
    target: Target,
}

pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let target = match (c.target_type.as_deref(), &c.complete) {
        (Some("jsonata"), _) => bail!("las expresiones JSONata no están soportadas todavía"),
        (Some("full"), _) | (_, Value::Bool(true)) => Target::Full,
        (_, Value::String(s)) if s == "true" => Target::Full,
        (_, Value::String(s)) if !s.is_empty() && s != "false" => {
            parse_path(s)?;
            Target::Prop(s.clone())
        }
        _ => Target::Prop("payload".to_string()),
    };
    Ok(Box::new(Debug { active: c.active, target }))
}

#[async_trait]
impl Node for Debug {
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        let label = ctx.label();
        match &self.target {
            Target::Full => println!("[{label}] msg = {msg}"),
            Target::Prop(path) => match msg.get(path) {
                Some(value) => println!("[{label}] msg.{path} = {value}"),
                None => println!("[{label}] msg.{path} = undefined"),
            },
        }
        Ok(())
    }
}
