//! `debug`: imprime por stdout el mensaje entero o una de sus propiedades y,
//! si el editor está conectado, lo envía a su barra de depuración.

use std::io::Write as _;

use anyhow::{Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;

use crate::flow::NodeConfig;
use crate::msg::{Msg, parse_path};
use crate::runtime::{Node, NodeContext};
use crate::variant::{Object, Variant};

#[derive(Deserialize)]
struct Config {
    #[serde(default = "yes")]
    active: bool,
    /// `"true"` para el mensaje completo o la propiedad a mostrar.
    #[serde(default)]
    complete: Value,
    #[serde(default, rename = "targetType")]
    target_type: Option<String>,
    /// Enviar a la barra de depuración del editor.
    #[serde(default = "yes", deserialize_with = "crate::lenient::bool")]
    tosidebar: bool,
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
    to_sidebar: bool,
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
    Ok(Box::new(Debug { active: c.active, target, to_sidebar: c.tosidebar }))
}

impl Debug {
    /// El evento `debug`: `msg` es lo que se muestra (sin él, `undefined`).
    fn event(&self, msg: &Msg, ctx: &NodeContext) -> Variant {
        let mut event = Object::new();
        event.insert("id".into(), Variant::from(ctx.id()));
        event.insert("name".into(), Variant::from(ctx.name()));
        if let Some(topic) = msg.get("topic") {
            event.insert("topic".into(), topic.clone());
        }
        match &self.target {
            Target::Full => {
                event.insert("msg".into(), Variant::Object(msg.as_object().clone()));
            }
            Target::Prop(path) => {
                event.insert("property".into(), Variant::from(path.as_str()));
                if let Some(value) = msg.get(path) {
                    event.insert("msg".into(), value.clone());
                }
            }
        }
        Variant::Object(event)
    }
}

#[async_trait]
impl Node for Debug {
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        // El editor puede activar y desactivar el nodo sin desplegar: se le
        // envía todo y decide él (ver `admin`).
        if self.to_sidebar {
            ctx.publish("debug", || self.event(&msg, ctx));
        }
        if !self.active {
            return Ok(());
        }
        let label = ctx.label();
        let line = match &self.target {
            Target::Full => format!("[{label}] msg = {msg}"),
            Target::Prop(path) => match msg.get(path) {
                Some(value) => format!("[{label}] msg.{path} = {value}"),
                None => format!("[{label}] msg.{path} = undefined"),
            },
        };
        // `println!` sería un panic si ya nadie lee la salida.
        let _ = writeln!(std::io::stdout(), "{line}");
        Ok(())
    }
}
