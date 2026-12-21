//! `rbe` (el nodo «filter» de la paleta de Node-RED): deja pasar un mensaje
//! solo si su valor ha cambiado respecto al anterior (`rbe`, `rbei`) o si el
//! cambio numérico supera (`deadband`, `deadbandEq`) o no llega
//! (`narrowband`, `narrowbandEq`) a una banda, fija o en porcentaje. Lleva la
//! cuenta por separado para cada topic, salvo que se pida lo contrario.

use std::collections::HashMap;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use tracing::warn;

use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::{Msg, parse_path};
use crate::runtime::{Node, NodeContext};
use crate::value::to_js_string;
use crate::variant;
use crate::variant::Variant;

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    func: String,
    #[serde(default)]
    gap: Value,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    start: Option<f64>,
    #[serde(default)]
    inout: String,
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    septopics: Option<bool>,
    #[serde(default)]
    property: String,
    #[serde(default)]
    topi: String,
}

/// El modo de filtrado (`func` en flows.json).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Func {
    /// Pasa si el valor cambia.
    Rbe,
    /// Como `Rbe`, pero el primer valor de cada topic no pasa.
    Rbei,
    /// Pasa si el cambio es mayor que la banda.
    Deadband,
    /// Pasa si el cambio es mayor o igual que la banda.
    DeadbandEq,
    /// Pasa si el cambio es menor o igual que la banda.
    Narrowband,
    /// Pasa si el cambio es menor que la banda.
    NarrowbandEq,
}

/// Lo que se recuerda de cada topic.
enum Previous {
    Value(Variant),
    Number(f64),
}

struct Rbe {
    func: Func,
    /// La banda; con `percent`, es un porcentaje del valor anterior.
    gap: f64,
    percent: bool,
    start: Option<f64>,
    /// Con `true`, se compara con el último valor que pasó; con `false`,
    /// con el último que llegó.
    against_output: bool,
    by_topic: bool,
    property: String,
    topic: String,
    previous: HashMap<String, Previous>,
}

/// Clave que usa Node-RED cuando no se separa por topic o no hay topic.
const NO_TOPIC: &str = "_no_topic";

/// Valida la configuración de un nodo `rbe` («filter») y lo construye.
pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let func = match c.func.as_str() {
        "" | "rbe" => Func::Rbe,
        "rbei" => Func::Rbei,
        "deadband" => Func::Deadband,
        "deadbandEq" => Func::DeadbandEq,
        "narrowband" => Func::Narrowband,
        "narrowbandEq" => Func::NarrowbandEq,
        other => bail!("modo de filtro no soportado todavía: «{other}»"),
    };
    let against_output = match c.inout.as_str() {
        "" | "out" => true,
        "in" => false,
        other => bail!("valor de «inout» no válido: «{other}»"),
    };
    let gap_text = match &c.gap {
        Value::Null => String::new(),
        Value::String(s) => s.trim().to_string(),
        other => other.to_string(),
    };
    let (gap_text, percent) = match gap_text.strip_suffix('%') {
        Some(rest) => (rest.trim(), true),
        None => (gap_text.as_str(), false),
    };
    let gap = if gap_text.is_empty() {
        0.0
    } else {
        gap_text
            .parse::<f64>()
            .ok()
            .filter(|g| g.is_finite())
            .ok_or_else(|| anyhow!("banda no válida: «{}»", c.gap))?
    };
    let property = path_or(c.property, "payload")?;
    let topic = path_or(c.topi, "topic")?;
    Ok(Box::new(Rbe {
        func,
        gap,
        percent,
        start: c.start,
        against_output,
        by_topic: c.septopics.unwrap_or(true),
        property,
        topic,
        previous: HashMap::new(),
    }))
}

fn path_or(path: String, default: &str) -> Result<String> {
    let path = if path.trim().is_empty() {
        default.to_string()
    } else {
        path
    };
    parse_path(&path)?;
    Ok(path)
}

/// `parseFloat` de JavaScript: el número que haya al principio del texto,
/// ignorando lo que venga detrás (`"12.5 ºC"` → 12.5). NaN si no hay ninguno.
pub(crate) fn parse_float(text: &str) -> f64 {
    let t = text.trim_start();
    let (sign, digits) = match t.as_bytes().first() {
        Some(b'-') => (-1.0, &t[1..]),
        Some(b'+') => (1.0, &t[1..]),
        _ => (1.0, t),
    };
    if digits.starts_with("Infinity") {
        return sign * f64::INFINITY;
    }
    let bytes = digits.as_bytes();
    let mut end = 0;
    let mut seen_digit = false;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
        seen_digit = true;
    }
    if end < bytes.len() && bytes[end] == b'.' {
        end += 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
            seen_digit = true;
        }
    }
    if !seen_digit {
        return f64::NAN;
    }
    // El exponente solo cuenta si lleva al menos una cifra.
    if end < bytes.len() && matches!(bytes[end], b'e' | b'E') {
        let mut exp = end + 1;
        if exp < bytes.len() && matches!(bytes[exp], b'+' | b'-') {
            exp += 1;
        }
        let first = exp;
        while exp < bytes.len() && bytes[exp].is_ascii_digit() {
            exp += 1;
        }
        if exp > first {
            end = exp;
        }
    }
    // Lo recortado es una cifra válida para Rust: no puede fallar.
    digits[..end].parse::<f64>().map_or(f64::NAN, |n| sign * n)
}

/// `parseFloat(valor)`: números tal cual, textos y bytes según su texto, y
/// el resto (booleanos, `null`, arrays, objetos) NaN.
fn numeric(value: &Variant) -> f64 {
    match value {
        Variant::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Variant::String(s) => parse_float(s),
        Variant::Bytes(bytes) => std::str::from_utf8(bytes).map_or(f64::NAN, parse_float),
        _ => f64::NAN,
    }
}

/// Igualdad de Node-RED en `rbe`: `===` para los valores simples y
/// `RED.util.compareObjects` (por contenido) para objetos, arrays y bytes.
/// Los números se comparan por valor, aunque uno sea entero y otro decimal.
fn same(a: &Variant, b: &Variant) -> bool {
    match (a, b) {
        (Variant::Number(x), Variant::Number(y)) => x.as_f64() == y.as_f64(),
        (Variant::Array(x), Variant::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y))
        }
        (Variant::Object(x), Variant::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

/// Lo que JavaScript considera falso: `null`, `false`, `0`, `NaN` y `""`.
fn falsy(value: &Variant) -> bool {
    match value {
        Variant::Null => true,
        Variant::Bool(b) => !b,
        Variant::Number(n) => n.as_f64().is_none_or(|f| f == 0.0 || f.is_nan()),
        Variant::String(s) => s.is_empty(),
        _ => false,
    }
}

impl Rbe {
    /// Decide si un valor que cambia debe pasar, y actualiza lo recordado.
    fn by_value(&mut self, key: String, value: &Variant) -> bool {
        let first = !self.previous.contains_key(&key);
        let changed = match self.previous.get(&key) {
            Some(Previous::Value(prev)) => !same(value, prev),
            // Un número recordado por otro modo no puede darse: el modo es fijo.
            Some(Previous::Number(_)) | None => true,
        };
        if changed {
            self.previous.insert(key, Previous::Value(value.clone()));
        }
        changed && (self.func == Func::Rbe || !first)
    }

    /// Decide si un número pasa por la banda, y actualiza lo recordado.
    fn by_band(&mut self, key: String, n: f64) -> bool {
        let narrow = matches!(self.func, Func::Narrowband | Func::NarrowbandEq);
        let mut previous = match self.previous.get(&key) {
            Some(Previous::Number(p)) => Some(*p),
            _ => None,
        };
        // La banda estrecha empieza en el valor inicial o, sin él, en el primero.
        if previous.is_none() && narrow {
            previous = Some(self.start.unwrap_or(n));
        }
        let gap = if self.percent {
            let g = previous.map_or(f64::NAN, |p| (p * self.gap / 100.0).abs());
            if g.is_nan() { 0.0 } else { g }
        } else {
            self.gap
        };
        // Sin valor anterior, el primero siempre queda fuera de la banda.
        let prev = previous.unwrap_or(n - gap - 1.0);
        let diff = (n - prev).abs();
        let pass = if diff == gap {
            matches!(self.func, Func::DeadbandEq | Func::Narrowband)
        } else if diff > gap {
            matches!(self.func, Func::Deadband | Func::DeadbandEq)
        } else if diff < gap {
            narrow
        } else {
            false
        };
        let remembered = if !self.against_output || pass {
            n
        } else {
            prev
        };
        self.previous.insert(key, Previous::Number(remembered));
        pass
    }
}

#[async_trait]
impl Node for Rbe {
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        let topic = msg.get(&self.topic);
        // msg.reset olvida el topic del mensaje o, si no lo hay, todo. Después
        // el mensaje sigue su camino como cualquier otro.
        if msg.get("reset").is_some() {
            match topic {
                Some(Variant::String(t)) if self.by_topic && !t.is_empty() => {
                    self.previous.remove(t);
                }
                _ => self.previous.clear(),
            }
        }
        let Some(value) = msg.get(&self.property) else {
            return Ok(());
        };
        let key = match topic {
            Some(t) if self.by_topic && !falsy(t) => to_js_string(t),
            _ => NO_TOPIC.to_string(),
        };
        let pass = match self.func {
            Func::Rbe | Func::Rbei => self.by_value(key, value),
            _ => {
                let n = numeric(value);
                if n.is_nan() {
                    // Como Node-RED: un aviso, sin error para los `catch`.
                    let text = "no se puede filtrar por banda un valor que no es un número";
                    warn!("[{}] {text}", ctx.label());
                    ctx.publish(
                        "debug",
                        || variant!({"id": ctx.id(), "name": ctx.name(), "level": 30, "msg": text}),
                    );
                    return Ok(());
                }
                self.by_band(key, n)
            }
        };
        if pass {
            ctx.send(msg).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_floats_like_javascript() {
        assert_eq!(parse_float("12.5 ºC"), 12.5);
        assert_eq!(parse_float("  -3"), -3.0);
        assert_eq!(parse_float(".5"), 0.5);
        assert_eq!(parse_float("5."), 5.0);
        assert_eq!(parse_float("1e3x"), 1000.0);
        assert_eq!(parse_float("2e"), 2.0);
        assert_eq!(parse_float("-Infinity"), f64::NEG_INFINITY);
        assert!(parse_float("abc").is_nan());
        assert!(parse_float("").is_nan());
        assert!(parse_float(".").is_nan());
        assert!(parse_float("-").is_nan());
    }
}
