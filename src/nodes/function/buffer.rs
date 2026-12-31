//! El `Buffer` de Node.js dentro del nodo `function`: una subclase de
//! `Uint8Array`. Los métodos están en `buffer.js`; aquí, lo que recorre los
//! datos byte a byte (codificaciones, comparar, buscar), que en JavaScript
//! sería lento con una foto de varios MB.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use rquickjs::{
    Ctx, Exception, Function as JsFunction, Object as JsObject, TypedArray, Value as JsValue,
};

use super::convert::bytes_of;
use crate::variant::Bytes;

const SOURCE: &str = include_str!("buffer.js");

/// Deja en `host.loadBuffer` lo que crea la clase la primera vez que hace falta.
pub(super) fn install<'js>(ctx: &Ctx<'js>, host: &JsObject<'js>) -> rquickjs::Result<()> {
    let load = |ctx: Ctx<'js>, logging: JsValue<'js>| -> rquickjs::Result<JsValue<'js>> {
        let define: JsFunction = ctx.eval(SOURCE)?;
        define.call((native(&ctx)?, logging))
    };
    host.set("loadBuffer", JsFunction::new(ctx.clone(), load)?)
}

fn native<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<JsObject<'js>> {
    let native = JsObject::new(ctx.clone())?;
    let encode = |ctx: Ctx<'js>, text: String, encoding: String| {
        // Copiado: así cuenta en el límite de memoria del motor.
        TypedArray::<u8>::new_copy(ctx, encode(text, &encoding))
    };
    native.set("encode", JsFunction::new(ctx.clone(), encode)?)?;
    let decode = |ctx: Ctx<'js>, data: JsValue<'js>, encoding: String| {
        rquickjs::Result::Ok(decode(&view(&ctx, data)?, &encoding))
    };
    native.set("decode", JsFunction::new(ctx.clone(), decode)?)?;
    let length = |text: String, encoding: String| byte_length(&text, &encoding);
    native.set("byteLength", JsFunction::new(ctx.clone(), length)?)?;
    let compare = |ctx: Ctx<'js>, a: JsValue<'js>, b: JsValue<'js>| {
        rquickjs::Result::Ok(view(&ctx, a)?.cmp(&view(&ctx, b)?) as i32)
    };
    native.set("compare", JsFunction::new(ctx.clone(), compare)?)?;
    let find = |ctx: Ctx<'js>, data: JsValue<'js>, what: JsValue<'js>, from: usize, last: bool| {
        let found = find(&view(&ctx, data)?, &view(&ctx, what)?, from, last);
        rquickjs::Result::Ok(found.map_or(-1.0, |at| at as f64))
    };
    native.set("indexOf", JsFunction::new(ctx.clone(), find)?)?;
    Ok(native)
}

fn view<'js>(ctx: &Ctx<'js>, data: JsValue<'js>) -> rquickjs::Result<Bytes> {
    data.as_object()
        .and_then(bytes_of)
        .ok_or_else(|| Exception::throw_type(ctx, "se esperaba un Buffer o un Uint8Array"))
}

/// De texto a bytes. `encoding` es uno de los nombres de `NAMES` en `buffer.js`.
/// Como en Node.js, lo que no vale en `hex` o en `base64` no es un error.
fn encode(text: String, encoding: &str) -> Vec<u8> {
    match encoding {
        "hex" => {
            let digit = |byte: u8| char::from(byte).to_digit(16);
            text.as_bytes()
                .as_chunks::<2>()
                .0
                .iter()
                .map_while(|[high, low]| Some((digit(*high)? * 16 + digit(*low)?) as u8))
                .collect()
        }
        "base64" | "base64url" => from_base64(&text),
        "latin1" | "ascii" => text.encode_utf16().map(|unit| unit as u8).collect(),
        "utf16le" => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        _ => text.into_bytes(),
    }
}

/// Admite los dos alfabetos, se salta lo que no es de ninguno (espacios, saltos
/// de línea), no exige el relleno y acaba en el primer `=`.
fn from_base64(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3 + 3);
    let (mut bits, mut count) = (0u32, 0);
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        bits = bits << 6 | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    out
}

fn decode(data: &[u8], encoding: &str) -> String {
    match encoding {
        "hex" => {
            const DIGITS: &[u8; 16] = b"0123456789abcdef";
            let mut out = String::with_capacity(data.len() * 2);
            for byte in data {
                out.push(char::from(DIGITS[usize::from(byte >> 4)]));
                out.push(char::from(DIGITS[usize::from(byte & 15)]));
            }
            out
        }
        "base64" => STANDARD.encode(data),
        "base64url" => URL_SAFE_NO_PAD.encode(data),
        "latin1" => data.iter().copied().map(char::from).collect(),
        "ascii" => data.iter().map(|byte| char::from(byte & 0x7f)).collect(),
        "utf16le" => {
            let units = data.as_chunks::<2>().0.iter();
            char::decode_utf16(units.map(|pair| u16::from_le_bytes(*pair)))
                .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect()
        }
        _ => String::from_utf8_lossy(data).into_owned(),
    }
}

/// Lo que ocuparía el texto, como lo calcula Node.js: en `hex` y `base64`, por
/// su longitud, sin mirar si es válido.
fn byte_length(text: &str, encoding: &str) -> usize {
    let units = || text.encode_utf16().count();
    match encoding {
        "hex" => units() / 2,
        "base64" | "base64url" => {
            let padding = text
                .bytes()
                .rev()
                .take(2)
                .take_while(|b| *b == b'=')
                .count();
            (units() - padding) * 3 / 4
        }
        "latin1" | "ascii" => units(),
        "utf16le" => units() * 2,
        _ => text.len(),
    }
}

/// Dónde está `what`: el primero desde `from` o, con `last`, el último que
/// empieza en `from` o antes.
fn find(data: &[u8], what: &[u8], from: usize, last: bool) -> Option<usize> {
    if what.is_empty() {
        return Some(from);
    }
    if last {
        let end = data.len().min(from.saturating_add(what.len()));
        data[..end].windows(what.len()).rposition(|w| w == what)
    } else {
        let rest = data.get(from..)?;
        let found = rest.windows(what.len()).position(|w| w == what)?;
        Some(from + found)
    }
}
