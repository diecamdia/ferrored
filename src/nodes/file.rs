//! Nodos `file` (escribe, añade a o borra un fichero) y `file in` (lo lee
//! entero como texto o bytes, por líneas o por trozos), con la misma
//! configuración que los nodos de almacenamiento del núcleo de Node-RED.

use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Result, bail};
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as BASE64, STANDARD_NO_PAD as BASE64_NO_PAD};
use serde::Deserialize;
use serde_json::Value as Json;
use tokio::fs::{self, File, OpenOptions};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tracing::warn;

use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::{TypedValue, to_js_string};
use crate::variant;
use crate::variant::Variant;

/// Fin de línea que añade `file` con «añadir salto de línea», como `os.EOL`.
const EOL: &str = if cfg!(windows) { "\r\n" } else { "\n" };

/// Tamaño de los trozos de `file in` en modo `stream`: el `highWaterMark` por
/// defecto de `fs.createReadStream` en Node.js.
const CHUNK: usize = 64 * 1024;

/// Codificaciones de texto soportadas. `none` es UTF-8.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Encoding {
    Utf8,
    Ascii,
    /// `binary` o `latin1`: un byte por carácter.
    Latin1,
    Utf16Le,
    Base64,
    Hex,
}

impl Encoding {
    fn parse(name: &str) -> Result<Self> {
        Ok(match name.trim().to_ascii_lowercase().as_str() {
            "" | "none" | "utf8" | "utf-8" => Self::Utf8,
            "ascii" => Self::Ascii,
            "binary" | "latin1" => Self::Latin1,
            "ucs2" | "ucs-2" | "utf16le" | "utf-16le" => Self::Utf16Le,
            "base64" => Self::Base64,
            "hex" => Self::Hex,
            other => bail!("la codificación «{other}» no está soportada todavía"),
        })
    }

    /// Se puede partir en líneas buscando el byte `\n`.
    fn ascii_compatible(self) -> bool {
        matches!(self, Self::Utf8 | Self::Ascii | Self::Latin1)
    }

    /// Texto a bytes, como `iconv.encode`. Con `base64` y `hex` el texto se
    /// interpreta en esa notación, como hace `Buffer.from(texto, "base64")`.
    fn encode(self, text: &str) -> Vec<u8> {
        match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Ascii => text
                .chars()
                .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
                .collect(),
            // Como Node.js, se queda con el byte bajo de cada unidad UTF-16.
            Self::Latin1 => text.encode_utf16().map(|u| u as u8).collect(),
            Self::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            Self::Base64 => decode_base64(text),
            Self::Hex => decode_hex(text),
        }
    }

    /// Bytes a texto, como `iconv.decode`; lo que no se puede decodificar
    /// queda como U+FFFD.
    fn decode(self, data: &[u8]) -> String {
        match self {
            Self::Utf8 => String::from_utf8_lossy(data).into_owned(),
            Self::Ascii => data
                .iter()
                .map(|&b| {
                    if b.is_ascii() {
                        b as char
                    } else {
                        char::REPLACEMENT_CHARACTER
                    }
                })
                .collect(),
            Self::Latin1 => data.iter().map(|&b| b as char).collect(),
            Self::Utf16Le => {
                let units = data
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| u16::from_le_bytes(*p));
                let mut text: String = char::decode_utf16(units)
                    .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                    .collect();
                if data.len() % 2 == 1 {
                    text.push(char::REPLACEMENT_CHARACTER);
                }
                text
            }
            Self::Base64 => BASE64.encode(data),
            Self::Hex => data.iter().map(|b| format!("{b:02x}")).collect(),
        }
    }
}

/// Base64 tolerante, como `Buffer.from(texto, "base64")`: admite también el
/// alfabeto URL, ignora lo que no es base64 y no exige el relleno.
fn decode_base64(text: &str) -> Vec<u8> {
    let mut clean: String = text
        .chars()
        .filter_map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '+' | '/' => Some(c),
            '-' => Some('+'),
            '_' => Some('/'),
            _ => None,
        })
        .collect();
    if clean.len() % 4 == 1 {
        clean.pop();
    }
    // Tras limpiar solo quedan caracteres del alfabeto: no puede fallar.
    BASE64_NO_PAD.decode(clean).unwrap_or_default()
}

/// Hexadecimal como `Buffer.from(texto, "hex")`: se detiene en el primer par
/// que no es válido.
fn decode_hex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map_while(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|p| u8::from_str_radix(p, 16).ok())
        })
        .collect()
}

/// El nombre del fichero: un valor con tipo (`str`, `msg`, `env`, `flow`,
/// `global`). Los flujos anteriores a Node-RED 3 no traen `filenameType`: si
/// el nombre está vacío se toma de `msg.filename`.
fn filename_value(filename: &Json, kind: &str) -> Result<TypedValue> {
    if kind.is_empty() {
        let empty = match filename {
            Json::Null => true,
            Json::String(s) => s.is_empty(),
            _ => false,
        };
        if empty {
            return TypedValue::parse(&Json::String("filename".into()), "msg");
        }
        return TypedValue::parse(filename, "str");
    }
    TypedValue::parse(filename, kind)
}

/// Evalúa el nombre del fichero con el mensaje; vacío si no hay ninguno.
fn eval_filename(value: &TypedValue, msg: &Msg, ctx: &NodeContext) -> Result<String> {
    Ok(match value.eval(msg, ctx.scopes())? {
        Variant::Null => String::new(),
        Variant::String(s) => s,
        other => to_js_string(&other),
    })
}

/// Código de error al estilo de Node.js (`ENOENT`…) para `msg.error.code`.
fn error_code(e: &std::io::Error) -> Option<&'static str> {
    Some(match e.kind() {
        ErrorKind::NotFound => "ENOENT",
        ErrorKind::PermissionDenied => "EACCES",
        ErrorKind::AlreadyExists => "EEXIST",
        ErrorKind::IsADirectory => "EISDIR",
        ErrorKind::NotADirectory => "ENOTDIR",
        ErrorKind::DirectoryNotEmpty => "ENOTEMPTY",
        ErrorKind::StorageFull => "ENOSPC",
        ErrorKind::ReadOnlyFilesystem => "EROFS",
        _ => return None,
    })
}

// ---------------------------------------------------------------- file

#[derive(Deserialize)]
struct FileConfig {
    #[serde(default)]
    filename: Json,
    #[serde(default, rename = "filenameType")]
    filename_type: String,
    #[serde(default, rename = "appendNewline", deserialize_with = "lenient::bool")]
    append_newline: bool,
    #[serde(default, rename = "createDir", deserialize_with = "lenient::bool")]
    create_dir: bool,
    /// `"false"` (añadir), `"true"` (sobrescribir) o `"delete"`; a veces llega
    /// como booleano.
    #[serde(default, rename = "overwriteFile")]
    overwrite_file: Json,
    #[serde(default)]
    encoding: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Action {
    Append,
    Overwrite,
    Delete,
}

struct FileOut {
    filename: TypedValue,
    action: Action,
    append_newline: bool,
    create_dir: bool,
    /// `None` con «según msg.encoding» (`setbymsg`).
    encoding: Option<Encoding>,
}

/// Construye un nodo `file`.
pub fn build_out(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: FileConfig = cfg.parse()?;
    let action = match &c.overwrite_file {
        Json::Bool(false) | Json::Null => Action::Append,
        Json::Bool(true) => Action::Overwrite,
        Json::String(s) => match s.as_str() {
            "false" | "" => Action::Append,
            "true" => Action::Overwrite,
            "delete" => Action::Delete,
            other => bail!("acción desconocida «{other}»"),
        },
        other => bail!("acción desconocida {other}"),
    };
    let encoding = match c.encoding.as_str() {
        "setbymsg" => None,
        name => Some(Encoding::parse(name)?),
    };
    Ok(Box::new(FileOut {
        filename: filename_value(&c.filename, &c.filename_type)?,
        action,
        append_newline: c.append_newline,
        create_dir: c.create_dir,
        encoding,
    }))
}

impl FileOut {
    /// Los bytes que se escriben: los bytes tal cual; el resto, como texto
    /// (objetos y arrays en JSON) en la codificación elegida.
    fn data(&self, payload: &Variant, msg: &Msg) -> Result<Vec<u8>> {
        let mut text = match payload {
            Variant::Bytes(b) => return Ok(b.to_vec()),
            Variant::String(s) => s.clone(),
            Variant::Object(_) | Variant::Array(_) | Variant::Null => payload.to_json().to_string(),
            other => to_js_string(other),
        };
        // El último trozo de una secuencia de texto partida no lleva salto.
        let last_part = msg.get("parts.type").and_then(Variant::as_str) == Some("string")
            && match (msg.get("parts.count"), msg.get("parts.index")) {
                (Some(count), Some(index)) => {
                    matches!((count.as_f64(), index.as_f64()), (Some(c), Some(i)) if c == i + 1.0)
                }
                _ => false,
            };
        if self.append_newline && !last_part {
            text.push_str(EOL);
        }
        let encoding = match self.encoding {
            Some(encoding) => encoding,
            None => Encoding::parse(
                msg.get("encoding")
                    .and_then(Variant::as_str)
                    .unwrap_or("none"),
            )?,
        };
        Ok(encoding.encode(&text))
    }
}

#[async_trait]
impl Node for FileOut {
    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let filename = match eval_filename(&self.filename, &msg, ctx) {
            Ok(name) => name,
            Err(e) => {
                ctx.error(&format!("{e:#}"), Some(msg)).await;
                return Ok(());
            }
        };
        msg.set("filename", filename.clone())?;
        if filename.is_empty() {
            warn!("[{}] no se ha indicado el nombre del fichero", ctx.label());
            return Ok(());
        }

        if self.action == Action::Delete {
            match fs::remove_file(&filename).await {
                Ok(()) => ctx.send(msg).await,
                Err(e) => {
                    ctx.error(&format!("no se pudo borrar el fichero: {e}"), Some(msg))
                        .await
                }
            }
            return Ok(());
        }

        // Sin payload no se escribe nada ni sale nada.
        let Some(payload) = msg.get("payload") else {
            return Ok(());
        };
        let data = match self.data(payload, &msg) {
            Ok(data) => data,
            Err(e) => {
                ctx.error(&format!("{e:#}"), Some(msg)).await;
                return Ok(());
            }
        };

        if self.create_dir
            && let Some(dir) = Path::new(&filename)
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
            && let Err(e) = fs::create_dir_all(dir).await
        {
            ctx.error(&format!("no se pudo crear el fichero: {e}"), Some(msg))
                .await;
            return Ok(());
        }

        let written = match self.action {
            Action::Overwrite => fs::write(&filename, &data)
                .await
                .map_err(|e| format!("no se pudo escribir el fichero: {e}")),
            _ => append(&filename, &data)
                .await
                .map_err(|e| format!("no se pudo añadir al fichero: {e}")),
        };
        match written {
            Ok(()) => ctx.send(msg).await,
            Err(text) => ctx.error(&text, Some(msg)).await,
        }
        Ok(())
    }
}

async fn append(filename: &str, data: &[u8]) -> std::io::Result<()> {
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(filename)
        .await?;
    file.write_all(data).await?;
    file.flush().await
}

// ---------------------------------------------------------------- file in

#[derive(Deserialize)]
struct FileInConfig {
    #[serde(default)]
    filename: Json,
    #[serde(default, rename = "filenameType")]
    filename_type: String,
    #[serde(default)]
    format: String,
    #[serde(default, rename = "sendError", deserialize_with = "lenient::opt_bool")]
    send_error: Option<bool>,
    #[serde(default)]
    encoding: String,
    #[serde(default, rename = "allProps", deserialize_with = "lenient::bool")]
    all_props: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Format {
    /// Un mensaje con el fichero entero como texto.
    Text,
    /// Un mensaje con el fichero entero como bytes.
    Buffer,
    /// Un mensaje por línea.
    Lines,
    /// Un mensaje por cada trozo de bytes.
    Stream,
}

struct FileIn {
    filename: TypedValue,
    format: Format,
    encoding: Encoding,
    /// Además del error al `catch`, envía el mensaje con `msg.error`.
    send_error: bool,
    /// Los mensajes de líneas o trozos llevan todas las propiedades del de entrada.
    all_props: bool,
}

/// Construye un nodo `file in`.
pub fn build_in(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: FileInConfig = cfg.parse()?;
    let format = match c.format.as_str() {
        "utf8" => Format::Text,
        "" => Format::Buffer,
        "lines" => Format::Lines,
        "stream" => Format::Stream,
        other => bail!("formato de salida desconocido «{other}»"),
    };
    let encoding = Encoding::parse(&c.encoding)?;
    if format == Format::Lines && !encoding.ascii_compatible() {
        bail!(
            "la codificación «{}» no está soportada todavía con la salida por líneas",
            c.encoding
        );
    }
    Ok(Box::new(FileIn {
        filename: filename_value(&c.filename, &c.filename_type)?,
        format,
        encoding,
        // Node-RED lo activa si la configuración no dice nada.
        send_error: c.send_error.unwrap_or(true),
        all_props: c.all_props,
    }))
}

impl FileIn {
    /// Mensaje para una línea o un trozo: copia del de entrada o solo con
    /// `topic` y `filename`.
    fn part_msg(&self, msg: &Msg) -> Result<Msg> {
        if self.all_props {
            return Ok(msg.clone());
        }
        let mut part = Msg::new();
        for key in ["topic", "filename"] {
            if let Some(value) = msg.get(key) {
                part.set(key, value.clone())?;
            }
        }
        Ok(part)
    }

    async fn read(&self, file: File, msg: &Msg, ctx: &NodeContext) -> Result<std::io::Result<()>> {
        let id = msg.get("_msgid").cloned().unwrap_or(Variant::Null);
        match self.format {
            Format::Text | Format::Buffer => {
                let mut data = Vec::new();
                let mut file = file;
                if let Err(e) = file.read_to_end(&mut data).await {
                    return Ok(Err(e));
                }
                let mut out = msg.clone();
                if self.format == Format::Text {
                    out.set("payload", self.encoding.decode(&data))?;
                } else {
                    out.set("payload", Variant::bytes(data))?;
                }
                ctx.send(out).await;
            }
            Format::Lines => {
                let mut file = file;
                let mut pending: Vec<u8> = Vec::new();
                let mut buf = vec![0; CHUNK];
                let mut index = 0u64;
                loop {
                    let n = match file.read(&mut buf).await {
                        Ok(0) => break,
                        Ok(n) => n,
                        Err(e) => return Ok(Err(e)),
                    };
                    pending.extend_from_slice(&buf[..n]);
                    let mut start = 0;
                    while let Some(pos) = pending[start..].iter().position(|&b| b == b'\n') {
                        let line = self.encoding.decode(&pending[start..start + pos]);
                        let mut out = self.part_msg(msg)?;
                        out.set("payload", line)?;
                        out.set(
                            "parts",
                            variant!({"index": index, "ch": "\n", "type": "string"}),
                        )?;
                        out.set("parts.id", id.clone())?;
                        ctx.send(out).await;
                        index += 1;
                        start += pos + 1;
                    }
                    pending.drain(..start);
                }
                // Lo que queda tras el último salto (quizá nada) cierra la secuencia.
                let mut out = self.part_msg(msg)?;
                out.set("payload", self.encoding.decode(&pending))?;
                out.set(
                    "parts",
                    variant!({"index": index, "count": index + 1, "ch": "\n", "type": "string"}),
                )?;
                out.set("parts.id", id)?;
                ctx.send(out).await;
            }
            Format::Stream => {
                let mut file = file;
                let mut index = 0u64;
                // El último trozo leído estaba lleno: falta cerrar la secuencia.
                let mut open = false;
                loop {
                    let chunk = match read_chunk(&mut file).await {
                        Ok(chunk) => chunk,
                        Err(e) => return Ok(Err(e)),
                    };
                    if chunk.is_empty() {
                        break;
                    }
                    let full = chunk.len() == CHUNK;
                    let mut out = self.part_msg(msg)?;
                    out.set("payload", Variant::bytes(chunk))?;
                    out.set(
                        "parts",
                        variant!({"index": index, "ch": "", "type": "buffer"}),
                    )?;
                    out.set("parts.id", id.clone())?;
                    index += 1;
                    if !full {
                        out.set("parts.count", index)?;
                    }
                    ctx.send(out).await;
                    open = full;
                    if !full {
                        break;
                    }
                }
                // Como Node-RED, si el fichero acaba justo en un trozo lleno se
                // envía un mensaje más, sin payload, con el total de partes.
                if open {
                    let mut out = Msg::new();
                    out.set(
                        "parts",
                        variant!({"index": index, "count": index, "ch": "", "type": "buffer"}),
                    )?;
                    out.set("parts.id", id)?;
                    ctx.send(out).await;
                }
            }
        }
        Ok(Ok(()))
    }

    /// Informa de un error de lectura al `catch` y, si se pidió, lo envía
    /// también por la salida en `msg.error`, sin `payload`.
    async fn fail(
        &self,
        mut msg: Msg,
        filename: &str,
        e: std::io::Error,
        ctx: &NodeContext,
    ) -> Result<()> {
        let text = format!("no se pudo leer el fichero «{filename}»: {e}");
        ctx.error(&text, Some(msg.clone())).await;
        if self.send_error {
            msg.remove("payload");
            let mut error = variant!({"message": text});
            if let (Some(code), Some(obj)) = (error_code(&e), error.as_object_mut()) {
                obj.insert("code".into(), Variant::from(code));
            }
            msg.set("error", error)?;
            ctx.send(msg).await;
        }
        Ok(())
    }
}

/// Lee hasta llenar un trozo de [`CHUNK`] bytes o hasta el final del fichero.
async fn read_chunk(reader: &mut (impl AsyncRead + Unpin)) -> std::io::Result<Vec<u8>> {
    let mut chunk = vec![0; CHUNK];
    let mut filled = 0;
    while filled < CHUNK {
        let n = reader.read(&mut chunk[filled..]).await?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    chunk.truncate(filled);
    Ok(chunk)
}

#[async_trait]
impl Node for FileIn {
    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let filename = match eval_filename(&self.filename, &msg, ctx) {
            Ok(name) => name.replace(['\t', '\r', '\n'], ""),
            Err(e) => {
                ctx.error(&format!("{e:#}"), Some(msg)).await;
                return Ok(());
            }
        };
        if filename.is_empty() {
            warn!("[{}] no se ha indicado el nombre del fichero", ctx.label());
            return Ok(());
        }
        msg.set("filename", filename.clone())?;

        let file = match File::open(&filename).await {
            Ok(file) => file,
            Err(e) => return self.fail(msg, &filename, e, ctx).await,
        };
        match self.read(file, &msg, ctx).await? {
            Ok(()) => Ok(()),
            Err(e) => self.fail(msg, &filename, e, ctx).await,
        }
    }
}
