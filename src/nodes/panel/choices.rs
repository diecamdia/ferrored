//! Los widgets que eligen entre unas opciones: `ui-dropdown` (una lista),
//! `ui-radio-group` y `ui-button-group`.
//!
//! La página manda el valor elegido y aquí se comprueba que es de una opción.

use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use serde_json::{Map, Value, json};

use super::control::{Command, Control, serve};
use super::layout::{flag, number, text};
use super::live::{Live, Widget, tell};
use super::store::Store;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::TypedValue;
use crate::variant;
use crate::variant::Variant;

/// Una opción: lo que se lee y lo que se manda.
struct Choice {
    label: String,
    value: Value,
}

/// Lo que hay en `options`: textos sueltos u objetos `{label, value}`, con el
/// tipo del valor en `type` o, en el grupo de botones, en `valueType`.
fn read(options: Option<&Value>) -> Result<Vec<(Choice, &Value)>> {
    let options = options.and_then(Value::as_array).into_iter().flatten();
    options
        .map(|option| {
            let value = match option {
                Value::Object(fields) => {
                    let value = fields.get("value").unwrap_or(&Value::Null);
                    let kind = fields.get("valueType").or(fields.get("type"));
                    typed(value, kind.and_then(Value::as_str).unwrap_or_default())?
                }
                other => other.clone(),
            };
            let label = match option.get("label").and_then(Value::as_str) {
                None | Some("") => plain(&value),
                Some(label) => label.to_string(),
            };
            Ok((Choice { label, value }, option))
        })
        .collect()
}

/// El valor con su tipo, que el editor guarda a veces como texto.
fn typed(value: &Value, kind: &str) -> Result<Value> {
    match (value, kind) {
        (Value::String(_), "num" | "bool" | "json") => {
            match TypedValue::parse(value, kind).context("una opción no es válida")? {
                TypedValue::Const(value) => Ok(value.to_json()),
                _ => bail!("el valor de una opción tiene que ser fijo"),
            }
        }
        (_, "" | "str" | "num" | "bool" | "json") => Ok(value.clone()),
        _ => bail!("una opción no puede ser de tipo «{kind}»"),
    }
}

/// Un valor como texto, sin las comillas de JSON.
fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// La igualdad de JavaScript entre valores de JSON: 1 y 1.0 son lo mismo.
pub fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        _ => a == b,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Dropdown,
    Radio,
    Buttons,
}

impl Kind {
    fn of(cfg: &NodeConfig) -> Kind {
        match cfg.kind.as_str() {
            "ui-dropdown" => Kind::Dropdown,
            "ui-radio-group" => Kind::Radio,
            _ => Kind::Buttons,
        }
    }
}

struct Choices {
    kind: Kind,
    options: Vec<Choice>,
    /// Se pueden elegir varias: el valor es un array.
    multiple: bool,
    /// Se puede quitar lo elegido.
    clearable: bool,
    passthru: bool,
}

pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    Ok(Box::new(ChoicesNode(Live::build(cfg, store)?)))
}

pub fn props(cfg: &NodeConfig) -> Value {
    let kind = Kind::of(cfg);
    // Si alguna no es válida, `build` ya ha impedido el despliegue.
    let options: Vec<Value> = read(cfg.props.get("options"))
        .unwrap_or_default()
        .into_iter()
        .map(|(choice, given)| {
            let mut option = json!({"label": choice.label, "value": choice.value});
            if kind == Kind::Buttons {
                // Un botón puede llevar solo el icono.
                let has = |key| given.get(key).and_then(Value::as_str).unwrap_or_default();
                option["icon"] = json!(has("icon"));
                option["color"] = json!(has("color"));
                option["bare"] = json!(has("label").is_empty() && !has("icon").is_empty());
            }
            option
        })
        .collect();
    let mut props = json!({"label": text(cfg, "label"), "options": options});
    let own = match kind {
        Kind::Dropdown => json!({
            "tooltip": text(cfg, "tooltip"),
            "multiple": flag(cfg, "multiple", false),
            "chips": flag(cfg, "chips", false),
            "clearable": flag(cfg, "clearable", false),
            "search": flag(cfg, "typeIsComboBox", true),
            "onClose": text(cfg, "msgTrigger") == "onClose",
        }),
        Kind::Radio => json!({
            "columns": number(cfg, "columns").unwrap_or(1.0).clamp(1.0, 12.0) as u32,
        }),
        Kind::Buttons => json!({
            "rounded": flag(cfg, "rounded", false),
            "ownColors": !flag(cfg, "useThemeColors", true),
        }),
    };
    if let (Value::Object(props), Value::Object(own)) = (&mut props, own) {
        props.extend(own);
    }
    props
}

impl Choices {
    fn find(&self, value: &Value) -> Option<&Choice> {
        self.options.iter().find(|c| same(&c.value, value))
    }

    /// Lo que enseñará el widget con este `msg.payload`; `None` si no es
    /// ninguna de las opciones.
    fn select(&self, payload: &Value) -> Option<Value> {
        let given = match payload {
            Value::Array(values) if self.kind != Kind::Radio => values.as_slice(),
            // En el grupo de botones un valor puede ser cualquier JSON.
            other => std::slice::from_ref(other),
        };
        let found = |value: &Value| self.find(value).map(|choice| choice.value.clone());
        if self.kind == Kind::Buttons && !given.is_empty() {
            return found(payload);
        }
        if self.kind == Kind::Radio && payload == "" {
            return Some(found(payload).unwrap_or(Value::Null));
        }
        if self.multiple {
            let chosen = self.options.iter().map(|choice| &choice.value);
            let chosen: Vec<&Value> = chosen
                .filter(|value| given.iter().any(|g| same(g, value)))
                .collect();
            return (given.is_empty() || !chosen.is_empty()).then(|| json!(chosen));
        }
        match given.first() {
            Some(value) => found(value),
            None => Some(Value::Null),
        }
    }
}

impl Widget for Choices {
    fn updates(kind: &str) -> &'static [&'static str] {
        match kind {
            "ui-dropdown" => &[
                "options",
                "label",
                "multiple",
                "chips",
                "clearable",
                "msgTrigger",
            ],
            "ui-radio-group" => &["options", "label", "columns"],
            _ => &["options", "label"],
        }
    }

    fn read(cfg: &NodeConfig, _store: &Arc<Store>) -> Result<Self> {
        let kind = Kind::of(cfg);
        let options = read(cfg.props.get("options"))?;
        let dropdown = kind == Kind::Dropdown;
        Ok(Choices {
            kind,
            options: options.into_iter().map(|(choice, _)| choice).collect(),
            multiple: dropdown && flag(cfg, "multiple", false),
            clearable: dropdown && flag(cfg, "clearable", false),
            // Como en Dashboard 2, los que no traen el campo dejan pasar.
            passthru: flag(cfg, "passthru", true),
        })
    }

    fn props(cfg: &NodeConfig) -> Value {
        props(cfg)
    }

    /// Con `multiple` el valor es un array, y sin él, no.
    fn settle(&self, store: &Store, id: &str) {
        let shown = store.get(id, "value").filter(|value| !value.is_null());
        let shown = match shown.filter(|_| self.kind == Kind::Dropdown) {
            Some(value) if self.multiple && !value.is_array() => json!([value]),
            Some(Value::Array(mut values))
                if !self.multiple && self.find(&json!(values)).is_none() =>
            {
                if values.is_empty() {
                    Value::Null
                } else {
                    values.swap_remove(0)
                }
            }
            _ => return,
        };
        store.set(id, "value", shown);
    }
}

impl Control for Choices {
    fn command(&self, args: &Value, _ctx: &NodeContext) -> Result<Command> {
        let given = args.get("value").context("falta «value»")?;
        let chosen = |value: &Value| {
            let choice = self.find(value).context("no es una de las opciones")?;
            anyhow::Ok(choice.value.clone())
        };
        let value = if self.multiple {
            let given = given.as_array().context("se esperaba un array")?;
            // No puede haber más que opciones: así tampoco crece sin límite.
            if given.len() > self.options.len() {
                bail!("hay opciones repetidas");
            }
            Value::Array(given.iter().map(chosen).collect::<Result<_>>()?)
        } else if given.is_null() && self.clearable {
            Value::Null
        } else {
            chosen(given)?
        };
        Ok(Command {
            payload: value.clone().into(),
            msg: None,
            state: Some(value),
        })
    }

    fn status(&self, state: &Value) -> Option<Variant> {
        let choice = self.find(state).filter(|_| self.kind == Kind::Buttons)?;
        Some(variant!({"fill": "blue", "shape": "dot", "text": choice.label.as_str()}))
    }
}

struct ChoicesNode(Arc<Live<Choices>>);

#[async_trait]
impl Node for ChoicesNode {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        serve(&self.0, ctx);
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let live = &self.0;
        live.receive(&mut msg, ctx);
        if live.now().kind != Kind::Buttons
            && let Some(options) = msg.get("options").filter(|options| !options.is_null())
        {
            match options.to_json() {
                options @ Value::Array(_) => {
                    live.update(&Map::from_iter([("options".to_string(), options)]), ctx);
                }
                _ => tell(ctx, "msg.options tiene que ser un array"),
            }
        }
        let choices = live.now();
        if let Some(payload) = msg.get("payload") {
            let state = choices.select(&payload.to_json());
            if state.is_none() {
                tell(ctx, "msg.payload no es ninguna de las opciones");
            }
            // Con un valor que no conoce, el grupo de botones no marca ninguno
            // y los demás siguen como estaban.
            if let Some(state) = state.or((choices.kind == Kind::Buttons).then_some(Value::Null)) {
                live.show(state, ctx).await;
            }
        }
        live.set_topic(&mut msg, ctx)?;
        live.remember(&msg);
        if choices.passthru {
            ctx.send(msg).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_read_like_in_dashboard() {
        let options = json!([
            "uno", 2, {"value": "3", "label": "", "type": "num"},
            {"value": true, "label": "Sí", "type": "bool"},
            {"value": "{\"a\": 1}", "label": "J", "valueType": "json"},
        ]);
        let read = read(Some(&options)).unwrap();
        let pairs: Vec<Value> = read
            .iter()
            .map(|(choice, _)| json!([choice.label, choice.value]))
            .collect();
        assert_eq!(
            json!(pairs),
            json!([["uno", "uno"], ["2", 2], ["3", 3], ["Sí", true], ["J", {"a": 1}]])
        );
        for bad in [
            json!({"value": "x", "type": "num"}),
            json!({"value": "x", "type": "flow"}),
        ] {
            assert!(super::read(Some(&json!([bad]))).is_err());
        }
    }

    #[test]
    fn whole_numbers_are_equal_with_and_without_decimals() {
        assert!(same(&json!(1), &json!(1.0)));
        assert!(!same(&json!(1), &json!("1")));
    }
}
