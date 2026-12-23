//! El intérprete de siempre del nodo `csv` (sin `spec`), el de los flujos
//! anteriores a Node-RED 4. Se conservan sus manías, porque hay flujos que
//! cuentan con ellas: por ejemplo, cada `\n` después de un `\r` es otra línea.

use std::sync::OnceLock;

use anyhow::{Result, bail};
use regex::Regex;

use super::{
    Input, Options, Output, Table, Written, cell_text, columns_text, keys, number, quoted,
};
use crate::value::to_js_string;
use crate::variant::{Object, Variant};

/// El estado del intérprete.
pub(super) struct Legacy {
    configured: Vec<String>,
    /// Las columnas que valen ahora, como en `rfc::Rfc`.
    columns: Vec<String>,
    /// Las columnas tienen nombre; si no, se llaman `col1`, `col2`…
    named: bool,
}

fn unnamed(columns: &[String]) -> bool {
    columns.len() == 1 && columns[0].is_empty()
}

/// Los nombres de las columnas de una línea: se divide por los separadores
/// que no están entre comillas y las comillas se quitan.
fn parse_columns(text: &str, separator: &str) -> Vec<String> {
    let text = text.trim();
    let clean = |name: &str| name.replace('"', "").trim().to_string();
    // Un separador está fuera de comillas si detrás hay un número par de ellas.
    let mut quotes = text.matches('"').count();
    let mut names = Vec::new();
    let (mut start, mut pos) = (0, 0);
    while let Some(c) = text[pos..].chars().next() {
        if quotes.is_multiple_of(2) && text[pos..].starts_with(separator) {
            names.push(clean(&text[start..pos]));
            pos += separator.len();
            start = pos;
            continue;
        }
        if c == '"' {
            quotes -= 1;
        }
        pos += c.len_utf8();
    }
    names.push(clean(&text[start..]));
    names
}

fn column_names<'a>(columns: impl Iterator<Item = &'a String>) -> String {
    columns
        .map(|name| {
            if name.contains(',') {
                format!("\"{name}\"")
            } else {
                name.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// El número que hay en una celda: se reconoce con la misma expresión que
/// Node-RED y se lee como `parseFloat`.
fn parse_number(text: &str) -> Option<Variant> {
    static SHAPE: OnceLock<Option<Regex>> = OnceLock::new();
    static PREFIX: OnceLock<Option<Regex>> = OnceLock::new();
    let text = text.trim();
    let digits = text.strip_prefix('-').unwrap_or(text).as_bytes();
    let excluded = matches!(digits.first(), Some(b'e' | b'E'))
        || matches!(digits, [b'0', d, ..] if d.is_ascii_digit());
    let shape = SHAPE.get_or_init(|| Regex::new(r"(?i)^-?[0-9]*\.?[0-9]*(e-?\+?)?[0-9]+$").ok());
    if excluded || !shape.as_ref()?.is_match(text) {
        return None;
    }
    let prefix =
        PREFIX.get_or_init(|| Regex::new(r"(?i)^-?([0-9]+\.?[0-9]*|\.[0-9]+)(e[+-]?[0-9]+)?").ok());
    let found = prefix.as_ref()?.find(text)?;
    number(found.as_str().parse().ok()?)
}

/// La fila que se está leyendo.
#[derive(Default)]
struct Row {
    /// La celda en curso; `None` si no hay nada entre los separadores.
    cell: Option<String>,
    column: usize,
    object: Object,
}

impl Row {
    fn new() -> Self {
        Row {
            cell: Some(String::new()),
            ..Row::default()
        }
    }
}

impl Legacy {
    pub(super) fn new(template: &str) -> Self {
        let configured = parse_columns(template, ",");
        Legacy {
            named: !unnamed(&configured),
            columns: configured.clone(),
            configured,
        }
    }

    fn set_columns(&mut self, columns: Vec<String>) {
        self.named = !unnamed(&columns);
        self.columns = columns;
    }

    pub(super) fn write(&mut self, output: &Output, options: &Options) -> Result<Written> {
        let separator = options.separator.as_str();
        let single;
        let rows: &[Variant] = match output.payload {
            Variant::Array(rows) => rows,
            other => {
                single = [other.clone()];
                &single
            }
        };
        let mut lines = Vec::new();
        let mut without_columns = false;
        if !unnamed(&self.configured) || !output.continues {
            self.set_columns(self.configured.clone());
        }
        if output.header {
            if unnamed(&self.columns) {
                match output.columns {
                    Some(columns) => self.set_columns(parse_columns(columns_text(columns)?, ",")),
                    None => self.columns = keys(rows.first())?,
                }
            }
            let names = self.columns.iter().map(|name| {
                if name.contains(separator) {
                    format!("\"{name}\"")
                } else {
                    name.clone()
                }
            });
            lines.push(names.collect::<Vec<_>>().join(separator));
        }
        for (i, row) in rows.iter().enumerate() {
            let cells = match row {
                Variant::Array(cells) => array_row(cells, separator)?,
                Variant::Object(row) => {
                    if unnamed(&self.columns)
                        && let Some(columns) = output.columns
                    {
                        self.set_columns(parse_columns(columns_text(columns)?, ","));
                    }
                    if unnamed(&self.columns) {
                        without_columns = true;
                        object_row(row, rows.first(), separator)
                    } else {
                        self.columns
                            .iter()
                            .map(|name| match row.get(name).filter(|_| !name.is_empty()) {
                                Some(value) => {
                                    Ok(quoted(cell_text(value)?, &["\"", separator, "\n"]))
                                }
                                None => Ok(String::new()),
                            })
                            .collect::<Result<_>>()?
                    }
                }
                Variant::Null | Variant::Bytes(_) => {
                    bail!("hay una fila que no es un objeto ni un array")
                }
                // Un array de valores sueltos es una sola fila.
                _ if i == 0 => {
                    lines.push(array_row(rows, separator)?.join(separator));
                    break;
                }
                _ => bail!("hay una fila que no es un objeto ni un array"),
            };
            lines.push(cells.join(separator));
        }
        Ok(Written {
            text: lines.join(&options.line_end) + options.line_end.as_str(),
            columns: column_names(self.columns.iter()),
            without_columns,
        })
    }

    /// Devuelve también si las comillas estaban bien cerradas.
    pub(super) fn read(&mut self, input: &Input, options: &Options) -> (Table, bool) {
        let text: Vec<char> = input.text.chars().collect();
        let breaks = text.iter().filter(|c| matches!(c, '\r' | '\n')).count();
        let mut separator = options.separator.chars();
        let separator = separator.next().filter(|_| separator.next().is_none());
        let mut first = input.first || (input.each_with_header && breaks > 1);
        let mut line = input.line.unwrap_or(f64::NAN);
        let mut header = String::new();
        let mut outside = true;
        let mut row = Row::new();
        let mut rows = Vec::new();
        for (i, &c) in text.iter().enumerate() {
            let previous = i.checked_sub(1).map(|p| text[p]);
            let is_last = i + 1 == text.len();
            let line_break = c == '\n' || c == '\r';
            if first && line < options.skip {
                if c == '\n' {
                    line += 1.0;
                }
            } else if options.header_in && first {
                if !line_break || is_last {
                    header.push(c);
                }
                if line_break || is_last {
                    self.set_columns(parse_columns(&header, &options.separator));
                    first = false;
                }
            } else if c == '"' {
                outside = !outside;
                // Unas comillas dobles dentro de una celda son unas comillas.
                if previous == Some('"') && !outside {
                    row.cell.get_or_insert_default().push('"');
                }
            } else if Some(c) == separator && outside {
                let nothing =
                    previous.is_none_or(|p| Some(p) == separator || p == '\n' || p == '\r');
                self.end_cell(&mut row, nothing, options);
                row.column += 1;
                row.cell = (!is_last).then(String::new);
            } else if line_break && outside {
                self.end_cell(
                    &mut row,
                    previous.is_some() && previous == separator,
                    options,
                );
                let done = std::mem::replace(&mut row, Row::new());
                if !done.object.is_empty() {
                    rows.push(Variant::Object(done.object));
                }
            } else {
                row.cell.get_or_insert_default().push(c);
            }
        }
        self.end_cell(&mut row, false, options);
        if !row.object.is_empty() {
            rows.push(Variant::Object(row.object));
        }
        let table = Table {
            rows,
            columns: column_names(self.columns.iter().filter(|name| !name.is_empty())),
            breaks,
        };
        (table, outside)
    }

    /// Guarda la celda en curso en su columna; `nothing` si no había nada.
    fn end_cell(&mut self, row: &mut Row, nothing: bool, options: &Options) {
        if !self.named {
            let name = format!("col{}", row.column + 1);
            if row.column < self.columns.len() {
                self.columns[row.column] = name;
            } else {
                self.columns.push(name);
            }
        }
        let Some(name) = self.columns.get(row.column).filter(|n| !n.is_empty()) else {
            return;
        };
        let value = match row.cell.take().filter(|_| !nothing) {
            None if options.null_values => Variant::Null,
            None => return,
            Some(text) if text.is_empty() && !options.empty_strings => return,
            Some(text) => match parse_number(&text).filter(|_| options.parse_numbers) {
                Some(number) => number,
                None => Variant::String(text),
            },
        };
        row.object.insert(name.clone(), value);
    }
}

/// Las celdas de una fila que es un array.
fn array_row(cells: &[Variant], separator: &str) -> Result<Vec<String>> {
    cells
        .iter()
        .map(|cell| {
            let text = match cell {
                Variant::Null => bail!("hay una celda nula en una fila de CSV"),
                cell => js_string(cell),
            };
            Ok(quoted(text, &["\"", separator, "\n"]))
        })
        .collect()
}

/// Las celdas de un objeto cuando no se saben las columnas: las claves del
/// primero, sin los objetos ni los nulos.
fn object_row(row: &Object, first: Option<&Variant>, separator: &str) -> Vec<String> {
    let names = first.and_then(Variant::as_object).into_iter().flatten();
    names
        .filter_map(|(name, _)| Some((name, row.get(name)?)))
        .filter(|(_, value)| {
            matches!(
                value,
                Variant::Bool(_) | Variant::Number(_) | Variant::String(_)
            )
        })
        .map(|(name, value)| {
            let text = to_js_string(value);
            // Node-RED busca aquí el salto de línea en el nombre de la columna.
            if name.contains('\n') && !text.contains('"') {
                format!("\"{text}\"")
            } else {
                quoted(text, &["\"", separator])
            }
        })
        .collect()
}

/// `String(x)` de JavaScript.
fn js_string(value: &Variant) -> String {
    match value {
        Variant::Null => String::new(),
        Variant::Object(_) => "[object Object]".to_string(),
        Variant::Array(items) => items.iter().map(js_string).collect::<Vec<_>>().join(","),
        other => to_js_string(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant;

    #[test]
    fn splits_columns_outside_quotes() {
        assert_eq!(
            parse_columns(" a , \"b, c\" ,, d", ","),
            ["a", "b, c", "", "d"]
        );
        assert_eq!(parse_columns("", ","), [""]);
        assert_eq!(parse_columns("a||b", "||"), ["a", "b"]);
    }

    #[test]
    fn numbers_like_node_red() {
        for (text, expected) in [
            ("12", variant!(12)),
            (" -1.50 ", variant!(-1.5)),
            ("1E3", variant!(1000)),
            ("-.5", variant!(-0.5)),
            ("0", variant!(0)),
            ("0.5", variant!(0.5)),
        ] {
            assert_eq!(parse_number(text), Some(expected), "{text:?}");
        }
        for text in [
            "", " ", "007", "-01", "+1", "5.", "0x1F", "e5", "1,5", "1 2",
        ] {
            assert_eq!(parse_number(text), None, "{text:?}");
        }
    }
}
