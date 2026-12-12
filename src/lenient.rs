//! Deserializadores tolerantes: Node-RED guarda muchos números y booleanos como
//! cadenas (`"repeat": "5"`, `"checkall": "true"`), y no siempre igual.

use serde::de::Error;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// Número, cadena numérica o vacío (`""`/`null` → `None`).
pub fn opt_f64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    match Value::deserialize(d)? {
        Value::Null => Ok(None),
        Value::Number(n) => Ok(n.as_f64()),
        Value::String(s) if s.trim().is_empty() => Ok(None),
        Value::String(s) => s
            .trim()
            .parse()
            .map(Some)
            .map_err(|_| D::Error::custom(format!("se esperaba un número, no «{s}»"))),
        other => Err(D::Error::custom(format!("se esperaba un número, no {other}"))),
    }
}

/// Booleano o las cadenas `"true"`/`"false"`.
pub fn bool<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    match Value::deserialize(d)? {
        Value::Bool(b) => Ok(b),
        Value::String(s) if s == "true" => Ok(true),
        Value::String(s) if s == "false" => Ok(false),
        other => Err(D::Error::custom(format!("se esperaba un booleano, no {other}"))),
    }
}

/// Booleano, las cadenas `"true"`/`"false"` o vacío (`""`/`null` → `None`).
pub fn opt_bool<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    match Value::deserialize(d)? {
        Value::Null => Ok(None),
        Value::String(s) if s.trim().is_empty() => Ok(None),
        Value::Bool(b) => Ok(Some(b)),
        Value::String(s) if s == "true" => Ok(Some(true)),
        Value::String(s) if s == "false" => Ok(Some(false)),
        other => Err(D::Error::custom(format!("se esperaba un booleano, no {other}"))),
    }
}
