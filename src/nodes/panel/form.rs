//! `ui-form`: varios campos que se mandan juntos, en un objeto.
//!
//! Lo que alguien va escribiendo solo está en su pantalla: a ferrored llega al
//! enviarlo. Un mensaje a la entrada rellena los campos en todas.

use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use serde_json::{Map, Value, json};

use super::choices::same;
use super::control::{Command, Common, Control, receive, serve, tell};
use super::inputs::{HIDDEN, Mode};
use super::layout::{flag, text};
use super::store::Store;
use super::text::{MAX_CHARS, readable};
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::variant::Variant;

/// Qué se pone en un campo.
enum Kind {
    Text(Mode),
    Number,
    /// Casilla o interruptor.
    Check,
    /// Una opción de estas, o varias.
    Choice {
        options: Vec<Value>,
        multiple: bool,
    },
}

struct Field {
    key: String,
    label: String,
    kind: Kind,
    required: bool,
}

struct Form {
    common: Common,
    fields: Vec<Field>,
}

fn string<'a>(object: &'a Value, key: &str) -> &'a str {
    object.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn items<'a>(cfg: &'a NodeConfig, name: &str) -> &'a [Value] {
    let list = cfg.props.get(name).and_then(Value::as_array);
    list.map_or(&[], Vec::as_slice)
}

/// Las opciones de un campo: van todas juntas en `dropdownOptions`.
fn options<'a>(cfg: &'a NodeConfig, key: &'a str) -> impl Iterator<Item = &'a Value> {
    items(cfg, "dropdownOptions")
        .iter()
        .filter(move |option| string(option, "dropdown") == key)
}

fn read(cfg: &NodeConfig) -> Result<Vec<Field>> {
    let mut fields: Vec<Field> = Vec::new();
    for field in items(cfg, "options") {
        let (key, kind) = (string(field, "key"), string(field, "type"));
        let label = string(field, "label").to_string();
        if key.is_empty() {
            bail!("el campo «{label}» del formulario no tiene nombre («key»)");
        }
        if fields.iter().any(|other| other.key == key) {
            bail!("hay dos campos del formulario que se llaman «{key}»");
        }
        let kind = match kind {
            "checkbox" | "switch" => Kind::Check,
            "number" => Kind::Number,
            "dropdown" | "multiselect" => Kind::Choice {
                options: options(cfg, key).map(|o| o["value"].clone()).collect(),
                multiple: kind == "multiselect",
            },
            "" | "text" | "multiline" | "password" | "email" | "date" | "time" => {
                Kind::Text(Mode::parse(kind).unwrap_or(Mode::Text))
            }
            other => bail!("el campo «{key}» es de un tipo que no está soportado: «{other}»"),
        };
        fields.push(Field {
            key: key.to_string(),
            label: if label.is_empty() { key.into() } else { label },
            required: field["required"] == true && !matches!(kind, Kind::Check),
            kind,
        });
    }
    Ok(fields)
}

pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    Ok(Box::new(FormNode(Arc::new(Form {
        common: Common::build(cfg, store)?,
        fields: read(cfg)?,
    }))))
}

pub fn props(cfg: &NodeConfig) -> Value {
    // Si alguno no es válido, `build` ya ha impedido el despliegue.
    let fields = read(cfg).unwrap_or_default();
    let fields: Vec<Value> = fields
        .iter()
        .zip(items(cfg, "options"))
        .map(|(field, given)| {
            let choices: Vec<Value> = options(cfg, &field.key)
                .map(|option| {
                    let label = match string(option, "label") {
                        "" => readable(&option["value"].clone().into()),
                        label => label.to_string(),
                    };
                    json!({"label": label, "value": option["value"]})
                })
                .collect();
            json!({
                "key": field.key,
                "label": field.label,
                "type": string(given, "type"),
                "required": field.required,
                "rows": given["rows"].as_u64().unwrap_or(3).clamp(1, 50),
                "options": choices,
            })
        })
        .collect();
    json!({
        "label": text(cfg, "label"),
        "fields": fields,
        "submit": text(cfg, "submit"),
        "cancel": text(cfg, "cancel"),
        "reset": flag(cfg, "resetOnSubmit", false),
        "split": flag(cfg, "splitLayout", false),
        "maxLength": MAX_CHARS,
    })
}

impl Field {
    /// Comprueba lo que manda la página para este campo y lo deja como lo manda
    /// Dashboard 2: lo que falta es un texto vacío, un nulo, un falso o un array
    /// vacío, según lo que sea.
    fn read(&self, given: &Value) -> Result<Value> {
        let blank = given.is_null() || given == "";
        let value = match &self.kind {
            Kind::Check if given.is_null() => json!(false),
            Kind::Check => json!(given.as_bool().context("se esperaba sí o no")?),
            Kind::Number if blank => Value::Null,
            Kind::Number => {
                given.as_f64().context("no es un número")?;
                given.clone()
            }
            Kind::Choice {
                options,
                multiple: true,
            } => {
                let given = match given {
                    Value::Null => &[],
                    given => given.as_array().context("se esperaba un array")?.as_slice(),
                };
                let known = |value| options.iter().any(|option| same(option, value));
                if given.len() > options.len() || !given.iter().all(known) {
                    bail!("no es una de las opciones");
                }
                json!(given)
            }
            Kind::Choice { .. } if blank => json!(""),
            Kind::Choice { options, .. } => {
                if !options.iter().any(|option| same(option, given)) {
                    bail!("no es una de las opciones");
                }
                given.clone()
            }
            Kind::Text(_) if blank => json!(""),
            Kind::Text(mode) => {
                mode.check(given.as_str().context("no es un texto")?)?;
                given.clone()
            }
        };
        let empty = value.is_null() || value == "" || value == json!([]);
        if self.required && empty {
            bail!("hay que rellenarlo");
        }
        Ok(value)
    }

    /// Lo que enseña el campo cuando llega `value` a la entrada.
    fn prefill(&self, value: &Variant) -> Value {
        match &self.kind {
            Kind::Text(_) => json!(readable(value).chars().take(MAX_CHARS).collect::<String>()),
            Kind::Check => json!(matches!(value, Variant::Bool(true)) || *value == "true".into()),
            Kind::Number => json!(crate::value::to_number(value)),
            Kind::Choice { options, multiple } => {
                let given = match value.to_json() {
                    Value::Array(values) if *multiple => values,
                    other => vec![other],
                };
                let mut known = options.iter().filter(|o| given.iter().any(|g| same(g, o)));
                if *multiple {
                    json!(known.collect::<Vec<_>>())
                } else {
                    json!(known.next())
                }
            }
        }
    }

    fn is_secret(&self) -> bool {
        matches!(self.kind, Kind::Text(Mode::Password))
    }
}

impl Form {
    /// Lo que ya ha llegado a la entrada, sin los campos que ya no están y sin
    /// las contraseñas, que no se mandan a las pantallas.
    fn filled(&self, ctx: &NodeContext) -> Map<String, Value> {
        let mut fill = match self.common.store.get(ctx.id(), "value") {
            Some(Value::Object(fill)) => fill,
            _ => Map::new(),
        };
        let kept = |key: &str| {
            let mut fields = self.fields.iter();
            fields.any(|field| field.key == key && !field.is_secret())
        };
        fill.retain(|key, _| kept(key));
        fill
    }
}

impl Control for Form {
    fn common(&self) -> &Common {
        &self.common
    }

    fn command(&self, args: &Value, _ctx: &NodeContext) -> Result<Command> {
        let given = args["values"].as_object().context("faltan los valores")?;
        let mut values = Map::new();
        for field in &self.fields {
            let value = field
                .read(given.get(&field.key).unwrap_or(&Value::Null))
                .with_context(|| format!("«{}»", field.label))?;
            values.insert(field.key.clone(), value);
        }
        let mut msg = Msg::new();
        msg.set("_event", "submit")?;
        Ok(Command {
            payload: Value::Object(values).into(),
            msg: Some(msg),
            state: None,
        })
    }

    fn logged(&self, payload: &Variant) -> String {
        let mut shown = payload.to_json();
        for field in self.fields.iter().filter(|field| field.is_secret()) {
            shown[&field.key] = json!(HIDDEN);
        }
        shown.to_string()
    }

    fn topic_from_last(&self) -> bool {
        true
    }
}

struct FormNode(Arc<Form>);

#[async_trait]
impl Node for FormNode {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        let store = &self.0.common.store;
        if store.get(ctx.id(), "value").is_some() {
            store.set(ctx.id(), "value", Value::Object(self.0.filled(ctx)));
        }
        serve(self.0.clone(), ctx);
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let form = &self.0;
        receive(&mut msg, &form.common.store, ctx);
        match msg.get("payload") {
            None | Some(Variant::Null) => {}
            Some(Variant::Object(payload)) => {
                // Se suma a lo que ya había llegado. Cada campo lleva un número
                // propio para que la página sepa cuáles son nuevos.
                let mut fill = form.filled(ctx);
                for field in form.fields.iter().filter(|field| !field.is_secret()) {
                    if let Some(value) = payload.get(&field.key) {
                        let mark = fastrand::u32(..);
                        fill.insert(field.key.clone(), json!([mark, field.prefill(value)]));
                    }
                }
                form.common.show(&**form, Value::Object(fill), ctx).await;
            }
            Some(_) => tell(ctx, "msg.payload tiene que ser un objeto con los campos"),
        }
        form.common.set_topic(&mut msg, ctx)?;
        form.common.remember(&msg);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::Flow;

    #[test]
    fn passwords_are_not_logged() {
        let flow = json!([
            {"id": "ui", "type": "ui-base"},
            {"id": "page", "type": "ui-page", "ui": "ui"},
            {"id": "group", "type": "ui-group", "page": "page"},
            {"id": "form", "type": "ui-form", "z": "tab", "group": "group", "options": [
                {"key": "ref", "type": "text"}, {"key": "clave", "type": "password"}]},
        ]);
        let flow = Flow::from_json(&flow.to_string()).unwrap();
        let cfg = flow.nodes.iter().find(|node| node.id == "form").unwrap();
        let form = Form {
            common: Common::build(cfg, &Arc::default()).unwrap(),
            fields: read(cfg).unwrap(),
        };
        let logged = form.logged(&json!({"ref": "L-1", "clave": "secreta"}).into());
        assert_eq!(logged, r#"{"ref":"L-1","clave":"(oculto)"}"#);
    }
}
