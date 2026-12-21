//! `split`: parte un mensaje en una secuencia de mensajes, como el nodo del
//! núcleo de Node-RED. Las cadenas y los bytes se parten por un separador
//! (texto o bytes) o en trozos de longitud fija, los arrays en trozos de
//! `arraySplt` elementos y los objetos, clave a clave. Cada mensaje lleva en
//! `msg.parts` lo necesario para que un `join` en modo automático vuelva a
//! montar el original.

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;

use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::{Msg, parse_path};
use crate::runtime::{Node, NodeContext};
use crate::variant::{Object, Variant};

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    splt: Value,
    #[serde(default, rename = "spltType")]
    splt_type: String,
    #[serde(default, rename = "arraySplt", deserialize_with = "lenient::opt_f64")]
    array_splt: Option<f64>,
    #[serde(default, rename = "arraySpltType")]
    array_splt_type: String,
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    stream: Option<bool>,
    #[serde(default)]
    addname: String,
    #[serde(default)]
    property: String,
}

/// Cómo se parten las cadenas y los bytes.
enum Separator {
    /// Por un texto (`spltType: "str"`).
    Text(String),
    /// Por una secuencia de bytes (`spltType: "bin"`).
    Binary(Vec<u8>),
    /// En trozos de una longitud fija (`spltType: "len"`).
    Length(usize),
}

impl Separator {
    /// Lo que va en `msg.parts.ch` para que `join` sepa cómo volver a unir:
    /// el texto tal cual o los bytes como un array de números.
    fn ch(&self) -> Option<Variant> {
        match self {
            Separator::Text(text) => Some(Variant::from(text.as_str())),
            Separator::Binary(bytes) => Some(Variant::Array(
                bytes.iter().map(|b| Variant::from(*b)).collect(),
            )),
            Separator::Length(_) => None,
        }
    }
}

struct Split {
    property: String,
    separator: Separator,
    array_len: usize,
    stream: bool,
    addname: Option<String>,
    /// Índice del siguiente trozo (en modo stream sigue de un mensaje a otro).
    counter: u64,
    /// Final de la última cadena que no ha completado un trozo (modo stream).
    remainder: String,
    /// Lo mismo para los bytes.
    buffer: Vec<u8>,
}

/// Construye el nodo `split` a partir de su configuración de flows.json.
pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let property = if c.property.is_empty() {
        "payload".to_string()
    } else {
        c.property
    };
    parse_path(&property).context("propiedad que se divide")?;
    let addname = if c.addname.is_empty() {
        None
    } else {
        parse_path(&c.addname).context("propiedad donde se copia la clave")?;
        Some(c.addname)
    };
    let splt = match &c.splt {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    let separator = match c.splt_type.as_str() {
        "" | "str" => {
            let text = if splt.is_empty() {
                "\\n"
            } else {
                splt.as_str()
            };
            Separator::Text(unescape(text))
        }
        "bin" => {
            let bytes = parse_byte_array(&splt)
                .with_context(|| format!("separador binario no válido: «{splt}»"))?;
            if bytes.is_empty() {
                bail!("el separador binario no puede estar vacío");
            }
            Separator::Binary(bytes)
        }
        "len" => Separator::Length(
            positive_int(splt.trim().parse().ok())
                .ok_or_else(|| anyhow!("longitud de trozo no válida: «{splt}»"))?,
        ),
        other => bail!("forma de dividir no soportada todavía: «{other}»"),
    };
    if !matches!(c.array_splt_type.as_str(), "" | "len") {
        bail!(
            "forma de dividir arrays no soportada todavía: «{}»",
            c.array_splt_type
        );
    }
    let array_len = match c.array_splt {
        None => 1,
        Some(n) => positive_int(Some(n))
            .ok_or_else(|| anyhow!("longitud de trozo de array no válida: {n}"))?,
    };
    Ok(Box::new(Split {
        property,
        separator,
        array_len,
        stream: c.stream.unwrap_or(false),
        addname,
        counter: 0,
        remainder: String::new(),
        buffer: Vec::new(),
    }))
}

/// Las secuencias de escape que admite el editor en el separador de texto,
/// sustituidas en el mismo orden que Node-RED (`\e` queda en una «e», como
/// pasa allí en JavaScript). También las usa el separador de `join`.
pub(super) fn unescape(text: &str) -> String {
    text.replace("\\n", "\n")
        .replace("\\r", "\r")
        .replace("\\t", "\t")
        .replace("\\e", "e")
        .replace("\\f", "\u{c}")
        .replace("\\0", "\0")
}

/// Un array JSON de bytes, como `[13, 10]`; vacío si no hay nada escrito.
/// También lo usa el separador binario de `join`.
pub(super) fn parse_byte_array(text: &str) -> Result<Vec<u8>> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let Value::Array(items) = serde_json::from_str(text.trim())? else {
        bail!("se esperaba un array de bytes");
    };
    items
        .iter()
        .map(|item| item.as_u64().and_then(|n| u8::try_from(n).ok()))
        .collect::<Option<Vec<u8>>>()
        .ok_or_else(|| anyhow!("un byte es un entero entre 0 y 255"))
}

/// La parte entera de un número, si es al menos 1 (como `parseInt` en Node-RED).
fn positive_int(n: Option<f64>) -> Option<usize> {
    let n = n?.trunc();
    (n.is_finite() && n >= 1.0 && n <= usize::MAX as f64).then_some(n as usize)
}

/// Los trozos de `len` elementos en que se parten `total`, como rangos.
fn chunks(total: usize, len: usize) -> Vec<(usize, usize)> {
    (0..total.div_ceil(len))
        .map(|i| (i * len, ((i + 1) * len).min(total)))
        .collect()
}

/// Parte `data` por cada aparición de `sep` (que no está vacío): siempre
/// devuelve una pieza más que apariciones, quizá vacía.
fn split_bytes<'a>(data: &'a [u8], sep: &[u8]) -> Vec<&'a [u8]> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut pos = 0;
    while pos + sep.len() <= data.len() {
        if data[pos..].starts_with(sep) {
            pieces.push(&data[start..pos]);
            pos += sep.len();
            start = pos;
        } else {
            pos += 1;
        }
    }
    pieces.push(&data[start..]);
    pieces
}

/// Un identificador nuevo para la secuencia, como `RED.util.generateId()`.
fn new_id() -> String {
    format!("{:016x}", fastrand::u64(..))
}

/// Lo común a todos los mensajes que salen de una misma entrada.
struct Sequence<'a> {
    /// El mensaje de entrada sin `_msgid`: cada trozo recibe uno nuevo.
    base: Object,
    /// `msg.parts` sin `index` (ni `count`, si no se conoce todavía).
    parts: Object,
    property: &'a str,
}

impl Sequence<'_> {
    fn piece(&self, value: Variant, index: u64, count: Option<usize>) -> Result<Msg> {
        let mut parts = self.parts.clone();
        parts.insert("index".into(), Variant::from(index));
        if let Some(count) = count {
            parts.insert("count".into(), Variant::from(count));
        }
        let mut obj = self.base.clone();
        obj.insert("parts".into(), Variant::Object(parts));
        let mut msg = Msg::from_object(obj);
        msg.set(self.property, value)?;
        Ok(msg)
    }
}

impl Split {
    /// Reparte las piezas de una cadena partida por un separador. En modo
    /// stream la última se guarda para anteponerla a la siguiente entrada.
    fn text_pieces(&mut self, seq: &Sequence, mut pieces: Vec<String>) -> Result<Vec<Msg>> {
        let total = pieces.len();
        if self.stream {
            self.remainder = pieces.pop().unwrap_or_default();
        }
        let count = (!self.stream).then_some(total);
        let mut out = Vec::with_capacity(pieces.len());
        for piece in pieces {
            out.push(seq.piece(Variant::String(piece), self.counter, count)?);
            self.counter += 1;
        }
        if !self.stream {
            self.counter = 0;
        }
        Ok(out)
    }

    fn split_string(&mut self, seq: &mut Sequence, value: &str) -> Result<Vec<Msg>> {
        let data = std::mem::take(&mut self.remainder) + value;
        seq.parts.insert("type".into(), Variant::from("string"));
        match &self.separator {
            Separator::Length(len) => {
                let len = *len;
                seq.parts.insert("ch".into(), Variant::from(""));
                seq.parts.insert("len".into(), Variant::from(len));
                // Las longitudes cuentan caracteres, no bytes.
                let bounds: Vec<usize> = data
                    .char_indices()
                    .map(|(i, _)| i)
                    .chain([data.len()])
                    .collect();
                let ranges = chunks(bounds.len() - 1, len);
                let slice = |(a, b): (usize, usize)| data[bounds[a]..bounds[b]].to_string();
                let pieces: Vec<String> = ranges.iter().copied().map(slice).collect();
                let (out, rest) =
                    self.fixed_pieces(seq, pieces, len, |s| s.chars().count(), Variant::String)?;
                self.remainder = rest;
                Ok(out)
            }
            Separator::Text(sep) => {
                seq.parts.insert("ch".into(), Variant::from(sep.as_str()));
                let pieces = data.split(sep.as_str()).map(str::to_string).collect();
                self.text_pieces(seq, pieces)
            }
            Separator::Binary(bytes) => {
                if let Some(ch) = self.separator.ch() {
                    seq.parts.insert("ch".into(), ch);
                }
                let sep = String::from_utf8_lossy(bytes).into_owned();
                let pieces = data.split(sep.as_str()).map(str::to_string).collect();
                self.text_pieces(seq, pieces)
            }
        }
    }

    /// Reparte trozos de longitud fija y devuelve lo que queda pendiente.
    /// Como en Node-RED, salen todos los trozos menos el último; este sale
    /// fuera del modo stream (aunque esté incompleto, o vacío si la entrada
    /// lo está) o si está completo, y si no se guarda para la siguiente
    /// entrada.
    fn fixed_pieces<T: Default>(
        &mut self,
        seq: &Sequence,
        mut pieces: Vec<T>,
        len: usize,
        size: impl Fn(&T) -> usize,
        wrap: impl Fn(T) -> Variant,
    ) -> Result<(Vec<Msg>, T)> {
        let count = (!self.stream).then_some(pieces.len());
        if !self.stream {
            self.counter = 0;
        }
        let last = pieces.pop().unwrap_or_default();
        let mut out = Vec::with_capacity(pieces.len() + 1);
        for piece in pieces {
            out.push(seq.piece(wrap(piece), self.counter, count)?);
            self.counter += 1;
        }
        if self.stream && size(&last) != len {
            return Ok((out, last));
        }
        out.push(seq.piece(wrap(last), self.counter, count)?);
        self.counter += 1;
        Ok((out, T::default()))
    }

    fn split_bytes(&mut self, seq: &mut Sequence, value: &[u8]) -> Result<Vec<Msg>> {
        let mut data = std::mem::take(&mut self.buffer);
        data.extend_from_slice(value);
        seq.parts.insert("type".into(), Variant::from("buffer"));
        let sep = match &self.separator {
            Separator::Length(len) => {
                let len = *len;
                seq.parts.insert("len".into(), Variant::from(len));
                let pieces: Vec<Vec<u8>> = chunks(data.len(), len)
                    .into_iter()
                    .map(|(a, b)| data[a..b].to_vec())
                    .collect();
                let (out, rest) = self.fixed_pieces(seq, pieces, len, Vec::len, Variant::bytes)?;
                self.buffer = rest;
                return Ok(out);
            }
            Separator::Text(text) => text.as_bytes().to_vec(),
            Separator::Binary(bytes) => bytes.clone(),
        };
        if let Some(ch) = self.separator.ch() {
            seq.parts.insert("ch".into(), ch);
        }
        let mut pieces = split_bytes(&data, &sep);
        let total = pieces.len();
        if self.stream {
            self.buffer = pieces.pop().unwrap_or_default().to_vec();
        } else {
            self.counter = 0;
        }
        let count = (!self.stream).then_some(total);
        let mut out = Vec::with_capacity(pieces.len());
        for piece in pieces {
            out.push(seq.piece(Variant::bytes(piece.to_vec()), self.counter, count)?);
            self.counter += 1;
        }
        Ok(out)
    }

    fn split_array(&self, seq: &mut Sequence, items: &[Variant]) -> Result<Vec<Msg>> {
        seq.parts.insert("type".into(), Variant::from("array"));
        seq.parts
            .insert("len".into(), Variant::from(self.array_len));
        let ranges = chunks(items.len(), self.array_len);
        let count = ranges.len();
        ranges
            .into_iter()
            .enumerate()
            .map(|(i, (a, b))| {
                let value = if self.array_len == 1 {
                    items[a].clone()
                } else {
                    Variant::Array(items[a..b].to_vec())
                };
                seq.piece(value, i as u64, Some(count))
            })
            .collect()
    }

    fn split_object(&self, seq: &mut Sequence, map: &Object) -> Result<Vec<Msg>> {
        seq.parts.insert("type".into(), Variant::from("object"));
        let count = map.len();
        let mut out = Vec::with_capacity(count);
        for (i, (key, value)) in map.iter().enumerate() {
            seq.parts.insert("key".into(), Variant::from(key.as_str()));
            let mut msg = seq.piece(value.clone(), i as u64, Some(count))?;
            if let Some(addname) = &self.addname {
                msg.set(addname, key.as_str())?;
            }
            out.push(msg);
        }
        Ok(out)
    }
}

#[async_trait]
impl Node for Split {
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        let Some(value) = msg.get(&self.property).cloned() else {
            return Ok(());
        };
        let mut base = msg.into_object();
        base.shift_remove("_msgid");
        // Una secuencia dentro de otra: los `parts` anteriores se apilan.
        let mut parts = Object::new();
        if let Some(previous) = base.get("parts") {
            parts.insert("parts".into(), previous.clone());
        }
        parts.insert("id".into(), Variant::String(new_id()));
        if self.property != "payload" {
            parts.insert("property".into(), Variant::from(self.property.as_str()));
        }
        let property = self.property.clone();
        let mut seq = Sequence {
            base,
            parts,
            property: &property,
        };
        let out = match &value {
            Variant::String(text) => self.split_string(&mut seq, text)?,
            Variant::Bytes(bytes) => self.split_bytes(&mut seq, bytes)?,
            Variant::Array(items) => self.split_array(&mut seq, items)?,
            Variant::Object(map) => self.split_object(&mut seq, map)?,
            // Como en Node-RED, donde `Object.keys(null)` lanza una excepción.
            Variant::Null => bail!("no se puede dividir msg.{property}: es null"),
            // Números y booleanos no se dividen: el mensaje se descarta.
            Variant::Bool(_) | Variant::Number(_) => Vec::new(),
        };
        for msg in out {
            ctx.send(msg).await;
        }
        Ok(())
    }
}
