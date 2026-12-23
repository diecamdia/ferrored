//! El intérprete de los nodos `csv` nuevos (`spec: "rfc"`): RFC 4180, con
//! cualquier separador y cualquier final de línea. La plantilla de columnas y
//! la cabecera tienen que estar bien formadas; en los datos se admite casi todo.

use anyhow::{Context, Result, bail};

use super::{
    Input, Options, Output, Table, Written, cell_text, columns_text, keys, number, quoted,
};
use crate::variant::{Object, Variant};

/// Una celda; `None` si no había nada entre los separadores (`a,,b`), que no
/// es lo mismo que un texto vacío (`a,"",b`).
type Cell = Option<String>;

/// Los textos que obligan a poner comillas en `msg.columns`.
const COLUMN_SPECIAL: [&str; 4] = [",", "\"", "\n", "\r"];

/// El estado del intérprete.
pub(super) struct Rfc {
    /// Las columnas de la configuración.
    configured: Vec<Cell>,
    /// Las que valen ahora: también pueden salir de la cabecera, de
    /// `msg.columns` o de las claves de un objeto, y duran hasta que cambian.
    columns: Vec<Cell>,
}

fn has_columns(columns: &[Cell]) -> bool {
    !(columns.is_empty() || (columns.len() == 1 && columns[0].as_deref() == Some("")))
}

/// Los nombres con valor, separados por comas, para `msg.columns`.
fn column_names(columns: &[Cell]) -> String {
    columns
        .iter()
        .flatten()
        .filter(|name| !name.is_empty())
        .map(|name| quoted(name.clone(), &COLUMN_SPECIAL))
        .collect::<Vec<_>>()
        .join(",")
}

/// Una lista de columnas separadas por comas; ninguna si tiene varias líneas.
fn parse_columns(text: &str) -> Result<Vec<Cell>> {
    let mut rows = parse(text, 0, ",", true, false)?.0;
    Ok(if rows.len() == 1 {
        rows.remove(0)
    } else {
        Vec::new()
    })
}

/// Divide un texto CSV en filas desde la posición `start`; con `only_first`,
/// solo la primera línea. Devuelve también dónde se ha quedado. Con
/// `strict`, unas comillas fuera de sitio son un error.
fn parse(
    text: &str,
    start: usize,
    separator: &str,
    strict: bool,
    only_first: bool,
) -> Result<(Vec<Vec<Cell>>, usize)> {
    // Como en Node-RED, un separador de varios caracteres nunca aparece.
    let mut chars = separator.chars();
    let separator = chars.next().filter(|_| chars.next().is_none());
    let mut rows = Vec::new();
    let mut row: Vec<Cell> = Vec::new();
    let mut cell = String::new();
    // Todavía no ha aparecido nada de esta celda.
    let mut fresh = true;
    let mut in_quotes = false;
    // Se acaban de cerrar las comillas de la celda.
    let mut closed = false;
    let mut pos = start;

    let end_cell = |row: &mut Vec<Cell>, cell: &mut String, fresh: bool| {
        let text = std::mem::take(cell);
        row.push((!(text.is_empty() && fresh)).then_some(text));
    };
    let end_row = |rows: &mut Vec<Vec<Cell>>, row: &mut Vec<Cell>, cell: &mut String| {
        // Una última celda vacía no cuenta, ni siquiera entre comillas.
        if !cell.is_empty() {
            row.push(Some(std::mem::take(cell)));
        }
        if !row.is_empty() {
            rows.push(std::mem::take(row));
        }
    };

    while let Some(c) = text[pos..].chars().next() {
        let after = pos + c.len_utf8();
        let next = text[after..].chars().next();
        if in_quotes {
            if c == '"' && next == Some('"') {
                cell.push('"');
                pos = after + 1;
            } else {
                if c == '"' {
                    in_quotes = false;
                    closed = true;
                } else {
                    cell.push(c);
                }
                pos = after;
            }
        } else if Some(c) == separator {
            end_cell(&mut row, &mut cell, fresh);
            (fresh, closed) = (true, false);
            pos = after;
        } else if c == '"' && fresh {
            (fresh, in_quotes) = (false, true);
            pos = after;
        } else if c == '"' {
            if strict {
                bail!("hay unas comillas en medio de un campo sin comillas (posición {pos})");
            }
            // Se conservan, salvo al final de la celda; si van dobles, unas.
            pos = after;
            if next.is_some_and(|n| n != '\n' && n != '\r' && Some(n) != separator) {
                cell.push('"');
                if next == Some('"') {
                    pos += 1;
                }
            }
        } else if c == '\n' || c == '\r' {
            end_row(&mut rows, &mut row, &mut cell);
            pos = if next == Some('\n') { after + 1 } else { after };
            (fresh, closed) = (true, false);
            if only_first {
                break;
            }
        } else {
            if closed {
                if strict {
                    bail!("hay datos después de cerrar las comillas (posición {pos})");
                }
                // Las comillas no cerraban la celda: eran parte de ella.
                cell.push('"');
                closed = false;
            }
            cell.push(c);
            fresh = false;
            pos = after;
        }
    }
    if strict && in_quotes {
        bail!("faltan las comillas de cierre");
    }
    end_row(&mut rows, &mut row, &mut cell);
    Ok((rows, pos))
}

/// El número que hay en una celda, como `+texto` en JavaScript. Los que
/// llevan un `+` o ceros delante (`+34…`, `007`) se quedan en texto.
fn parse_number(text: &str) -> Option<Variant> {
    let start = text.trim_start_matches(' ');
    let digits = start.strip_prefix('-').unwrap_or(start);
    let zero_first =
        digits.starts_with('0') && digits[1..].starts_with(|c: char| c.is_ascii_digit());
    if text.is_empty() || start.starts_with('+') || zero_first {
        return None;
    }
    let text = text.trim();
    let radix = |prefix: [&str; 2], radix: u32| {
        let digits = prefix.iter().find_map(|p| text.strip_prefix(p))?;
        let valid = !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix));
        valid.then(|| {
            digits.chars().fold(0.0, |n, c| {
                n * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0))
            })
        })
    };
    let n = if text.is_empty() {
        0.0
    } else if let Some(n) = radix(["0x", "0X"], 16)
        .or_else(|| radix(["0o", "0O"], 8))
        .or_else(|| radix(["0b", "0B"], 2))
    {
        n
    } else if text.contains(|c: char| c.is_alphabetic() && !matches!(c, 'e' | 'E')) {
        // `parse` admite «inf» y «nan», que en JavaScript no son números.
        return None;
    } else {
        text.parse().ok()?
    };
    number(n)
}

/// Qué clase de filas hay.
enum Rows<'a> {
    Arrays(Vec<&'a Vec<Variant>>),
    Objects(Vec<&'a Object>),
}

impl<'a> Rows<'a> {
    /// Las filas de un payload: un objeto o un array de valores sueltos son
    /// una sola. Todas tienen que ser de la misma clase que la primera.
    fn new(payload: &'a Variant) -> Result<Self> {
        let items = match payload {
            Variant::Array(items) => items,
            Variant::Object(map) => return Ok(Rows::Objects(vec![map])),
            _ => bail!("no hay ningún objeto que convertir en CSV"),
        };
        Ok(match items.first() {
            Some(Variant::Object(_) | Variant::Null | Variant::Bytes(_)) => Rows::Objects(
                items
                    .iter()
                    .map(|row| row.as_object().context("hay una fila que no es un objeto"))
                    .collect::<Result<_>>()?,
            ),
            Some(Variant::Array(_)) => Rows::Arrays(
                items
                    .iter()
                    .map(|row| row.as_array().context("hay una fila que no es un array"))
                    .collect::<Result<_>>()?,
            ),
            Some(_) => Rows::Arrays(vec![items]),
            None => Rows::Arrays(Vec::new()),
        })
    }
}

impl Rfc {
    pub(super) fn new(template: &str) -> Result<Self> {
        let configured = parse_columns(template)?;
        Ok(Rfc {
            columns: configured.clone(),
            configured,
        })
    }

    pub(super) fn write(&mut self, output: &Output, options: &Options) -> Result<Written> {
        let rows = Rows::new(output.payload)?;
        let special = [options.separator.as_str(), "\"", "\n", "\r"];
        let mut lines = Vec::new();
        let mut without_columns = false;
        if has_columns(&self.configured) || !output.continues {
            self.columns = self.configured.clone();
        }
        if output.header {
            if !has_columns(&self.columns) {
                self.columns = match output.columns {
                    Some(columns) => parse_columns(columns_text(columns)?)?,
                    None => match &rows {
                        Rows::Objects(rows) => rows[0].keys().cloned().map(Some).collect(),
                        Rows::Arrays(_) => {
                            let first = match output.payload.as_array().and_then(|a| a.first()) {
                                Some(Variant::Array(_)) | None => {
                                    output.payload.as_array().and_then(|a| a.first())
                                }
                                Some(_) => Some(output.payload),
                            };
                            keys(first)?.into_iter().map(Some).collect()
                        }
                    },
                };
            }
            lines.push(
                self.columns
                    .iter()
                    .map(|name| quoted(name.clone().unwrap_or_default(), &special))
                    .collect::<Vec<_>>()
                    .join(&options.separator),
            );
        }
        let cell = |value: Option<&Variant>| -> Result<String> {
            Ok(match value {
                Some(value) => quoted(cell_text(value)?, &special),
                None => String::new(),
            })
        };
        let named = |name: &Cell| name.as_deref().is_some_and(|n| !n.is_empty());
        match rows {
            Rows::Arrays(rows) => {
                // Como en Node-RED, las columnas sin nombre del final no salen.
                let width = self.columns.iter().rposition(named).map_or(0, |i| i + 1);
                for row in rows {
                    let cells: Vec<String> = if has_columns(&self.columns) {
                        self.columns[..width]
                            .iter()
                            .enumerate()
                            .map(|(i, name)| cell(row.get(i).filter(|_| named(name))))
                            .collect::<Result<_>>()?
                    } else {
                        row.iter()
                            .map(|value| cell(Some(value)))
                            .collect::<Result<_>>()?
                    };
                    lines.push(cells.join(&options.separator));
                }
            }
            Rows::Objects(rows) => {
                let first = rows[0];
                for row in rows {
                    if !has_columns(&self.columns)
                        && let Some(columns) = output.columns
                    {
                        self.columns = parse_columns(columns_text(columns)?)?;
                    }
                    let cells: Vec<String> = if has_columns(&self.columns) {
                        self.columns
                            .iter()
                            .map(|name| {
                                cell(
                                    name.as_deref()
                                        .filter(|n| !n.is_empty())
                                        .and_then(|n| row.get(n)),
                                )
                            })
                            .collect::<Result<_>>()?
                    } else {
                        // Las demás filas siguen las columnas de esta. Como en
                        // Node-RED, en ella se omiten los objetos y los nulos.
                        without_columns = true;
                        self.columns = row.keys().cloned().map(Some).collect();
                        first
                            .keys()
                            .filter_map(|name| row.get(name))
                            .filter(|value| {
                                matches!(
                                    value,
                                    Variant::Bool(_) | Variant::Number(_) | Variant::String(_)
                                )
                            })
                            .map(|value| cell(Some(value)))
                            .collect::<Result<_>>()?
                    };
                    lines.push(cells.join(&options.separator));
                }
            }
        }
        Ok(Written {
            text: lines.join(&options.line_end) + options.line_end.as_str(),
            columns: column_names(&self.columns),
            without_columns,
        })
    }

    /// `None` si el texto entero está entre las líneas que se saltan.
    pub(super) fn read(&mut self, input: &Input, options: &Options) -> Result<Option<Table>> {
        let text = input.text.strip_prefix('\u{feff}').unwrap_or(input.text);
        let mut pos = 0;
        let mut line = input.line.unwrap_or(f64::NAN);
        // Como en Node-RED, un `\r\n` cuenta aquí como dos finales de línea.
        if options.skip > 0.0 && line < options.skip {
            pos = text.len();
            for (i, c) in text.char_indices() {
                if !(input.first && line < options.skip) {
                    pos = i;
                    break;
                }
                if c == '\r' || c == '\n' {
                    line += 1.0;
                }
            }
            if pos == text.len() {
                return Ok(None);
            }
        }
        let breaks = text[pos..].matches(['\r', '\n']).count();
        let first = input.first || (input.each_with_header && breaks > 1);
        if first && options.header_in {
            let (rows, end) = parse(text, pos, &options.separator, true, true)
                .context("cabecera de CSV no válida")?;
            self.columns = rows.into_iter().next().unwrap_or_default();
            pos = end;
        }
        let (rows, _) = parse(text, pos, &options.separator, false, false)?;
        let generated: Vec<Cell>;
        let columns = if has_columns(&self.columns) {
            &self.columns
        } else {
            let len = rows.first().map_or(0, Vec::len);
            generated = (1..=len).map(|i| Some(format!("col{i}"))).collect();
            &generated
        };
        let rows = rows
            .into_iter()
            .filter_map(|row| to_object(row, columns, options))
            .collect();
        Ok(Some(Table {
            rows,
            columns: column_names(columns),
            breaks,
        }))
    }
}

/// Una fila como objeto; `None` si no le queda ninguna columna.
fn to_object(row: Vec<Cell>, columns: &[Cell], options: &Options) -> Option<Variant> {
    let mut object = Object::new();
    let mut cells = row.into_iter();
    for name in columns {
        let cell = cells.next().flatten();
        let Some(name) = name.as_ref().filter(|n| !n.is_empty()) else {
            continue;
        };
        let value = match cell {
            None if options.null_values => Variant::Null,
            None => continue,
            Some(text) if text.is_empty() && !options.empty_strings => continue,
            Some(text) => match parse_number(&text).filter(|_| options.parse_numbers) {
                Some(number) => number,
                None => Variant::String(text),
            },
        };
        object.insert(name.clone(), value);
    }
    (!object.is_empty()).then_some(Variant::Object(object))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant;

    #[test]
    fn numbers_like_javascript() {
        for (text, expected) in [
            ("12", variant!(12)),
            (" -1.50 ", variant!(-1.5)),
            ("1e3", variant!(1000)),
            (".5", variant!(0.5)),
            ("5.", variant!(5)),
            ("0x1F", variant!(31)),
            ("0b101", variant!(5)),
            ("  ", variant!(0)),
        ] {
            assert_eq!(parse_number(text), Some(expected), "{text:?}");
        }
        for text in [
            "", "+34", "007", "-01", "1,5", "inf", "NaN", "Infinity", "1e999", "0x", "-0x1", "1 2",
            "e5", "-", ".",
        ] {
            assert_eq!(parse_number(text), None, "{text:?}");
        }
    }

    #[test]
    fn strict_parsing_rejects_misplaced_quotes() {
        for bad in ["a,b\"c", "\"a\"b", "\"a"] {
            assert!(parse(bad, 0, ",", true, false).is_err(), "{bad}");
            assert!(parse(bad, 0, ",", false, false).is_ok(), "{bad}");
        }
    }
}
