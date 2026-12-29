//! `ui-table`: filas con columnas, que se pueden elegir y llevar botones.
//!
//! Las filas están en [`Rows`]; ordenar, buscar y pasar de página es cosa de
//! cada pantalla.

use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};
use tracing::warn;

use super::control::{Command, Control, serve};
use super::layout::{flag, number, text};
use super::live::{Live, Widget, tell};
use super::rows::{MAX_ROW, MAX_ROWS, Rows};
use super::store::Store;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::variant::Variant;

#[derive(Clone, Copy, PartialEq)]
enum Selection {
    None,
    Click,
    Checkbox,
}

struct Table {
    store: Arc<Store>,
    selection: Selection,
    /// Las columnas de botones, por su `key`.
    buttons: Vec<String>,
}

struct TableNode {
    table: Arc<Live<Table>>,
    append: bool,
    unique: String,
}

fn selection(cfg: &NodeConfig) -> Selection {
    match text(cfg, "selectionType") {
        "click" => Selection::Click,
        "checkbox" => Selection::Checkbox,
        _ => Selection::None,
    }
}

/// Si las columnas son las propiedades que traigan las filas.
fn automatic(cfg: &NodeConfig) -> bool {
    let chosen = cfg.props.get("columns").is_some_and(Value::is_array);
    flag(cfg, "autocols", !chosen)
}

/// Las columnas elegidas; ninguna si salen de los datos.
fn columns(cfg: &NodeConfig) -> &[Value] {
    let list = cfg.props.get("columns").and_then(Value::as_array);
    list.filter(|_| !automatic(cfg)).map_or(&[], Vec::as_slice)
}

fn field<'a>(column: &'a Value, name: &str) -> &'a str {
    column[name].as_str().unwrap_or_default()
}

/// Si alguna columna enseña imágenes, que pueden estar en otro sitio web.
pub fn has_images(cfg: &NodeConfig) -> bool {
    columns(cfg).iter().any(|c| field(c, "type") == "image")
}

pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    let columns = columns(cfg);
    if columns.iter().any(|c| field(c, "type") == "html") {
        warn!(
            "[{}] las columnas de tipo HTML se enseñan como texto",
            cfg.label()
        );
    }
    Ok(Box::new(TableNode {
        table: Live::build(cfg, store)?,
        append: text(cfg, "action") != "replace",
        unique: text(cfg, "uniqueKey").trim().to_string(),
    }))
}

pub fn props(cfg: &NodeConfig) -> Value {
    let columns: Vec<Value> = columns(cfg)
        .iter()
        .map(|column| {
            // `label` es como se llamaba antes `title`.
            let title = [field(column, "title"), field(column, "label")];
            json!({
                "key": field(column, "key"),
                "fixed": field(column, "keyType") == "str",
                "title": title.into_iter().find(|t| !t.is_empty()),
                "type": field(column, "type"),
                "align": field(column, "align"),
                "width": match &column["width"] {
                    Value::Number(width) => width.to_string(),
                    width => width.as_str().unwrap_or_default().trim().to_string(),
                },
            })
        })
        .collect();
    let narrow = match (
        text(cfg, "mobileBreakpointType"),
        text(cfg, "mobileBreakpoint"),
    ) {
        ("defaults", "xs" | "sm") => Some(576.0),
        ("defaults", "md") => Some(768.0),
        ("defaults", "lg") => Some(1024.0),
        ("px", _) => number(cfg, "mobileBreakpoint"),
        _ => None,
    };
    json!({
        "label": text(cfg, "label"),
        // `null`: las propiedades que traigan las filas.
        "columns": (!automatic(cfg)).then_some(columns),
        "selection": match selection(cfg) {
            Selection::None => "none",
            Selection::Click => "click",
            Selection::Checkbox => "checkbox",
        },
        "deselect": text(cfg, "action") == "replace" && flag(cfg, "deselect", true),
        "search": flag(cfg, "showSearch", false),
        "pageSize": number(cfg, "maxrows").unwrap_or(0.0).max(0.0) as u64,
        "narrow": narrow,
    })
}

impl Widget for Table {
    fn updates(_kind: &str) -> &'static [&'static str] {
        &[]
    }

    fn read(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Self> {
        let columns = columns(cfg).iter();
        let buttons = columns.filter(|c| field(c, "type") == "button");
        Ok(Table {
            store: store.clone(),
            selection: selection(cfg),
            buttons: buttons.map(|c| field(c, "key").to_string()).collect(),
        })
    }

    fn props(cfg: &NodeConfig) -> Value {
        props(cfg)
    }
}

impl Control for Table {
    fn command(&self, args: &Value, ctx: &NodeContext) -> Result<Command> {
        let find = |number: &Value| -> Result<Value> {
            let number = number.as_u64().context("falta la fila")?;
            let row = self.store.row(ctx.id(), number);
            row.context("esa fila ya no está")
        };
        let action = args["action"].as_str().unwrap_or_default();
        let mut msg = Msg::new();
        let payload = match (action, self.selection) {
            ("row_click", Selection::Click) => find(&args["row"])?,
            ("multi_select", Selection::Checkbox) => {
                let numbers = args["rows"].as_array().context("faltan las filas")?;
                if numbers.len() > MAX_ROWS {
                    bail!("son demasiadas filas");
                }
                let mut seen = std::collections::HashSet::new();
                if !numbers.iter().all(|n| seen.insert(n.as_u64())) {
                    bail!("hay una fila repetida");
                }
                Value::Array(numbers.iter().map(find).collect::<Result<_>>()?)
            }
            ("button_click", _) => {
                let column = args["column"].as_str().unwrap_or_default();
                if !self.buttons.iter().any(|key| key == column) {
                    bail!("en esa columna no hay botones");
                }
                msg.set("column", column)?;
                find(&args["row"])?
            }
            _ => bail!("la tabla no atiende a «{action}»"),
        };
        msg.set("action", action)?;
        Ok(Command {
            payload: payload.into(),
            msg: Some(msg),
            state: None,
        })
    }
}

#[async_trait]
impl Node for TableNode {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        serve(&self.table, ctx);
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let store = &self.table.store;
        self.table.receive(&mut msg, ctx);
        let given = match msg.get("payload") {
            // Un mensaje que solo cambia `enabled`, por ejemplo.
            None => return Ok(()),
            Some(Variant::Null) => Vec::new(),
            Some(row @ Variant::Object(_)) => vec![row.to_json()],
            Some(Variant::Array(rows)) => rows.iter().map(Variant::to_json).collect(),
            Some(_) => {
                tell(ctx, "msg.payload tiene que ser un array de objetos");
                return Ok(());
            }
        };
        let total = given.len();
        let mut rows = given;
        rows.retain(Value::is_object);
        if rows.len() < total {
            tell(ctx, "solo se enseñan las filas que son objetos");
        }
        let objects = rows.len();
        rows.retain(|row| row.to_string().len() <= MAX_ROW);
        if rows.len() < objects {
            tell(
                ctx,
                &format!("hay filas de más de {MAX_ROW} caracteres: no se enseñan"),
            );
        }
        // Como en Dashboard 2, un array vacío vacía la tabla aunque se añada.
        let sent = rows.len();
        if self.append && total > 0 {
            store.rows(ctx.id(), |own: &mut Rows, version| {
                own.append(rows, &self.unique, version);
                sent > 0
            });
        } else {
            let mut kept = 0;
            store.rows(ctx.id(), |own, version| {
                let changed = own.replace(rows, version);
                kept = own.len();
                changed
            });
            if kept < sent {
                tell(ctx, &format!("no caben todas las filas: se enseñan {kept}"));
            }
        }
        Ok(())
    }
}
