//! `ui-chart`: líneas, áreas, barras, puntos, tartas, rosquillas e histogramas.

use std::sync::Arc;

use anyhow::{Result, bail};
use async_trait::async_trait;
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde_json::{Value, json};
use tracing::warn;

use super::check_place;
use super::history::{Axis, Limits, NewPoint, Shape, X};
use super::layout::{flag, number, text};
use super::live::{receive, tell};
use super::store::Store;
use crate::flow::NodeConfig;
use crate::msg::{Msg, get_path};
use crate::runtime::{Node, NodeContext};
use crate::value::{to_js_string, to_number};
use crate::variant::Variant;

/// Los tipos que se pintan; los demás dejan un aviso en su sitio.
const SUPPORTED: [&str; 7] = [
    "line",
    "area",
    "bar",
    "scatter",
    "pie",
    "doughnut",
    "histogram",
];
/// Los tramos de un histograma, como mucho.
const MAX_BINS: f64 = 500.0;

/// De dónde sale el nombre de la serie.
enum Naming {
    /// Una propiedad del mensaje.
    Msg(String),
    Fixed(String),
    /// Una propiedad de cada punto.
    Property(String),
    /// Varias propiedades de cada punto, con el nombre que se enseña.
    Keys(Vec<(String, String)>),
}

/// De dónde sale X.
enum Across {
    Now,
    Msg(String),
    Fixed(String),
    Property(String),
}

struct Chart {
    store: Arc<Store>,
    supported: bool,
    naming: Naming,
    across: Across,
    shape: Shape,
    /// Los tramos de un histograma de números.
    bins: Option<Bins>,
    /// La propiedad de Y y si es del mensaje (si no, de cada punto).
    y: String,
    y_of_msg: bool,
    /// Cada mensaje sustituye a los anteriores.
    replace: bool,
    limits: Limits,
}

/// En qué tramos se reparten los números de un histograma. Los que se salen
/// cuentan en el primero o en el último.
#[derive(Clone, Copy)]
struct Bins {
    from: f64,
    size: f64,
    count: usize,
}

impl Bins {
    fn read(cfg: &NodeConfig) -> Result<Option<Bins>> {
        if kind(cfg) != "histogram" || text(cfg, "xAxisType") == "category" {
            return Ok(None);
        }
        let from = number(cfg, "xmin").unwrap_or(0.0);
        let to = number(cfg, "xmax").unwrap_or(100.0);
        if from >= to {
            bail!("el mínimo de X tiene que ser menor que el máximo");
        }
        let count = number(cfg, "bins").filter(|n| *n >= 1.0).unwrap_or(10.0);
        let count = count.min(MAX_BINS).floor();
        Ok(Some(Bins {
            from,
            size: (to - from) / count,
            count: count as usize,
        }))
    }

    /// El tramo en el que cae un número.
    fn find(&self, value: f64) -> f64 {
        let last = (self.count - 1) as f64;
        ((value - self.from) / self.size).floor().clamp(0.0, last)
    }

    /// `0–10`, `10–20`…, sin los decimales que son error de redondeo.
    fn names(&self) -> Vec<String> {
        let decimals = (2.0 - self.size.log10().floor()).clamp(0.0, 12.0) as i32;
        let scale = 10_f64.powi(decimals);
        let edge = |i: usize| ((self.from + i as f64 * self.size) * scale).round() / scale;
        (0..self.count)
            .map(|i| format!("{}–{}", edge(i), edge(i + 1)))
            .collect()
    }
}

fn axis(cfg: &NodeConfig) -> Axis {
    if ["pie", "doughnut", "histogram"].contains(&kind(cfg)) {
        return Axis::Category;
    }
    match text(cfg, "xAxisType") {
        "linear" => Axis::Linear,
        "category" => Axis::Category,
        _ => Axis::Time,
    }
}

pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    check_place(cfg)?;
    let kind = kind(cfg);
    let supported = SUPPORTED.contains(&kind);
    if !supported {
        warn!(
            "[{}] las gráficas de tipo «{kind}» no están soportadas todavía: en su sitio sale un aviso",
            cfg.label()
        );
    }
    let category = text(cfg, "category");
    let naming = match text(cfg, "categoryType") {
        "json" => Naming::Keys(keys(cfg)?),
        "property" if !category.is_empty() => Naming::Property(category.into()),
        "msg" | "" if !category.is_empty() => Naming::Msg(category.into()),
        _ => Naming::Fixed(category.into()),
    };
    let x = text(cfg, "xAxisProperty");
    let across = match text(cfg, "xAxisPropertyType") {
        "str" => Across::Fixed(x.into()),
        "msg" if !x.is_empty() => Across::Msg(x.into()),
        "property" if !x.is_empty() => Across::Property(x.into()),
        _ => Across::Now,
    };
    let bins = Bins::read(cfg)?;
    if kind == "histogram" && matches!(across, Across::Now) {
        warn!(
            "[{}] el histograma no dice de dónde sale el valor de X: contaría horas",
            cfg.label()
        );
    }
    let y = text(cfg, "yAxisProperty");
    let by_keys = matches!(naming, Naming::Keys(_));
    let positive = |name| number(cfg, name).filter(|n| *n > 0.0);
    Ok(Box::new(Chart {
        store: store.clone(),
        supported,
        naming,
        across,
        shape: Shape {
            axis: axis(cfg),
            count: kind == "histogram",
            categories: bins.map(|bins| bins.names()).unwrap_or_default(),
        },
        bins,
        y: y.into(),
        y_of_msg: text(cfg, "yAxisPropertyType") == "msg"
            && !y.is_empty()
            && !by_keys
            && kind != "histogram",
        replace: text(cfg, "action") == "replace",
        limits: Limits {
            age: positive("removeOlder")
                .map(|n| n * positive("removeOlderUnit").unwrap_or(3600.0) * 1000.0),
            points: positive("removeOlderPoints").map(|n| n as usize),
        },
    }))
}

fn kind(cfg: &NodeConfig) -> &str {
    match text(cfg, "chartType") {
        "" => "line",
        kind => kind,
    }
}

/// Las series de un JSON: `["a", "b"]` o `{"a": "Nombre de a"}`.
fn keys(cfg: &NodeConfig) -> Result<Vec<(String, String)>> {
    let json: Value = match cfg.props.get("category") {
        Some(Value::String(text)) => serde_json::from_str(text)
            .map_err(|e| anyhow::anyhow!("las series no son un JSON válido: {e}"))?,
        Some(other) => other.clone(),
        None => Value::Null,
    };
    let own = |key: &str| (key.to_string(), key.to_string());
    Ok(match &json {
        Value::Array(keys) => keys.iter().filter_map(Value::as_str).map(own).collect(),
        Value::Object(names) => names
            .iter()
            .map(|(key, name)| match name {
                Value::String(name) if !name.is_empty() => (key.clone(), name.clone()),
                Value::Number(name) => (key.clone(), name.to_string()),
                _ => own(key),
            })
            .collect(),
        Value::String(key) => vec![own(key)],
        _ => anyhow::bail!("las series tienen que ser un array o un objeto JSON"),
    })
}

pub fn props(cfg: &NodeConfig) -> Value {
    let kind = kind(cfg);
    if !SUPPORTED.contains(&kind) {
        return json!({"unsupported": kind});
    }
    // Un color suelto viene a veces dentro de un array.
    let color = |name: &str| {
        if flag(cfg, &format!("{name}Default"), true) {
            return Value::Null;
        }
        match cfg.props.get(name) {
            Some(Value::Array(colors)) => colors.first().cloned().unwrap_or_default(),
            other => other.cloned().unwrap_or_default(),
        }
    };
    let axis = axis(cfg);
    json!({
        "label": text(cfg, "label"),
        "kind": kind,
        "axis": match axis {
            Axis::Time => "time",
            Axis::Linear => "linear",
            Axis::Category => "category",
        },
        "stacked": kind == "area"
            || (["bar", "histogram"].contains(&kind) && flag(cfg, "stackSeries", false)),
        "interpolation": text(cfg, "interpolation"),
        "xLabel": text(cfg, "xAxisLabel"),
        "yLabel": text(cfg, "yAxisLabel"),
        // En un eje de tiempo no se usan: son números sueltos.
        "xmin": number(cfg, "xmin").filter(|_| axis == Axis::Linear),
        "xmax": number(cfg, "xmax").filter(|_| axis == Axis::Linear),
        "ymin": number(cfg, "ymin"),
        "ymax": number(cfg, "ymax"),
        "points": flag(cfg, "pointShape", true),
        "pointRadius": number(cfg, "pointRadius").unwrap_or(4.0).clamp(0.0, 30.0),
        "legend": flag(cfg, "showLegend", true),
        "maxPoints": number(cfg, "removeOlderPoints").filter(|n| *n > 0.0 && kind != "histogram"),
        "colors": cfg.props.get("colors").cloned().unwrap_or_default(),
        "textColor": color("textColor"),
        "gridColor": color("gridColor"),
    })
}

/// La propiedad de un punto; si no es un objeto, no tiene ninguna.
fn property<'a>(point: &'a Variant, path: &str) -> Option<&'a Variant> {
    get_path(point.as_object()?, path)
}

/// El instante de una fecha, en ms, como `new Date(…)`.
fn instant(value: &Variant) -> Option<f64> {
    let Some(text) = value.as_str().map(str::trim) else {
        return Some(to_number(value)).filter(|ms| ms.is_finite());
    };
    if let Ok(date) = DateTime::parse_from_rfc3339(text) {
        return Some(date.timestamp_millis() as f64);
    }
    // Sin zona, la hora es local y el día suelto, UTC: como en JavaScript.
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(date) = NaiveDateTime::parse_from_str(text, format) {
            return Some(
                Local
                    .from_local_datetime(&date)
                    .earliest()?
                    .timestamp_millis() as f64,
            );
        }
    }
    if let Ok(day) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return Some(day.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis() as f64);
    }
    text.parse().ok().filter(|ms: &f64| ms.is_finite())
}

fn numeric(value: &Variant) -> Option<f64> {
    if value.as_str().is_some_and(|text| text.trim().is_empty()) {
        return None;
    }
    Some(to_number(value)).filter(|n| n.is_finite())
}

impl Chart {
    fn across(&self, point: &Variant, msg: &Msg, now: f64) -> Option<X> {
        let fixed;
        let value = match &self.across {
            Across::Now => None,
            Across::Msg(path) => Some(msg.get(path)?),
            Across::Fixed(value) => {
                fixed = Variant::from(value.as_str());
                Some(&fixed)
            }
            // Un número suelto no tiene propiedades: va con la hora.
            Across::Property(_) if point.as_object().is_none() => None,
            Across::Property(path) => Some(property(point, path)?),
        };
        if let Some(bins) = &self.bins {
            return Some(X::Number(bins.find(value.map_or(Some(now), numeric)?)));
        }
        Some(match (self.shape.axis, value) {
            (Axis::Category, Some(value)) => X::Category(to_js_string(value)),
            (Axis::Category, None) => X::Category(String::new()),
            (Axis::Time, Some(value)) => X::Number(instant(value)?),
            (Axis::Linear, Some(value)) => X::Number(numeric(value)?),
            (_, None) => X::Number(now),
        })
    }

    /// Los puntos que salen de un valor: uno o, si las series son varias
    /// propiedades suyas, uno por cada una que tenga. Vacío si no hay números.
    fn points(&self, point: &Variant, msg: &Msg, now: f64) -> Vec<NewPoint> {
        let Some(x) = self.across(point, msg, now) else {
            return Vec::new();
        };
        let name = |value: Option<&Variant>| match value {
            None | Some(Variant::Null) => String::new(),
            Some(value) => to_js_string(value),
        };
        let series = match &self.naming {
            Naming::Keys(keys) => {
                return keys
                    .iter()
                    .filter_map(|(key, name)| {
                        let value = property(point, key)?;
                        let y = if self.shape.count {
                            Some(0.0)
                        } else {
                            numeric(value)
                        };
                        Some(NewPoint {
                            series: name.clone(),
                            x: x.clone(),
                            y: y?,
                        })
                    })
                    .collect();
            }
            Naming::Fixed(name) => name.clone(),
            Naming::Msg(path) => name(msg.get(path)),
            Naming::Property(path) => name(property(point, path)),
        };
        if self.shape.count {
            return vec![NewPoint { series, x, y: 0.0 }];
        }
        let y = match point {
            Variant::Object(_) if self.y_of_msg => msg.get(&self.y),
            Variant::Object(_) => property(point, if self.y.is_empty() { "y" } else { &self.y }),
            point => Some(point),
        };
        let y = y.and_then(numeric);
        y.map(|y| NewPoint { series, x, y }).into_iter().collect()
    }
}

#[async_trait]
impl Node for Chart {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        self.store.chart(ctx.id(), |history, version| {
            history.set_shape(&self.shape, version);
        });
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        receive(&mut msg, &self.store, ctx);
        if msg.get("ui_update").is_some() {
            // Son opciones de ECharts, y aquí las gráficas no las pinta ECharts.
            tell(ctx, "msg.ui_update no está soportado en las gráficas");
        }
        if self.supported {
            self.draw(&msg, ctx);
        }
        ctx.send(msg).await;
        Ok(())
    }
}

impl Chart {
    fn draw(&self, msg: &Msg, ctx: &NodeContext) {
        // Si Y es otra propiedad del mensaje, el payload no es lo que se pinta.
        let outside = self.y_of_msg
            && self.y != "payload"
            && !self.y.starts_with("payload.")
            && !self.y.starts_with("payload[");
        let now = Utc::now().timestamp_millis() as f64;
        let points: Vec<NewPoint> = match msg.get("payload") {
            Some(Variant::Array(points)) if points.is_empty() => {
                self.store
                    .chart(ctx.id(), |history, version| history.clear(version));
                return;
            }
            Some(Variant::Array(points)) if !outside => points
                .iter()
                .flat_map(|point| self.points(point, msg, now))
                .collect(),
            Some(point @ Variant::Object(_)) => self.points(point, msg, now),
            payload => {
                let value = if self.y_of_msg {
                    msg.get(&self.y)
                } else {
                    payload
                };
                match value {
                    Some(value) => self.points(value, msg, now),
                    // Puede ser un mensaje solo con `enabled`, por ejemplo.
                    None => return,
                }
            }
        };
        if points.is_empty() {
            tell(ctx, "el mensaje no trae ningún número para la gráfica");
            return;
        }
        let action = msg.get("action").and_then(Variant::as_str);
        let replace = match action {
            Some("replace") => true,
            Some("append") => false,
            _ => self.replace,
        };
        let limits = self.limits;
        let fit = self.store.chart(ctx.id(), |history, version| {
            if replace {
                history.clear(version);
            }
            history.add(points, limits, now, version)
        });
        if !fit {
            tell(
                ctx,
                "la gráfica tiene demasiadas series o categorías: las nuevas no se pintan",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_fall_in_their_bin() {
        let bins = Bins {
            from: -0.1,
            size: 0.1,
            count: 4,
        };
        assert_eq!(bins.names(), ["-0.1–0", "0–0.1", "0.1–0.2", "0.2–0.3"]);
        let found = [-9.0, -0.05, 0.01, 0.25, 9.0].map(|value| bins.find(value));
        assert_eq!(found, [0.0, 0.0, 1.0, 3.0, 3.0]);
    }
}
