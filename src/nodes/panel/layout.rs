//! Cómo es un panel: sus páginas, grupos y widgets, sacados de los nodos de
//! configuración, en el JSON que pinta la página.

use std::collections::HashSet;

use anyhow::{Result, bail};
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use tracing::warn;

use super::{
    button, chart, choices, form, gauge, inputs, notification, progress, slider, switch, table,
    text,
};
use crate::flow::NodeConfig;

/// Un panel, a partir de su `ui-base`.
pub struct Layout {
    pub name: String,
    /// La ruta del panel sin la barra final: `/dashboard`, o vacía si está en `/`.
    pub root: String,
    /// Las rutas de sus páginas, como las deja [`normalize`].
    pages: Vec<String>,
    /// Los widgets que se enseñan.
    pub widgets: Vec<String>,
    /// Los que no aceptan órdenes, porque su página o su grupo están
    /// deshabilitados.
    pub blocked: HashSet<String>,
    /// Si los mensajes de las órdenes llevan quién las da (`msg._client`).
    pub client_data: bool,
    /// Si enseña imágenes de otros sitios.
    pub images: bool,
    /// Los ids de todos los nodos del flujo.
    known: HashSet<String>,
    /// Lo que recibe la página.
    pub json: Value,
}

/// Los widgets, según se van encontrando.
#[derive(Default)]
struct Found {
    shown: Vec<String>,
    blocked: HashSet<String>,
    images: bool,
}

/// Una propiedad de texto; vacía si falta.
pub fn text<'a>(cfg: &'a NodeConfig, name: &str) -> &'a str {
    cfg.props
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// Un booleano, que Node-RED guarda a veces como texto.
pub fn flag(cfg: &NodeConfig, name: &str, default: bool) -> bool {
    match cfg.props.get(name) {
        Some(Value::Bool(value)) => *value,
        Some(Value::String(value)) if value == "true" => true,
        Some(Value::String(value)) if value == "false" => false,
        _ => default,
    }
}

/// Un número, que Node-RED guarda a veces como texto.
pub fn number(cfg: &NodeConfig, name: &str) -> Option<f64> {
    match cfg.props.get(name)? {
        Value::Number(value) => value.as_f64(),
        Value::String(value) => value.trim().parse().ok().filter(|v: &f64| v.is_finite()),
        _ => None,
    }
}

/// Un tamaño en celdas; 0 es «automático».
fn cells(cfg: &NodeConfig, name: &str) -> u64 {
    number(cfg, name).map_or(0, |n| n.clamp(0.0, 100.0) as u64)
}

/// Una ruta para compararla: sin `%XX`, en minúsculas, sin barras de más.
pub fn normalize(path: &str) -> String {
    let path = percent_decode_str(path).decode_utf8_lossy().to_lowercase();
    path.split('/')
        .filter(|part| !part.is_empty())
        .fold(String::new(), |out, part| out + "/" + part)
}

/// `/a//b/` como `/a/b`.
fn clean(path: &str) -> String {
    path.split('/')
        .filter(|part| !part.is_empty())
        .fold(String::new(), |out, part| out + "/" + part)
}

/// Los que cumplen `field == id`, ordenados como en el editor. Todo se busca
/// desde el `ui-base`: es el único que conoce a los demás nodos.
fn children<'a>(base: &'a NodeConfig, field: &str, id: &str) -> Vec<&'a NodeConfig> {
    let mut found: Vec<&NodeConfig> = base
        .flow_nodes()
        .filter(|n| text(n, field) == id && !is_off(base, n))
        .collect();
    // El id, para que el orden no cambie de un arranque a otro.
    found.sort_by(|a, b| {
        let order = |n| number(n, "order").unwrap_or(0.0);
        order(a).total_cmp(&order(b)).then_with(|| a.id.cmp(&b.id))
    });
    found
}

/// Si el runtime no pone en marcha este nodo.
fn is_off(base: &NodeConfig, node: &NodeConfig) -> bool {
    let parent = node.z.as_deref().and_then(|z| base.config_node(z));
    node.d || parent.is_some_and(|p| p.kind == "subflow" || flag(p, "disabled", false))
}

/// Avisa de lo que solo cambia el aspecto y no está soportado.
fn warn_ignored(node: &NodeConfig, field: &str, known: &[&str]) {
    let value = text(node, field);
    if !value.is_empty() && !known.contains(&value) {
        warn!(
            "[{}] {field} «{value}» no está soportado todavía: el panel se verá algo distinto",
            node.label()
        );
    }
}

impl Layout {
    pub fn build(base: &NodeConfig) -> Result<Layout> {
        let path = text(base, "path");
        if path.contains(['?', '#', '%', '\\']) {
            bail!("ruta no válida para el panel: «{path}»");
        }
        let root = clean(if path.is_empty() { "/dashboard" } else { path });
        warn_ignored(base, "navigationStyle", &["default"]);
        warn_ignored(base, "titleBarStyle", &["default"]);
        warn_ignored(base, "headerContent", &["page"]);

        let mut routes: Vec<String> = Vec::new();
        let mut widgets = Found::default();
        let mut pages = Vec::new();
        for page in children(base, "ui", &base.id) {
            if page.kind != "ui-page" {
                continue;
            }
            let route = format!("{root}{}", clean(text(page, "path")));
            let key = normalize(&route);
            if routes.contains(&key) {
                warn!(
                    "[{}] otra página del panel ya tiene la ruta «{route}»",
                    page.label()
                );
            }
            routes.push(key);
            pages.push(describe_page(base, page, &route, &mut widgets));
        }
        let notices: Vec<Value> = children(base, "ui", &base.id)
            .into_iter()
            .filter(|node| node.kind == "ui-notification")
            .map(|node| {
                widgets.shown.push(node.id.clone());
                warn_ignored(node, "className", &[]);
                json!({"id": node.id, "name": node.label(), "props": notification::props(node)})
            })
            .collect();
        if pages.is_empty() {
            warn!("[{}] el panel no tiene ninguna página", base.label());
        }
        let name = if base.name.is_empty() {
            "Panel".to_string()
        } else {
            base.name.clone()
        };
        Ok(Layout {
            json: json!({"name": name, "root": root, "pages": pages, "notices": notices}),
            name,
            root,
            pages: routes,
            widgets: widgets.shown,
            blocked: widgets.blocked,
            images: widgets.images,
            client_data: flag(base, "includeClientData", true),
            known: base.flow_nodes().map(|n| n.id.clone()).collect(),
        })
    }

    /// Si `path` es la del panel o la de una de sus páginas.
    pub fn is_page(&self, path: &str) -> bool {
        let path = normalize(path);
        path == normalize(&self.root) || self.pages.contains(&path)
    }

    pub fn knows(&self, id: &str) -> bool {
        self.known.contains(id)
    }
}

fn describe_page(base: &NodeConfig, page: &NodeConfig, route: &str, widgets: &mut Found) -> Value {
    warn_ignored(page, "layout", &["grid", "flex", "notebook"]);
    warn_ignored(page, "className", &[]);
    let layout = match text(page, "layout") {
        layout @ ("flex" | "notebook") => layout,
        _ => "grid",
    };
    let groups: Vec<Value> = children(base, "page", &page.id)
        .into_iter()
        .filter(|n| n.kind == "ui-group" && flag(n, "visible", true))
        .map(|group| describe_group(base, page, group, widgets))
        .collect();
    json!({
        "id": page.id,
        "name": page.name,
        "path": route,
        "layout": layout,
        "visible": flag(page, "visible", true),
        "disabled": flag(page, "disabled", false),
        "breakpoints": breakpoints(page),
        "theme": theme(base, page),
        "groups": groups,
    })
}

fn describe_group(
    base: &NodeConfig,
    page: &NodeConfig,
    group: &NodeConfig,
    widgets: &mut Found,
) -> Value {
    let disabled = flag(page, "disabled", false) || flag(group, "disabled", false);
    warn_ignored(group, "className", &[]);
    warn_ignored(group, "groupType", &["default"]);
    let items: Vec<Value> = children(base, "group", &group.id)
        .into_iter()
        .filter(|n| n.kind.starts_with("ui-"))
        .map(|widget| {
            warn_ignored(widget, "className", &[]);
            let props = match widget.kind.as_str() {
                "ui-text" => Some(text::props(widget)),
                "ui-button" => Some(button::props(widget)),
                "ui-switch" => Some(switch::props(widget)),
                "ui-dropdown" | "ui-radio-group" | "ui-button-group" => {
                    Some(choices::props(widget))
                }
                "ui-text-input" => Some(inputs::text_props(widget)),
                "ui-number-input" => Some(inputs::number_props(widget)),
                "ui-form" => Some(form::props(widget)),
                "ui-gauge" => Some(gauge::props(widget)),
                "ui-chart" => Some(chart::props(widget)),
                "ui-slider" => Some(slider::props(widget)),
                "ui-table" => {
                    widgets.images |= table::has_images(widget);
                    Some(table::props(widget))
                }
                "ui-progress" => Some(progress::props(widget)),
                "ui-spacer" => Some(json!({})),
                _ => None,
            };
            if props.is_some() {
                widgets.shown.push(widget.id.clone());
                if disabled {
                    widgets.blocked.insert(widget.id.clone());
                }
            }
            json!({
                "id": widget.id,
                "type": widget.kind,
                "name": widget.label(),
                "width": cells(widget, "width"),
                "height": cells(widget, "height"),
                "props": props,
            })
        })
        .collect();
    json!({
        "id": group.id,
        "name": group.name,
        // `disp` es como se llamaba antes `showTitle`.
        "title": flag(group, "showTitle", flag(group, "disp", true)),
        "disabled": disabled,
        "width": cells(group, "width").max(1),
        "height": cells(group, "height"),
        "widgets": items,
    })
}

/// Las columnas de la página según su ancho en píxeles.
fn breakpoints(page: &NodeConfig) -> Value {
    let given: Vec<(u64, u64)> = page
        .props
        .get("breakpoints")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|b| {
            let read = |key: &str| match b.get(key)? {
                Value::String(s) => s.trim().parse().ok(),
                other => other.as_u64(),
            };
            Some((read("px")?, read("cols")?.clamp(1, 100)))
        })
        .collect();
    let mut all = if given.is_empty() {
        vec![(0, 3), (576, 6), (768, 9), (1024, 12)]
    } else {
        given
    };
    all.sort_unstable();
    json!(all)
}

/// Los colores y tamaños del `ui-theme` de la página, con los de serie de
/// Dashboard 2 para lo que falte.
fn theme(base: &NodeConfig, page: &NodeConfig) -> Value {
    let node = base.config_node(text(page, "theme"));
    let pick = |section: &str, key: &str, default: &str| {
        node.and_then(|n| n.props.get(section)?.get(key)?.as_str())
            .filter(|v| !v.is_empty())
            .unwrap_or(default)
            .to_string()
    };
    json!({
        "surface": pick("colors", "surface", "#fcfcfd"),
        "primary": pick("colors", "primary", "#0d74ce"),
        "page": pick("colors", "bgPage", "#f9f9fb"),
        "group": pick("colors", "groupBg", "#ffffff"),
        "outline": pick("colors", "groupOutline", "#d9d9e0"),
        "density": pick("sizes", "density", "default"),
        "pagePadding": pick("sizes", "pagePadding", "12px"),
        "groupGap": pick("sizes", "groupGap", "12px"),
        "groupRadius": pick("sizes", "groupBorderRadius", "4px"),
        "widgetGap": pick("sizes", "widgetGap", "12px"),
    })
}
