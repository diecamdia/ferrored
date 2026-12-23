//! `csv`: convierte texto CSV en objetos y al revés, como el nodo del núcleo
//! de Node-RED. Tiene dos intérpretes, que se eligen con `spec`: el de los
//! nodos nuevos, que sigue la RFC 4180 ([`rfc`]), y el de siempre
//! ([`legacy`]), con las mismas manías que en Node-RED.

mod legacy;
mod rfc;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use tracing::warn;

use super::json::stringify;
use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::to_js_string;
use crate::variant;
use crate::variant::{Object, Variant};

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    spec: Option<String>,
    #[serde(default)]
    sep: String,
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    hdrin: Option<bool>,
    /// «none», «all» u «once»; en los flujos antiguos, un booleano.
    #[serde(default)]
    hdrout: Value,
    #[serde(default)]
    multi: String,
    #[serde(default)]
    ret: String,
    #[serde(default)]
    temp: String,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    skip: Option<f64>,
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    strings: Option<bool>,
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    include_empty_strings: Option<bool>,
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    include_null_values: Option<bool>,
}

/// Cuándo se escribe la línea de cabeceras.
#[derive(Clone, Copy, PartialEq)]
enum HeaderOut {
    Never,
    /// Con cada mensaje.
    Always,
    /// Solo con el primero, hasta un `msg.reset`.
    Once,
}

/// La configuración, igual para los dos intérpretes.
struct Options {
    separator: String,
    line_end: String,
    /// Un mensaje con todas las filas en vez de uno por fila.
    single_message: bool,
    header_in: bool,
    header_out: HeaderOut,
    skip: f64,
    parse_numbers: bool,
    empty_strings: bool,
    null_values: bool,
}

enum Parser {
    Rfc(rfc::Rfc),
    Legacy(legacy::Legacy),
}

struct Csv {
    options: Options,
    parser: Parser,
    header_sent: bool,
    /// Ya se ha avisado de que faltan las columnas.
    warned: bool,
    /// Las filas de las líneas que ya han llegado de una secuencia.
    store: Vec<Variant>,
}

/// Un texto CSV y dónde está dentro de su secuencia.
struct Input<'a> {
    text: &'a str,
    /// El número de línea en el que empieza (`msg.parts.index`), si se sabe.
    line: Option<f64>,
    /// Puede tener la línea de cabeceras.
    first: bool,
    /// Una secuencia con textos de varias líneas: cada uno trae su cabecera.
    each_with_header: bool,
}

/// Un texto CSV convertido en objetos.
struct Table {
    rows: Vec<Variant>,
    /// Los nombres de las columnas, para `msg.columns`.
    columns: String,
    /// Cuántos finales de línea había en el texto.
    breaks: usize,
}

/// Lo que se convierte en CSV.
struct Output<'a> {
    payload: &'a Variant,
    /// `msg.columns`, si llega.
    columns: Option<&'a Variant>,
    /// Seguir con las columnas del mensaje anterior, de la misma secuencia.
    continues: bool,
    /// Hay que escribir la línea de cabeceras.
    header: bool,
}

/// Unos datos convertidos en texto CSV.
struct Written {
    text: String,
    columns: String,
    /// No se sabían las columnas.
    without_columns: bool,
}

/// Construye el nodo `csv` a partir de su configuración de flows.json.
pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let rfc = match c.spec.as_deref() {
        Some("rfc") => true,
        // Los flujos anteriores a Node-RED 4 no llevan `spec`.
        None | Some("" | "legacy") => false,
        Some(other) => bail!("especificación de CSV no soportada todavía: «{other}»"),
    };
    let header_out = match &c.hdrout {
        Value::Null | Value::Bool(false) => HeaderOut::Never,
        Value::Bool(true) => HeaderOut::Always,
        Value::String(s) => match s.as_str() {
            "" | "none" | "false" => HeaderOut::Never,
            "all" | "true" => HeaderOut::Always,
            "once" => HeaderOut::Once,
            other => bail!("salida de cabeceras no soportada todavía: «{other}»"),
        },
        other => bail!("salida de cabeceras no soportada todavía: {other}"),
    };
    let single_message = match c.multi.as_str() {
        "" | "one" => false,
        "mult" => true,
        other => bail!("salida de csv no soportada todavía: «{other}»"),
    };
    let skip = c.skip.unwrap_or(0.0).trunc();
    if !(skip >= 0.0 && skip.is_finite()) {
        bail!("número de líneas que se saltan no válido: {skip}");
    }
    let separator = match c.sep.as_str() {
        "" => ",".to_string(),
        sep => sep
            .replace("\\t", "\t")
            .replace("\\n", "\n")
            .replace("\\r", "\r"),
    };
    let line_end = match (c.ret.as_str(), rfc) {
        ("", true) => "\r\n".to_string(),
        ("", false) => "\n".to_string(),
        (ret, _) => ret.replace("\\n", "\n").replace("\\r", "\r"),
    };
    let parser = if rfc {
        Parser::Rfc(rfc::Rfc::new(&c.temp).context("plantilla de columnas no válida")?)
    } else {
        Parser::Legacy(legacy::Legacy::new(&c.temp))
    };
    Ok(Box::new(Csv {
        options: Options {
            separator,
            line_end,
            single_message,
            header_in: c.hdrin.unwrap_or(false),
            header_out,
            skip,
            parse_numbers: c.strings.unwrap_or(true),
            empty_strings: c.include_empty_strings.unwrap_or(false),
            null_values: c.include_null_values.unwrap_or(false),
        },
        parser,
        header_sent: false,
        warned: false,
        store: Vec::new(),
    }))
}

/// El texto de una celda: los objetos y los nulos, en JSON y los bytes, como
/// texto UTF-8 (`RED.util.ensureString`).
fn cell_text(value: &Variant) -> Result<String> {
    match value {
        Variant::Null | Variant::Array(_) | Variant::Object(_) => stringify(value, false),
        other => Ok(to_js_string(other)),
    }
}

/// Pone comillas a una celda si contiene alguno de los textos de `special`.
fn quoted(cell: String, special: &[&str]) -> String {
    if special.iter().any(|s| cell.contains(s)) {
        format!("\"{}\"", cell.replace('"', "\"\""))
    } else {
        cell
    }
}

/// `msg.columns` como texto; vacío si no trae nada.
fn columns_text(columns: &Variant) -> Result<&str> {
    match columns {
        Variant::String(text) => Ok(text),
        Variant::Null | Variant::Bool(false) => Ok(""),
        _ => bail!("msg.columns tiene que ser un texto con los nombres separados por comas"),
    }
}

/// Los nombres de las columnas de una fila (`Object.keys`).
fn keys(row: Option<&Variant>) -> Result<Vec<String>> {
    match row {
        Some(Variant::Object(map)) => Ok(map.keys().cloned().collect()),
        Some(Variant::Array(items)) => Ok((0..items.len()).map(|i| i.to_string()).collect()),
        Some(Variant::String(text)) => Ok((0..text.encode_utf16().count())
            .map(|i| i.to_string())
            .collect()),
        Some(Variant::Bool(_) | Variant::Number(_)) => Ok(Vec::new()),
        Some(Variant::Null | Variant::Bytes(_)) | None => {
            bail!("no hay ninguna fila de la que sacar las cabeceras")
        }
    }
}

/// Un número de JavaScript como valor; `None` si no cabe en JSON.
fn number(n: f64) -> Option<Variant> {
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        Some(Variant::from(n as i64))
    } else {
        n.is_finite().then(|| Variant::from(n))
    }
}

/// Un campo numérico de `msg.parts`.
fn part(parts: Option<&Object>, name: &str) -> Option<f64> {
    parts?.get(name)?.as_f64()
}

impl Csv {
    /// De objetos a texto CSV.
    fn write(&mut self, msg: &mut Msg, ctx: &NodeContext) -> Result<()> {
        let output = Output {
            payload: msg.get("payload").unwrap_or(&Variant::Null),
            columns: msg.get("columns"),
            continues: msg
                .get("parts.index")
                .and_then(Variant::as_f64)
                .is_some_and(|i| i > 0.0),
            header: self.options.header_out != HeaderOut::Never && !self.header_sent,
        };
        let header = output.header;
        let written = match &mut self.parser {
            Parser::Rfc(rfc) => rfc.write(&output, &self.options)?,
            Parser::Legacy(legacy) => legacy.write(&output, &self.options)?,
        };
        if header && self.options.header_out == HeaderOut::Once {
            self.header_sent = true;
        }
        if written.without_columns && !self.warned {
            self.warned = true;
            warn!(
                "[{}] no se han indicado las columnas para pasar de objeto a CSV",
                ctx.label()
            );
        }
        msg.set("payload", written.text)?;
        msg.set("columns", written.columns)
    }

    /// De texto CSV a objetos. Devuelve los mensajes que hay que enviar.
    fn read(&mut self, mut msg: Msg, text: &str, ctx: &NodeContext) -> Result<Vec<Msg>> {
        let parts = match msg.get("parts") {
            None => None,
            Some(Variant::Object(parts)) => Some(parts.clone()),
            Some(_) => bail!("msg.parts no es un objeto"),
        };
        let parts = parts.as_ref();
        // Las partes de un array o de un objeto son textos CSV independientes,
        // no las líneas de uno solo.
        let kind = parts.and_then(|p| p.get("type")).and_then(Variant::as_str);
        let lines = parts.is_some() && !matches!(kind, Some("array" | "object"));
        let single = self.options.single_message;
        let (index, count) = (part(parts, "index"), part(parts, "count"));
        let mut input = Input {
            text,
            line: Some(0.0),
            first: true,
            each_with_header: parts.is_some() && single,
        };
        let mut last = false;
        if parts.is_some() && (!single || lines) {
            input.line = index;
            input.first = !index.is_some_and(|i| i > self.options.skip);
            last = index.zip(count).is_some_and(|(i, n)| i + 1.0 >= n);
        }
        let table = match &mut self.parser {
            // Una línea de las que se saltan.
            Parser::Rfc(rfc) => match rfc.read(&input, &self.options)? {
                Some(table) => table,
                None => return Ok(Vec::new()),
            },
            Parser::Legacy(legacy) => {
                let (table, closed) = legacy.read(&input, &self.options);
                if !closed {
                    warn!(
                        "[{}] CSV mal formado, con unas comillas sin cerrar",
                        ctx.label()
                    );
                }
                table
            }
        };
        if single {
            if lines && table.breaks <= 1 {
                self.store.extend(table.rows);
                if index.is_none() || index.map(|i| i + 1.0) != count {
                    return Ok(Vec::new());
                }
                msg.remove("parts");
                msg.set("payload", std::mem::take(&mut self.store))?;
            } else {
                msg.set("payload", table.rows)?;
            }
            msg.set("columns", table.columns)?;
            return Ok(vec![msg]);
        }
        let len = table.rows.len();
        if parts.is_some() && last && len == 0 {
            let done = Object::from_iter([("complete".to_string(), Variant::Bool(true))]);
            return Ok(vec![Msg::from_object(done)]);
        }
        // Lo que ya no se envía: las líneas saltadas y la de cabeceras.
        let removed = self.options.skip + f64::from(u8::from(self.options.header_in));
        msg.set("columns", table.columns)?;
        if last {
            msg.set("complete", true)?;
        }
        let id = msg.get("_msgid").cloned().unwrap_or_default();
        let mut out = Vec::with_capacity(len);
        for (i, row) in table.rows.into_iter().enumerate() {
            let mut piece = msg.clone();
            piece.set("payload", row)?;
            if parts.is_some() {
                for (name, value) in [("parts.index", index), ("parts.count", count)] {
                    if let Some(value) = value.and_then(|v| number(v - removed)) {
                        piece.set(name, value)?;
                    }
                }
            } else {
                piece.set("parts", variant!({"index": i, "count": len}))?;
                piece.set("parts.id", id.clone())?;
            }
            out.push(piece);
        }
        Ok(out)
    }
}

#[async_trait]
impl Node for Csv {
    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let rfc = matches!(self.parser, Parser::Rfc(_));
        if rfc {
            ctx.status(Variant::Null).await;
        }
        let reset = msg.get("reset").is_some();
        if reset {
            self.header_sent = false;
        }
        let out = match msg.get("payload") {
            // Sin payload el mensaje sigue tal cual, salvo que sea un `reset`.
            None if reset => Vec::new(),
            None => vec![msg],
            Some(Variant::Object(_) | Variant::Array(_)) => {
                self.write(&mut msg, ctx)?;
                vec![msg]
            }
            Some(Variant::String(_)) => {
                let text = msg.remove("payload");
                let text = text.as_ref().and_then(Variant::as_str).unwrap_or_default();
                match self.read(msg, text, ctx) {
                    Ok(out) => out,
                    Err(e) => {
                        if rfc {
                            let text = format!("{e:#}");
                            ctx.status(variant!({"fill": "red", "shape": "dot", "text": text}))
                                .await;
                        }
                        return Err(e);
                    }
                }
            }
            Some(Variant::Null | Variant::Bytes(_)) => {
                bail!("csv solo convierte textos CSV, objetos y arrays")
            }
            Some(Variant::Bool(_) | Variant::Number(_)) => {
                let text = "csv solo convierte textos CSV, objetos y arrays";
                if !rfc {
                    warn!("[{}] {text}", ctx.label());
                    return Ok(());
                }
                ctx.status(variant!({"fill": "red", "shape": "dot", "text": text}))
                    .await;
                bail!(text);
            }
        };
        for msg in out {
            ctx.send(msg).await;
        }
        Ok(())
    }
}
