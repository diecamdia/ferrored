//! `xml`: convierte texto XML en un objeto y al revés, como el nodo del
//! núcleo de Node-RED, con la misma forma que le da `xml2js`: los atributos
//! en `$`, el texto en `_` y los elementos repetidos en arrays.

mod builder;
mod entities;
mod options;
mod parser;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use tracing::warn;

use self::options::{Options, Output};
use crate::flow::NodeConfig;
use crate::msg::{Msg, parse_path};
use crate::runtime::{Node, NodeContext};
use crate::variant::Variant;

/// Elementos anidados que se admiten, al leer y al escribir. Lo que se hace
/// después con un mensaje (copiarlo, enseñarlo, liberarlo) recorre sus
/// valores de forma recursiva, así que un XML con una profundidad sin límite
/// podría desbordar la pila.
const MAX_DEPTH: usize = 256;

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    property: String,
    #[serde(default)]
    attr: String,
    #[serde(default)]
    chr: String,
}

struct Xml {
    property: String,
    /// La clave de los atributos, si no es la de siempre (`$`).
    attr: String,
    /// La clave del texto, si no es la de siempre (`_`).
    chr: String,
}

/// Construye el nodo `xml` a partir de su configuración de flows.json.
pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let property = if c.property.is_empty() {
        "payload".to_string()
    } else {
        c.property
    };
    parse_path(&property).context("propiedad que se convierte")?;
    Ok(Box::new(Xml {
        property,
        attr: c.attr,
        chr: c.chr,
    }))
}

impl Xml {
    /// De XML a objeto. Las claves del nodo mandan sobre las de `msg.options`.
    fn parse(&self, msg: &mut Msg, text: &str) -> Result<Variant> {
        let mut options = Options::from_msg(msg)?;
        for (key, configured) in [
            (&mut options.attr_key, &self.attr),
            (&mut options.char_key, &self.chr),
        ] {
            if !configured.is_empty() {
                key.clone_from(configured);
            }
        }
        if options.attr_key.is_empty() {
            options.attr_key = "$".to_string();
        }
        if options.char_key.is_empty() {
            options.char_key = "_".to_string();
        }
        // Como en Node-RED, quedan en `msg.options`: así otro nodo `xml` que
        // convierta el objeto de vuelta usa las mismas claves.
        if let Some(Variant::Object(given)) = msg.get("options") {
            let mut given = given.clone();
            given.insert("async".into(), Variant::Bool(true));
            given.insert("attrkey".into(), options.attr_key.as_str().into());
            given.insert("charkey".into(), options.char_key.as_str().into());
            msg.set("options", given)?;
        }
        parser::parse(text, &options)
    }
}

#[async_trait]
impl Node for Xml {
    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let Some(value) = msg.get(&self.property).cloned() else {
            ctx.send(msg).await;
            return Ok(());
        };
        let converted = match value {
            Variant::String(text) => self.parse(&mut msg, &text)?,
            Variant::Object(_) | Variant::Array(_) => {
                let mut options = Options::from_msg(&msg)?;
                if matches!(msg.get("options"), Some(Variant::Object(_))) {
                    msg.set("options.async", false)?;
                } else {
                    options.output = Output::compact();
                }
                Variant::String(builder::build(&value, &options)?)
            }
            Variant::Null | Variant::Bytes(_) => bail!("xml solo convierte textos XML y objetos"),
            Variant::Bool(_) | Variant::Number(_) => {
                warn!("[{}] xml solo convierte textos XML y objetos", ctx.label());
                return Ok(());
            }
        };
        msg.set(&self.property, converted)?;
        ctx.send(msg).await;
        Ok(())
    }
}
