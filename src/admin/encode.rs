//! Los valores como los muestra el editor en la barra de depuración y en la
//! de contexto: un texto (`msg`) y su tipo (`format`), con lo largo recortado.

use serde_json::{Map, Value, json};

use crate::value::to_js_string;
use crate::variant::Variant;

/// Lo que se enseña de cada valor como mucho (`debugMaxLength` de Node-RED).
const MAX_LENGTH: usize = 1000;

/// `{"msg", "format"}` de un valor; `None` es `undefined`.
pub fn encode(value: Option<&Variant>) -> (String, String) {
    let Some(value) = value else {
        return ("(undefined)".into(), "undefined".into());
    };
    match value {
        Variant::Null => ("(undefined)".into(), "null".into()),
        Variant::Bool(b) => (b.to_string(), "boolean".into()),
        Variant::Number(_) => (to_js_string(value), "number".into()),
        Variant::String(s) => (truncate(s), format!("string[{}]", s.encode_utf16().count())),
        Variant::Bytes(bytes) => {
            let shown = &bytes[..bytes.len().min(MAX_LENGTH.div_ceil(2))];
            let hex: String = shown.iter().map(|b| format!("{b:02x}")).collect();
            (hex, format!("buffer[{}]", bytes.len()))
        }
        Variant::Array(items) => (
            to_json(value).to_string(),
            format!("array[{}]", items.len()),
        ),
        Variant::Object(_) => (to_json(value).to_string(), "Object".into()),
    }
}

fn truncate(text: &str) -> String {
    match text.char_indices().nth(MAX_LENGTH) {
        Some((cut, _)) => format!("{}...", &text[..cut]),
        None => text.to_string(),
    }
}

/// JSON para el editor: los bytes y lo muy largo, con las marcas `__enc__`
/// que entiende su visor de objetos.
fn to_json(value: &Variant) -> Value {
    match value {
        Variant::String(s) => Value::String(truncate(s)),
        Variant::Bytes(bytes) => json!({
            "type": "Buffer",
            "data": bytes.iter().take(MAX_LENGTH).copied().collect::<Vec<u8>>(),
            "__enc__": true,
            "length": bytes.len(),
        }),
        Variant::Array(items) if items.len() > MAX_LENGTH => json!({
            "__enc__": true,
            "type": "array",
            "data": items.iter().take(MAX_LENGTH).map(to_json).collect::<Vec<_>>(),
            "length": items.len(),
        }),
        Variant::Array(items) => Value::Array(items.iter().map(to_json).collect()),
        Variant::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), to_json(v)))
                .collect::<Map<_, _>>(),
        ),
        other => other.to_json(),
    }
}

/// Un evento `debug` de un nodo, listo para la barra de depuración: con su
/// pestaña o su subflujo (`z`), por dónde se llega a él (`path`) y el mensaje codificado.
pub fn debug_event(event: &Variant, z: Option<&str>) -> Value {
    let mut out = Map::new();
    for key in ["id", "_alias", "name", "topic", "property", "level"] {
        if let Some(value) = event.get(key) {
            out.insert(key.to_string(), value.to_json());
        }
    }
    // Lo de dentro de un subflujo ya dice dónde está.
    let path = event.get("path").and_then(Variant::as_str);
    if let Some(z) = event.get("z").and_then(Variant::as_str).or(z) {
        out.insert("z".into(), json!(z));
        out.insert("path".into(), json!(path.unwrap_or(z)));
    }
    let (msg, format) = encode(event.get("msg"));
    out.insert("msg".into(), json!(msg));
    out.insert("format".into(), json!(format));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant;

    #[test]
    fn formats_like_node_red() {
        assert_eq!(
            encode(Some(&variant!("hola"))),
            ("hola".into(), "string[4]".into())
        );
        assert_eq!(encode(Some(&variant!(42))), ("42".into(), "number".into()));
        assert_eq!(
            encode(Some(&variant!(true))),
            ("true".into(), "boolean".into())
        );
        assert_eq!(encode(None), ("(undefined)".into(), "undefined".into()));
        assert_eq!(
            encode(Some(&Variant::Null)),
            ("(undefined)".into(), "null".into())
        );
        assert_eq!(
            encode(Some(&Variant::bytes(vec![1u8, 0xab]))),
            ("01ab".into(), "buffer[2]".into())
        );
        assert_eq!(
            encode(Some(&variant!([1, 2]))),
            ("[1,2]".into(), "array[2]".into())
        );
        let (msg, format) = encode(Some(&variant!({"a": 1})));
        assert_eq!((msg.as_str(), format.as_str()), (r#"{"a":1}"#, "Object"));
    }

    #[test]
    fn long_strings_are_cut() {
        let long = "x".repeat(1500);
        let (msg, format) = encode(Some(&Variant::String(long)));
        assert_eq!(msg.len(), 1003);
        assert_eq!(format, "string[1500]");
    }

    #[test]
    fn debug_event_gets_its_tab() {
        let event = variant!({"id": "d1", "name": "", "property": "payload", "msg": "hola"});
        let out = debug_event(&event, Some("t1"));
        assert_eq!(out["z"], "t1");
        assert_eq!(out["path"], "t1");
        assert_eq!(out["format"], "string[4]");
        assert_eq!(out["property"], "payload");
    }
}
