//! El tipo de los valores que viajan en los mensajes y se guardan en el
//! contexto: lo mismo que cabe en JSON y, además, bytes.
//!
//! Los bytes son un valor más (el `Buffer` de Node-RED), no una cadena ni un
//! array de números: una imagen o una trama binaria pasan de nodo en nodo sin
//! codificarse, y clonarlos no copia los datos.

use std::fmt::{self, Display, Write as _};

pub use bytes::Bytes;
use indexmap::IndexMap;
pub use serde_json::Number;
use serde_json::Value as Json;

/// Un objeto: claves de texto que conservan el orden de inserción.
pub type Object = IndexMap<String, Variant>;

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Variant {
    #[default]
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Bytes(Bytes),
    Array(Vec<Variant>),
    Object(Object),
}

/// Construye un [`Variant`] con la sintaxis de `serde_json::json!`:
/// `variant!({"temperatura": 21.5, "etiquetas": ["a", "b"]})`.
///
/// Dentro se pueden interpolar números, cadenas y booleanos de Rust. Los
/// bytes no tienen sintaxis literal: se añaden después con [`Variant::Bytes`].
#[macro_export]
macro_rules! variant {
    ($($json:tt)+) => {
        $crate::Variant::from($crate::__serde_json::json!($($json)+))
    };
}

impl Variant {
    /// Bytes a partir de cualquier cosa que los contenga (`Vec<u8>`, `&'static [u8]`…).
    pub fn bytes(data: impl Into<Bytes>) -> Self {
        Variant::Bytes(data.into())
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Variant::Null)
    }

    pub fn is_bool(&self) -> bool {
        matches!(self, Variant::Bool(_))
    }

    pub fn is_number(&self) -> bool {
        matches!(self, Variant::Number(_))
    }

    pub fn is_string(&self) -> bool {
        matches!(self, Variant::String(_))
    }

    pub fn is_bytes(&self) -> bool {
        matches!(self, Variant::Bytes(_))
    }

    pub fn is_array(&self) -> bool {
        matches!(self, Variant::Array(_))
    }

    pub fn is_object(&self) -> bool {
        matches!(self, Variant::Object(_))
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Variant::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Variant::Number(n) => n.as_f64(),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Variant::Number(n) => n.as_i64(),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Variant::Number(n) => n.as_u64(),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Variant::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&Bytes> {
        match self {
            Variant::Bytes(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&Vec<Variant>> {
        match self {
            Variant::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_array_mut(&mut self) -> Option<&mut Vec<Variant>> {
        match self {
            Variant::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&Object> {
        match self {
            Variant::Object(map) => Some(map),
            _ => None,
        }
    }

    pub fn as_object_mut(&mut self) -> Option<&mut Object> {
        match self {
            Variant::Object(map) => Some(map),
            _ => None,
        }
    }

    /// La propiedad `key`, si esto es un objeto y la tiene.
    pub fn get(&self, key: &str) -> Option<&Variant> {
        self.as_object()?.get(key)
    }

    /// Versión JSON del valor. Los bytes salen como los serializa Node.js:
    /// `{"type": "Buffer", "data": [104, 111, 108, 97]}`. La conversión
    /// inversa no los reconoce, así que el viaje de ida y vuelta no es exacto.
    pub fn to_json(&self) -> Json {
        match self {
            Variant::Null => Json::Null,
            Variant::Bool(b) => Json::Bool(*b),
            Variant::Number(n) => Json::Number(n.clone()),
            Variant::String(s) => Json::String(s.clone()),
            Variant::Bytes(bytes) => {
                let data = bytes.iter().map(|byte| Json::from(*byte)).collect();
                serde_json::json!({"type": "Buffer", "data": Json::Array(data)})
            }
            Variant::Array(items) => Json::Array(items.iter().map(Variant::to_json).collect()),
            Variant::Object(map) => {
                Json::Object(map.iter().map(|(k, v)| (k.clone(), v.to_json())).collect())
            }
        }
    }
}

impl From<Json> for Variant {
    fn from(json: Json) -> Self {
        match json {
            Json::Null => Variant::Null,
            Json::Bool(b) => Variant::Bool(b),
            Json::Number(n) => Variant::Number(n),
            Json::String(s) => Variant::String(s),
            Json::Array(items) => Variant::Array(items.into_iter().map(Variant::from).collect()),
            Json::Object(map) => {
                Variant::Object(map.into_iter().map(|(k, v)| (k, Variant::from(v))).collect())
            }
        }
    }
}

impl From<bool> for Variant {
    fn from(b: bool) -> Self {
        Variant::Bool(b)
    }
}

macro_rules! from_integer {
    ($($ty:ty)*) => {$(
        impl From<$ty> for Variant {
            fn from(n: $ty) -> Self {
                Variant::Number(Number::from(n))
            }
        }
    )*};
}
from_integer!(i32 i64 u8 u32 u64 usize);

impl From<f64> for Variant {
    /// NaN e infinito no tienen representación: se quedan en `null`, como en JSON.
    fn from(f: f64) -> Self {
        Number::from_f64(f).map_or(Variant::Null, Variant::Number)
    }
}

impl From<&str> for Variant {
    fn from(s: &str) -> Self {
        Variant::String(s.to_string())
    }
}

impl From<String> for Variant {
    fn from(s: String) -> Self {
        Variant::String(s)
    }
}

impl From<Bytes> for Variant {
    fn from(bytes: Bytes) -> Self {
        Variant::Bytes(bytes)
    }
}

impl From<Vec<Variant>> for Variant {
    fn from(items: Vec<Variant>) -> Self {
        Variant::Array(items)
    }
}

impl From<Object> for Variant {
    fn from(map: Object) -> Self {
        Variant::Object(map)
    }
}

/// Bytes que se enseñan de un valor binario antes de abreviar.
const SHOWN_BYTES: usize = 50;

/// Texto compacto con forma de JSON, para depurar. Los bytes se muestran
/// como en Node.js: `<Buffer 68 6f 6c 61>`.
impl Display for Variant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Variant::Null => f.write_str("null"),
            Variant::Bool(b) => write!(f, "{b}"),
            Variant::Number(n) => write!(f, "{n}"),
            Variant::String(s) => write_quoted(f, s),
            Variant::Bytes(bytes) => {
                f.write_str("<Buffer")?;
                for byte in bytes.iter().take(SHOWN_BYTES) {
                    write!(f, " {byte:02x}")?;
                }
                if bytes.len() > SHOWN_BYTES {
                    write!(f, " … {} bytes más", bytes.len() - SHOWN_BYTES)?;
                }
                f.write_char('>')
            }
            Variant::Array(items) => {
                f.write_char('[')?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_char(',')?;
                    }
                    write!(f, "{item}")?;
                }
                f.write_char(']')
            }
            Variant::Object(map) => write_object(f, map),
        }
    }
}

pub(crate) fn write_object(f: &mut fmt::Formatter<'_>, map: &Object) -> fmt::Result {
    f.write_char('{')?;
    for (i, (key, value)) in map.iter().enumerate() {
        if i > 0 {
            f.write_char(',')?;
        }
        write_quoted(f, key)?;
        write!(f, ":{value}")?;
    }
    f.write_char('}')
}

fn write_quoted(f: &mut fmt::Formatter<'_>, text: &str) -> fmt::Result {
    // Serializar una cadena a JSON no puede fallar.
    f.write_str(&serde_json::to_string(text).map_err(|_| fmt::Error)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn builds_from_json_syntax() {
        let n = 3;
        let v = variant!({"a": [1, "dos", null], "b": {"c": true}, "n": n});
        assert_eq!(v.get("a").and_then(Variant::as_array).map(Vec::len), Some(3));
        assert_eq!(v.get("b").and_then(|b| b.get("c")), Some(&Variant::Bool(true)));
        assert_eq!(v.get("n").and_then(Variant::as_u64), Some(3));
        assert_eq!(v.get("falta"), None);
        // El orden de las claves no cuenta al comparar.
        assert_eq!(variant!({"x": 1, "y": 2}), variant!({"y": 2, "x": 1}));
        assert_eq!(Variant::from(f64::NAN), Variant::Null);
    }

    #[test]
    fn bytes_are_a_value_of_their_own() {
        let hola = Variant::bytes(&b"hola"[..]);
        assert!(hola.is_bytes() && !hola.is_string() && !hola.is_array());
        assert_eq!(hola.as_bytes().map(|b| b.len()), Some(4));
        assert_ne!(hola, variant!("hola"));
        assert_ne!(hola, variant!([104, 111, 108, 97]));
        assert_eq!(hola, Variant::bytes(vec![104, 111, 108, 97]));
        assert_eq!(hola.to_json(), json!({"type": "Buffer", "data": [104, 111, 108, 97]}));
    }

    #[test]
    fn displays_like_json_with_buffers() {
        let mut v = variant!({"texto": "con \"comillas\"", "lista": [1, 2.5, null]});
        v.as_object_mut().unwrap().insert("bin".into(), Variant::bytes(vec![0, 255, 16]));
        assert_eq!(
            v.to_string(),
            r#"{"texto":"con \"comillas\"","lista":[1,2.5,null],"bin":<Buffer 00 ff 10>}"#
        );
        let big = Variant::bytes(vec![7; 60]).to_string();
        assert!(big.ends_with("07 … 10 bytes más>"), "{big}");
    }
}
