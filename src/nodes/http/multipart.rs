//! Cuerpo `multipart/form-data` del nodo `http request`: un objeto se envía
//! como un formulario, con un campo por propiedad, igual que en Node-RED (que
//! usa el paquete `form-data` de npm).

use anyhow::{Result, anyhow, bail};

use crate::value::to_js_string;
use crate::variant::{Object, Variant};

/// Un cuerpo ya montado.
pub(super) struct Form {
    /// La cabecera `content-type`, con el separador.
    pub content_type: String,
    pub body: Vec<u8>,
}

/// El formulario con las propiedades de `payload`. Los textos y los bytes van
/// tal cual; un objeto con `value`, con el `filename` y el `contentType` de sus
/// `options`; lo demás, como JSON. Lo que es `null` se omite.
pub(super) fn encode(payload: &Variant) -> Result<Form> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random)
        .map_err(|e| anyhow!("no se puede generar el separador del formulario: {e}"))?;
    encode_with(
        payload,
        &format!("ferrored{:032x}", u128::from_ne_bytes(random)),
    )
}

fn encode_with(payload: &Variant, boundary: &str) -> Result<Form> {
    let mut body = Vec::with_capacity(size_hint(payload));
    match payload {
        Variant::Object(fields) => {
            for (name, value) in fields {
                push_field(&mut body, boundary, name, value)?;
            }
        }
        Variant::Array(items) => {
            for (i, value) in items.iter().enumerate() {
                push_field(&mut body, boundary, &i.to_string(), value)?;
            }
        }
        _ => {}
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok(Form {
        content_type: format!("multipart/form-data; boundary={boundary}"),
        body,
    })
}

/// Lo que ocupan más o menos los bytes: con fotos de varios MB evita que el
/// cuerpo se copie varias veces mientras crece.
fn size_hint(payload: &Variant) -> usize {
    let field = |value: &Variant| {
        let value = value.get("value").unwrap_or(value);
        let data = match value {
            Variant::Bytes(data) => data.len(),
            Variant::String(text) => text.len(),
            _ => 0,
        };
        data + 512
    };
    payload
        .as_object()
        .map_or(0, |fields| fields.values().map(field).sum())
}

fn push_field(body: &mut Vec<u8>, boundary: &str, name: &str, field: &Variant) -> Result<()> {
    let with_options = field.as_object().filter(|o| o.contains_key("value"));
    let (value, options) = match with_options {
        Some(object) => (&object["value"], object.get("options")),
        None => (field, None),
    };
    if value.is_null() {
        return Ok(());
    }
    if with_options.is_some() && matches!(value, Variant::Object(_) | Variant::Array(_)) {
        bail!(
            "el «value» del campo «{name}» del formulario tiene que ser un texto, un número o bytes"
        );
    }
    if options
        .and_then(|o| o.get("header"))
        .is_some_and(|h| !h.is_null())
    {
        bail!(
            "la opción «header» del campo «{name}» del formulario no está soportada; usa «filename» y «contentType»"
        );
    }

    // Como en Node-RED, las opciones pueden ser solo el nombre del fichero.
    let text = |options: &Object, key: &str| {
        let value = options.get(key).filter(|v| !v.is_null()).map(to_js_string);
        value.filter(|v| !v.is_empty())
    };
    let (filename, content_type) = match options {
        Some(Variant::String(filename)) => (Some(filename.clone()), None),
        Some(Variant::Object(options)) => (
            text(options, "filepath").or_else(|| {
                let filename = text(options, "filename")?;
                Some(filename.rsplit('/').next().unwrap_or_default().to_string())
            }),
            text(options, "contentType"),
        ),
        _ => (None, None),
    };
    let filename = filename.filter(|f| !f.is_empty());
    let content_type = content_type
        .or_else(|| {
            filename
                .as_deref()
                .and_then(content_type_of)
                .map(String::from)
        })
        .or_else(|| {
            value
                .is_bytes()
                .then(|| "application/octet-stream".to_string())
        });

    let mut header = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"",
        escape(name)
    );
    if let Some(filename) = &filename {
        header.push_str(&format!("; filename=\"{}\"", escape(filename)));
    }
    if let Some(content_type) = &content_type {
        if content_type.chars().any(char::is_control) {
            bail!("el «contentType» del campo «{name}» del formulario no es válido");
        }
        header.push_str(&format!("\r\nContent-Type: {content_type}"));
    }
    header.push_str("\r\n\r\n");
    body.extend_from_slice(header.as_bytes());
    match value {
        Variant::Bytes(data) => body.extend_from_slice(data),
        Variant::Object(_) | Variant::Array(_) => {
            body.extend_from_slice(value.to_json().to_string().as_bytes())
        }
        // Un booleano o un número sueltos salen igual como JSON que como texto.
        simple => body.extend_from_slice(to_js_string(simple).as_bytes()),
    }
    body.extend_from_slice(b"\r\n");
    Ok(())
}

/// Un nombre de campo o de fichero dentro de sus comillas, con el escapado de
/// los navegadores (WHATWG): sin él, unas comillas o un salto de línea en el
/// nombre dejarían añadir cabeceras o campos. Los acentos van en UTF-8.
fn escape(name: &str) -> String {
    name.replace('"', "%22")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// El tipo de un fichero por su extensión, para los más corrientes.
fn content_type_of(filename: &str) -> Option<&'static str> {
    let (_, extension) = filename.rsplit_once('.')?;
    Some(match extension.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "tif" | "tiff" => "image/tiff",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "xml" => "application/xml",
        "zip" => "application/zip",
        "csv" => "text/csv",
        "txt" | "log" => "text/plain",
        "htm" | "html" => "text/html",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant;

    fn body(payload: Variant) -> String {
        String::from_utf8(encode_with(&payload, "SEP").unwrap().body).unwrap()
    }

    #[test]
    fn every_kind_of_field() {
        let mut payload = variant!({
            "texto": "añil", "numero": 7, "si": true, "nada": null,
            "objeto": {"a": [1, 2]}, "lista": ["x"],
            "sin": {"value": null},
            "fichero": {"value": "hola", "options": {"filename": "/tmp/nota.TXT"}},
            "corto": {"value": 3, "options": "dato.bin"},
        });
        let fields = payload.as_object_mut().unwrap();
        fields.insert("bytes".into(), Variant::bytes(&b"\x01\x02"[..]));
        assert_eq!(
            body(payload),
            "--SEP\r\nContent-Disposition: form-data; name=\"texto\"\r\n\r\nañil\r\n\
             --SEP\r\nContent-Disposition: form-data; name=\"numero\"\r\n\r\n7\r\n\
             --SEP\r\nContent-Disposition: form-data; name=\"si\"\r\n\r\ntrue\r\n\
             --SEP\r\nContent-Disposition: form-data; name=\"objeto\"\r\n\r\n{\"a\":[1,2]}\r\n\
             --SEP\r\nContent-Disposition: form-data; name=\"lista\"\r\n\r\n[\"x\"]\r\n\
             --SEP\r\nContent-Disposition: form-data; name=\"fichero\"; filename=\"nota.TXT\"\r\n\
             Content-Type: text/plain\r\n\r\nhola\r\n\
             --SEP\r\nContent-Disposition: form-data; name=\"corto\"; filename=\"dato.bin\"\r\n\r\n3\r\n\
             --SEP\r\nContent-Disposition: form-data; name=\"bytes\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n\u{1}\u{2}\r\n\
             --SEP--\r\n"
        );
    }

    #[test]
    fn names_cannot_add_headers() {
        let evil = "a\"\r\nX-Colada: 1\r\n\r\n\"ñ";
        let payload = variant!({evil: {"value": "v", "options": {"filename": evil}}});
        let escaped = "a%22%0D%0AX-Colada: 1%0D%0A%0D%0A%22ñ";
        assert_eq!(
            body(payload),
            format!(
                "--SEP\r\nContent-Disposition: form-data; name=\"{escaped}\"; \
                 filename=\"{escaped}\"\r\n\r\nv\r\n--SEP--\r\n"
            )
        );
        let payload =
            variant!({"a": {"value": "v", "options": {"contentType": "text/plain\r\nX: 1"}}});
        assert!(encode_with(&payload, "SEP").is_err());
    }

    #[test]
    fn what_cannot_be_sent_is_an_error() {
        assert!(encode(&variant!({"a": {"value": {"b": 1}}})).is_err());
        let header = variant!({"a": {"value": "x", "options": {"header": {"X-Otra": "1"}}}});
        assert!(encode(&header).is_err());
        assert_ne!(
            encode(&variant!({})).unwrap().content_type,
            encode(&variant!({})).unwrap().content_type
        );
    }
}
