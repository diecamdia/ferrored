//! Valores «con tipo» de la configuración de los nodos (`str`, `num`, `msg`…)
//! y comparaciones con la semántica laxa de JavaScript que usa Node-RED.

use std::cmp::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value as Json;

use crate::context::{ContextKey, Scope, Scopes};
use crate::msg::{Msg, parse_path};
use crate::variant::{Number, Variant};

/// Un valor de configuración ya validado, listo para evaluarse con cada mensaje.
#[derive(Debug, Clone)]
pub enum TypedValue {
    Const(Variant),
    /// Marca de tiempo actual en milisegundos.
    Date,
    /// Propiedad del mensaje en curso.
    MsgProp(String),
    /// Una variable de entorno, o un texto con varias: `${NOMBRE}`.
    Env(String),
    /// Una clave del contexto `flow` o `global`.
    Context(Scope, ContextKey),
}

impl TypedValue {
    /// `raw` es el valor tal cual viene en flows.json (casi siempre una cadena)
    /// y `kind`, el tipo que lo acompaña (`vt`, `tot`, `payloadType`…).
    pub fn parse(raw: &Json, kind: &str) -> Result<Self> {
        let text = match raw {
            Json::String(s) => s.clone(),
            Json::Null => String::new(),
            other => other.to_string(),
        };
        Ok(match kind {
            "str" => Self::Const(Variant::String(text)),
            "num" => Self::Const(parse_number(&text)?),
            "bool" => Self::Const(Variant::Bool(text.trim().eq_ignore_ascii_case("true"))),
            "json" => Self::Const(Variant::from(
                serde_json::from_str::<Json>(&text)
                    .with_context(|| format!("JSON no válido: {text}"))?,
            )),
            "bin" => Self::Const(parse_bytes(&text)?),
            "date" => {
                if !text.is_empty() {
                    bail!("formato de fecha no soportado todavía: «{text}»");
                }
                Self::Date
            }
            "msg" => {
                parse_path(&text)?;
                Self::MsgProp(text)
            }
            "env" => Self::Env(text),
            "flow" => Self::Context(Scope::Flow, ContextKey::parse(&text)?),
            "global" => Self::Context(Scope::Global, ContextKey::parse(&text)?),
            other => bail!("tipo de valor no soportado todavía: «{other}»"),
        })
    }

    /// Una propiedad que no existe se evalúa como `null` (no distinguimos
    /// `undefined`). Solo falla si se nombra un almacén de contexto que no existe.
    pub fn eval(&self, msg: &Msg, scopes: &Scopes) -> Result<Variant> {
        Ok(match self {
            Self::Const(v) => v.clone(),
            Self::Date => Variant::from(now_ms()),
            Self::MsgProp(path) => msg.get(path).cloned().unwrap_or(Variant::Null),
            Self::Env(text) => scopes.env.eval(text),
            Self::Context(scope, key) => {
                key.context(scopes, *scope)?.get(&key.path).unwrap_or(Variant::Null)
            }
        })
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn parse_number(text: &str) -> Result<Variant> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(Variant::from(0));
    }
    if let Ok(i) = t.parse::<i64>() {
        return Ok(Variant::from(i));
    }
    let f: f64 = t.parse().map_err(|_| anyhow!("«{text}» no es un número"))?;
    Number::from_f64(f)
        .map(Variant::Number)
        .ok_or_else(|| anyhow!("«{text}» no es un número finito"))
}

/// El tipo `bin` de Node-RED: un array JSON de bytes (`[104, 111]`) o una
/// cadena JSON, de la que se toman sus bytes en UTF-8.
fn parse_bytes(text: &str) -> Result<Variant> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(Variant::bytes(Vec::new()));
    }
    let data = match serde_json::from_str(t).with_context(|| format!("JSON no válido: {text}"))? {
        Json::String(s) => s.into_bytes(),
        Json::Array(items) => items
            .iter()
            .map(|item| item.as_u64().and_then(|n| u8::try_from(n).ok()))
            .collect::<Option<Vec<u8>>>()
            .ok_or_else(|| anyhow!("un buffer solo admite enteros entre 0 y 255"))?,
        _ => bail!("un buffer se escribe como un array de bytes o una cadena JSON"),
    };
    Ok(Variant::bytes(data))
}

/// Conversión a número al estilo de `Number(x)` en JS.
///
/// Diferencia deliberada: `null` da NaN (como `undefined`), porque aquí `null`
/// suele significar «la propiedad no existe» y no debe pasar por un cero.
pub fn to_number(v: &Variant) -> f64 {
    match v {
        Variant::Bool(b) => f64::from(u8::from(*b)),
        Variant::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Variant::String(s) => text_to_number(s),
        // Como un Buffer en JS: vale lo que valga su texto.
        Variant::Bytes(bytes) => std::str::from_utf8(bytes).map_or(f64::NAN, text_to_number),
        Variant::Null | Variant::Array(_) | Variant::Object(_) => f64::NAN,
    }
}

fn text_to_number(text: &str) -> f64 {
    let t = text.trim();
    if t.is_empty() { 0.0 } else { t.parse().unwrap_or(f64::NAN) }
}

/// Los bytes, vistos como texto: es como JS trata un Buffer al compararlo
/// con un valor primitivo.
fn bytes_as_text(v: &Variant) -> Option<Variant> {
    v.as_bytes().map(|bytes| Variant::String(String::from_utf8_lossy(bytes).into_owned()))
}

/// Igualdad laxa (`==` de JS). Los arrays, objetos y bytes se comparan entre
/// sí por contenido, ya que aquí no existe la identidad por referencia.
pub fn loose_eq(a: &Variant, b: &Variant) -> bool {
    use Variant::{Array, Bool, Bytes, Null, Object, String};
    match (a, b) {
        (Null, Null) => true,
        (Null, _) | (_, Null) => false,
        (String(x), String(y)) => x == y,
        (Bool(x), Bool(y)) => x == y,
        (Bytes(x), Bytes(y)) => x == y,
        (Array(_) | Object(_), Array(_) | Object(_)) => a == b,
        (Array(_) | Object(_), _) | (_, Array(_) | Object(_)) => false,
        (Bytes(_), _) => bytes_as_text(a).is_some_and(|a| loose_eq(&a, b)),
        (_, Bytes(_)) => bytes_as_text(b).is_some_and(|b| loose_eq(a, &b)),
        _ => to_number(a) == to_number(b),
    }
}

/// Orden relacional (`<`, `>` de JS): dos cadenas se comparan como texto y
/// cualquier otra combinación, como números. `None` si no son comparables.
pub fn compare(a: &Variant, b: &Variant) -> Option<Ordering> {
    match (a, b) {
        (Variant::String(x), Variant::String(y)) => Some(x.cmp(y)),
        (Variant::Bytes(_), _) => compare(&bytes_as_text(a)?, b),
        (_, Variant::Bytes(_)) => compare(a, &bytes_as_text(b)?),
        _ => to_number(a).partial_cmp(&to_number(b)),
    }
}

/// Conversión a cadena al estilo de `x + ""`: los objetos salen como JSON y
/// los bytes, como el texto UTF-8 que contienen.
pub fn to_js_string(v: &Variant) -> String {
    match v {
        Variant::String(s) => s.clone(),
        Variant::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() && f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
            _ => n.to_string(),
        },
        Variant::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant;
    use serde_json::json;

    #[test]
    fn loose_equality() {
        assert!(loose_eq(&variant!(1), &variant!("1")));
        assert!(loose_eq(&variant!(1.0), &variant!(1)));
        assert!(loose_eq(&variant!(true), &variant!(1)));
        assert!(loose_eq(&variant!(""), &variant!(0)));
        assert!(!loose_eq(&variant!("a"), &variant!(0)));
        assert!(!loose_eq(&variant!(null), &variant!(0)));
        assert!(!loose_eq(&variant!("true"), &variant!(true)));
        assert!(loose_eq(&variant!([1, 2]), &variant!([1, 2])));
    }

    #[test]
    fn bytes_compare_as_their_text() {
        let hola = Variant::bytes(&b"hola"[..]);
        let doce = Variant::bytes(&b"12"[..]);
        assert!(loose_eq(&hola, &Variant::bytes(&b"hola"[..])));
        assert!(loose_eq(&hola, &variant!("hola")));
        assert!(!loose_eq(&hola, &variant!("adios")));
        assert!(loose_eq(&variant!(12), &doce));
        assert!(!loose_eq(&hola, &variant!([104, 111, 108, 97])));
        assert_eq!(compare(&doce, &variant!(5)), Some(Ordering::Greater));
        assert_eq!(compare(&hola, &variant!("zzz")), Some(Ordering::Less));
        assert_eq!(to_js_string(&hola), "hola");
        assert!(to_number(&Variant::bytes(vec![0xff, 0xfe])).is_nan());
    }

    #[test]
    fn relational_order() {
        assert_eq!(compare(&variant!("15"), &variant!(10)), Some(Ordering::Greater));
        assert_eq!(compare(&variant!("9"), &variant!("10")), Some(Ordering::Greater));
        assert_eq!(compare(&variant!(null), &variant!(5)), None);
        assert_eq!(compare(&variant!("abc"), &variant!(5)), None);
    }

    #[test]
    fn typed_values() {
        let msg = Msg::with_payload(variant!({"n": 7}));
        let stores = std::sync::Arc::new(crate::context::ContextStores::default());
        let scopes = Scopes::new(&stores, "n", "pestaña");
        scopes.flow.set("limite", 10).unwrap();
        scopes.global.set("cfg.nombre", "ferrored").unwrap();
        let eval = |raw: Json, kind: &str| {
            TypedValue::parse(&raw, kind).unwrap().eval(&msg, &scopes).unwrap()
        };
        assert_eq!(eval(json!("42"), "num"), variant!(42));
        assert_eq!(eval(json!("1.5"), "num"), variant!(1.5));
        assert_eq!(eval(json!("true"), "bool"), variant!(true));
        assert_eq!(eval(json!("{\"a\":1}"), "json"), variant!({"a": 1}));
        assert_eq!(eval(json!("payload.n"), "msg"), variant!(7));
        assert_eq!(eval(json!("payload.falta"), "msg"), variant!(null));
        assert!(eval(json!(""), "date").as_u64().unwrap() > 1_600_000_000_000);
        assert_eq!(eval(json!("[104, 111, 108, 97]"), "bin"), Variant::bytes(&b"hola"[..]));
        assert_eq!(eval(json!("\"hola\""), "bin"), Variant::bytes(&b"hola"[..]));
        assert_eq!(eval(json!(""), "bin"), Variant::bytes(Vec::new()));
        assert!(TypedValue::parse(&json!("[1, 256]"), "bin").is_err());
        assert!(TypedValue::parse(&json!("{}"), "bin").is_err());
        assert!(TypedValue::parse(&json!("x"), "num").is_err());
        assert_eq!(eval(json!("limite"), "flow"), variant!(10));
        assert_eq!(eval(json!("cfg.nombre"), "global"), variant!("ferrored"));
        assert_eq!(eval(json!("#:(default)::cfg.nombre"), "global"), variant!("ferrored"));
        assert_eq!(eval(json!("falta"), "flow"), variant!(null));
        let unknown = TypedValue::parse(&json!("#:(file)::x"), "flow").unwrap();
        assert!(unknown.eval(&msg, &scopes).is_err());
        assert!(TypedValue::parse(&json!("x"), "jsonata").is_err());
    }

    #[test]
    fn js_strings() {
        assert_eq!(to_js_string(&variant!(5.0)), "5");
        assert_eq!(to_js_string(&variant!(5.25)), "5.25");
        assert_eq!(to_js_string(&variant!("x")), "x");
        assert_eq!(to_js_string(&variant!(null)), "null");
    }
}
