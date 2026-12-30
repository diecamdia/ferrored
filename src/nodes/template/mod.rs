//! `template`: rellena una plantilla Mustache (o deja el texto tal cual) y
//! guarda el resultado en una propiedad del mensaje o en el contexto, como el
//! nodo `template` del núcleo de Node-RED (`core/function/80-template.js`).

mod mustache;

pub(super) use mustache::is_truthy;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value as Json;

use crate::context::{ContextKey, Scope, Scopes};
use crate::flow::NodeConfig;
use crate::msg::{Msg, parse_path};
use crate::runtime::{Node, NodeContext};
use crate::variant::Variant;

use mustache::{Template, js_string};

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    field: String,
    #[serde(default, rename = "fieldType")]
    field_type: String,
    #[serde(default)]
    syntax: String,
    #[serde(default)]
    template: Option<String>,
    #[serde(default)]
    output: String,
    // `format` solo elige el resaltado del editor: no cambia nada al ejecutar.
}

/// Dónde se guarda el resultado.
enum Target {
    Msg(String),
    Context(Scope, ContextKey),
}

/// Formato de la salida (`output` en flows.json).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Output {
    Str,
    Json,
}

struct TemplateNode {
    target: Target,
    /// `None` con la sintaxis `plain`, que no sustituye nada.
    mustache: Option<Option<Template>>,
    /// El texto de la plantilla tal cual viene en flows.json.
    source: String,
    output: Output,
}

/// Valida la configuración del nodo `template` y analiza la plantilla.
pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let field = if c.field.is_empty() {
        "payload".to_string()
    } else {
        c.field
    };
    let target = match c.field_type.as_str() {
        "" | "msg" => {
            parse_path(&field).context("propiedad del nodo template")?;
            Target::Msg(field)
        }
        "flow" => Target::Context(Scope::Flow, ContextKey::parse(&field)?),
        "global" => Target::Context(Scope::Global, ContextKey::parse(&field)?),
        other => bail!("el nodo template no puede guardar el resultado en «{other}»"),
    };
    let output = match c.output.as_str() {
        "" | "str" => Output::Str,
        "json" => Output::Json,
        "yaml" => bail!("la salida YAML del nodo template no está soportada todavía"),
        other => bail!("formato de salida del nodo template desconocido: «{other}»"),
    };
    let source = c.template.unwrap_or_default();
    let mustache = match c.syntax.as_str() {
        "" | "mustache" => Some(if source.is_empty() {
            // Sin plantilla en el nodo se usará la de `msg.template`.
            None
        } else {
            Some(Template::parse(&source).context("plantilla Mustache no válida")?)
        }),
        "plain" => None,
        other => bail!("sintaxis de plantilla desconocida: «{other}»"),
    };
    Ok(Box::new(TemplateNode {
        target,
        mustache,
        source,
        output,
    }))
}

impl TemplateNode {
    /// El resultado de la plantilla para este mensaje, antes de convertirlo
    /// según `output`.
    fn fill(&self, msg: &Msg, scopes: &Scopes) -> Result<Variant> {
        // Si el nodo no tiene plantilla, vale la de `msg.template`.
        let from_msg = if self.source.is_empty() {
            msg.get("template")
        } else {
            None
        };
        let Some(compiled) = &self.mustache else {
            return Ok(from_msg
                .cloned()
                .unwrap_or_else(|| Variant::String(self.source.clone())));
        };
        let parsed;
        let template = match (compiled, from_msg) {
            (Some(template), _) => template,
            (None, Some(Variant::String(text))) => {
                parsed = Template::parse(text)
                    .context("plantilla Mustache de msg.template no válida")?;
                &parsed
            }
            (None, Some(other)) => {
                bail!("msg.template tiene que ser una cadena, no {other}")
            }
            (None, None) => return Ok(Variant::String(String::new())),
        };
        let root = Variant::Object(msg.as_object().clone());
        let fallback = |name: &str| context_value(name, scopes);
        let text = template.render(&root, self.output == Output::Json, &fallback)?;
        Ok(Variant::String(text))
    }
}

/// Lo que la plantilla no encuentra en el mensaje: `env.NOMBRE`, `flow.clave`,
/// `global.clave` o, con almacén, `flow[almacen].clave`.
fn context_value(name: &str, scopes: &Scopes) -> Result<Option<Variant>> {
    if let Some(var) = name.strip_prefix("env.").filter(|v| !v.is_empty()) {
        return Ok(scopes.env.get(var));
    }
    let (scope, rest) = if let Some(rest) = name.strip_prefix("flow") {
        (Scope::Flow, rest)
    } else if let Some(rest) = name.strip_prefix("global") {
        (Scope::Global, rest)
    } else {
        return Ok(None);
    };
    let (store, path) = match rest.strip_prefix('[') {
        Some(after) => {
            let Some((store, path)) = after.split_once("].") else {
                return Ok(None);
            };
            if store.is_empty() || !store.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Ok(None);
            }
            (Some(store), path)
        }
        None => match rest.strip_prefix('.') {
            Some(path) => (None, path),
            None => return Ok(None),
        },
    };
    if path.is_empty() {
        return Ok(None);
    }
    Ok(scopes.get(scope).store(store)?.get(path))
}

/// Convierte el texto según `output`.
fn convert(value: Variant, output: Output) -> Result<Variant> {
    Ok(match output {
        Output::Str => value,
        Output::Json => {
            let text = match &value {
                Variant::String(s) => s.clone(),
                other => js_string(other),
            };
            let json: Json = serde_json::from_str(&text)
                .map_err(|e| anyhow!("el resultado de la plantilla no es JSON válido: {e}"))?;
            Variant::from(json)
        }
    })
}

#[async_trait]
impl Node for TemplateNode {
    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let value = convert(self.fill(&msg, ctx.scopes())?, self.output)?;
        match &self.target {
            Target::Msg(path) => msg.set(path, value)?,
            Target::Context(scope, key) => {
                key.context(ctx.scopes(), *scope)?.set(&key.path, value)?
            }
        }
        ctx.send(msg).await;
        Ok(())
    }
}
