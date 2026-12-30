//! Los widgets en los que se escribe: `ui-text-input` y `ui-number-input`.
//!
//! Lo que se escribe en un campo de contraseña sale hacia el flujo, pero no se
//! apunta en el registro ni se enseña en ninguna pantalla.

use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};

use super::control::{Command, Control, serve};
use super::layout::{flag, number, text};
use super::live::{Live, Widget, tell};
use super::slider::plain;
use super::store::Store;
use super::text::{MAX_CHARS, readable};
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::to_number;
use crate::variant::Variant;

/// Lo que se apunta en el registro en lugar de una contraseña.
pub const HIDDEN: &str = "(oculto)";

/// Lo que se puede escribir en un campo, con los nombres de Dashboard 2.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Text,
    Password,
    Email,
    Number,
    Color,
    Date,
    Time,
    DateTime,
    Week,
    Month,
}

impl Mode {
    pub fn parse(name: &str) -> Option<Mode> {
        Some(match name {
            "" | "text" | "textarea" | "multiline" => Mode::Text,
            "password" => Mode::Password,
            "email" => Mode::Email,
            "number" => Mode::Number,
            "color" => Mode::Color,
            "date" => Mode::Date,
            "time" => Mode::Time,
            "datetime-local" => Mode::DateTime,
            "week" => Mode::Week,
            "month" => Mode::Month,
            _ => return None,
        })
    }

    /// Comprueba un texto que manda la página. Vacío vale siempre. El motivo no
    /// lleva el texto, que puede ser una contraseña.
    pub fn check(self, given: &str) -> Result<()> {
        if given.chars().nth(MAX_CHARS).is_some() {
            bail!("el texto pasa de {MAX_CHARS} caracteres");
        }
        if given.is_empty() {
            return Ok(());
        }
        let (valid, expected) = match self {
            Mode::Text | Mode::Password => return Ok(()),
            Mode::Email => (is_email(given), "una dirección de correo"),
            Mode::Number => (given.trim().parse().is_ok_and(f64::is_finite), "un número"),
            Mode::Color => (shaped(given, "#hhhhhh"), "un color"),
            Mode::Date => (shaped(given, "dddd-dd-dd"), "una fecha"),
            Mode::Time => (is_time(given), "una hora"),
            Mode::DateTime => (
                given
                    .split_once('T')
                    .is_some_and(|(date, time)| shaped(date, "dddd-dd-dd") && is_time(time)),
                "una fecha y una hora",
            ),
            Mode::Week => (shaped(given, "dddd-Wdd"), "una semana"),
            Mode::Month => (shaped(given, "dddd-dd"), "un mes"),
        };
        if !valid {
            bail!("no es {expected}");
        }
        Ok(())
    }
}

/// Algo, una arroba y algo, sin espacios: lo mismo que pide Dashboard 2.
fn is_email(text: &str) -> bool {
    let sides = text.split_once('@');
    !text.contains(char::is_whitespace)
        && sides
            .is_some_and(|(name, host)| !name.is_empty() && !host.is_empty() && !host.contains('@'))
}

/// `08:30`, con segundos y milésimas si las hay.
fn is_time(text: &str) -> bool {
    [
        "dd:dd",
        "dd:dd:dd",
        "dd:dd:dd.d",
        "dd:dd:dd.dd",
        "dd:dd:dd.ddd",
    ]
    .iter()
    .any(|shape| shaped(text, shape))
}

/// Si el texto tiene esa forma: `d` es una cifra y `h`, una hexadecimal.
fn shaped(text: &str, shape: &str) -> bool {
    text.len() == shape.len()
        && text
            .chars()
            .zip(shape.chars())
            .all(|(c, wanted)| match wanted {
                'd' => c.is_ascii_digit(),
                'h' => c.is_ascii_hexdigit(),
                other => c == other,
            })
}

struct TextInput {
    mode: Mode,
    passthru: bool,
}

pub fn build_text(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    Ok(Box::new(TextNode(Live::build(cfg, store)?)))
}

/// Lo que comparten las descripciones de los dos.
fn common_props(cfg: &NodeConfig) -> Value {
    json!({
        "label": text(cfg, "label"),
        "tooltip": text(cfg, "tooltip"),
        "onBlur": flag(cfg, "sendOnBlur", false),
        "onEnter": flag(cfg, "sendOnEnter", false),
        "delay": flag(cfg, "sendOnDelay", false)
            .then(|| number(cfg, "delay").unwrap_or(0.0).max(0.0)),
        "clearable": flag(cfg, "clearable", false),
        "icon": text(cfg, "icon"),
        "iconRight": text(cfg, "iconPosition") == "right",
        "iconOutside": text(cfg, "iconInnerPosition") == "outside",
    })
}

pub fn text_props(cfg: &NodeConfig) -> Value {
    let mut props = common_props(cfg);
    let mode = text(cfg, "mode");
    props["mode"] = json!(if mode.is_empty() { "text" } else { mode });
    props["onClear"] = json!(flag(cfg, "sendOnClear", false));
    props["maxLength"] = json!(MAX_CHARS);
    if mode == "textarea" {
        // Como en Dashboard 2, varias líneas se mandan siempre al salir.
        props["onBlur"] = json!(true);
        props["rows"] = json!(number(cfg, "height").unwrap_or(1.0).clamp(1.0, 100.0));
    }
    props
}

impl Widget for TextInput {
    fn updates(_kind: &str) -> &'static [&'static str] {
        &[
            "label",
            "mode",
            "clearable",
            "icon",
            "iconPosition",
            "iconInnerPosition",
        ]
    }

    fn read(cfg: &NodeConfig, _store: &Arc<Store>) -> Result<Self> {
        let name = text(cfg, "mode");
        let mode = Mode::parse(name);
        Ok(TextInput {
            mode: mode.with_context(|| format!("el tipo «{name}» no está soportado"))?,
            passthru: flag(cfg, "passthru", false),
        })
    }

    fn props(cfg: &NodeConfig) -> Value {
        text_props(cfg)
    }

    /// Si antes no era de contraseña, lo que se veía deja de verse.
    fn settle(&self, store: &Store, id: &str) {
        if self.mode == Mode::Password && store.get(id, "value").is_some() {
            store.set(id, "value", json!(""));
        }
    }
}

impl Control for TextInput {
    fn command(&self, args: &Value, _ctx: &NodeContext) -> Result<Command> {
        let value = args.get("value").context("falta «value»")?;
        // Nulo es haberlo borrado con el aspa.
        if !value.is_null() {
            self.mode.check(value.as_str().context("falta un texto")?)?;
        }
        let shown = if self.hides(args) {
            json!("")
        } else {
            json!(value.as_str().unwrap_or_default())
        };
        Ok(Command {
            payload: value.clone().into(),
            msg: None,
            state: Some(shown),
        })
    }

    fn logged(&self, payload: &Variant, args: &Value) -> String {
        if self.hides(args) {
            HIDDEN.into()
        } else {
            payload.to_json().to_string()
        }
    }
}

impl TextInput {
    /// Si lo escrito es una contraseña, aquí o en la pantalla que lo manda.
    fn hides(&self, args: &Value) -> bool {
        self.mode == Mode::Password || args["secret"] == true
    }
}

struct TextNode(Arc<Live<TextInput>>);

#[async_trait]
impl Node for TextNode {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        serve(&self.0, ctx);
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let live = &self.0;
        live.receive(&mut msg, ctx);
        let input = live.now();
        if let Some(payload) = msg.get("payload") {
            let mut shown = match input.mode {
                Mode::Password => String::new(),
                _ => readable(payload),
            };
            if let Some((end, _)) = shown.char_indices().nth(MAX_CHARS) {
                shown.truncate(end);
                tell(
                    ctx,
                    &format!("msg.payload pasa de {MAX_CHARS} caracteres: se corta"),
                );
            }
            live.show(json!(shown), ctx).await;
        }
        live.remember(&msg);
        if input.passthru {
            ctx.send(msg).await;
        }
        Ok(())
    }
}

struct NumberInput {
    min: Option<f64>,
    max: Option<f64>,
    passthru: bool,
}

pub fn build_number(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    Ok(Box::new(NumberNode(Live::build(cfg, store)?)))
}

pub fn number_props(cfg: &NodeConfig) -> Value {
    let mut props = common_props(cfg);
    if cfg.props.get("delay").is_none() {
        // Los de antes de que existiera el campo mandan al momento.
        props["delay"] = json!(0);
    }
    let step = number(cfg, "step").map(f64::abs).filter(|step| *step > 0.0);
    props["min"] = json!(number(cfg, "min"));
    props["max"] = json!(number(cfg, "max"));
    props["step"] = json!(step.unwrap_or(1.0));
    props["stacked"] = json!(text(cfg, "spinner") == "stacked");
    props
}

impl Widget for NumberInput {
    fn updates(_kind: &str) -> &'static [&'static str] {
        &[
            "label",
            "min",
            "max",
            "step",
            "clearable",
            "icon",
            "iconPosition",
            "iconInnerPosition",
            "spinner",
        ]
    }

    fn read(cfg: &NodeConfig, _store: &Arc<Store>) -> Result<Self> {
        let (min, max) = (number(cfg, "min"), number(cfg, "max"));
        if let (Some(min), Some(max)) = (min, max)
            && min > max
        {
            bail!("el mínimo ({min}) no puede ser mayor que el máximo ({max})");
        }
        Ok(NumberInput {
            min,
            max,
            passthru: flag(cfg, "passthru", false),
        })
    }

    fn props(cfg: &NodeConfig) -> Value {
        number_props(cfg)
    }
}

impl Control for NumberInput {
    fn command(&self, args: &Value, _ctx: &NodeContext) -> Result<Command> {
        let given = args.get("value").context("falta «value»")?;
        // Nulo es dejarlo vacío.
        if !given.is_null() {
            let value = given.as_f64().context("falta un número")?;
            if let Some(min) = self.min.filter(|min| value < *min) {
                bail!("{value} es menor que {min}");
            }
            if let Some(max) = self.max.filter(|max| value > *max) {
                bail!("{value} es mayor que {max}");
            }
        }
        Ok(Command {
            payload: given.clone().into(),
            msg: None,
            state: Some(given.clone()),
        })
    }
}

struct NumberNode(Arc<Live<NumberInput>>);

#[async_trait]
impl Node for NumberNode {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        serve(&self.0, ctx);
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let live = &self.0;
        live.receive(&mut msg, ctx);
        let input = live.now();
        if let Some(payload) = msg.get("payload") {
            let blank = payload.is_null() || payload.as_str().is_some_and(|t| t.trim().is_empty());
            let value = to_number(payload);
            if blank {
                live.show(Value::Null, ctx).await;
            } else if value.is_finite() {
                live.show(plain(value), ctx).await;
            } else {
                tell(ctx, "msg.payload no es un número");
            }
        }
        live.set_topic(&mut msg, ctx)?;
        live.remember(&msg);
        if input.passthru {
            ctx.send(msg).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_mode_accepts_what_browsers_write() {
        for (mode, good, bad) in [
            ("email", "ana@nave", "ana@"),
            ("email", "a.b@c.es", "a b@c.es"),
            ("number", "-1.5e3", "uno"),
            ("number", "7", "NaN"),
            ("color", "#00aaFF", "rojo"),
            ("date", "2026-12-29", "29/12/2026"),
            ("time", "08:30", "8:30"),
            ("time", "08:30:15.250", "08:30:"),
            ("datetime-local", "2026-12-29T08:30", "2026-12-29"),
            ("week", "2026-W53", "2026-53"),
            ("month", "2026-12", "diciembre"),
        ] {
            let mode = Mode::parse(mode).unwrap();
            assert!(mode.check(good).is_ok(), "{mode:?}: {good}");
            assert!(mode.check(bad).is_err(), "{mode:?}: {bad}");
            assert!(mode.check("").is_ok(), "{mode:?} vacío");
        }
        assert!(Mode::Text.check(&"ñ".repeat(MAX_CHARS)).is_ok());
        assert!(Mode::Text.check(&"ñ".repeat(MAX_CHARS + 1)).is_err());
    }
}
