//! Los puntos de una gráfica.
//!
//! La memoria tiene un tope aunque lleguen cien puntos por segundo durante
//! días. Cuando una serie de tiempo pasa de [`MAX_POINTS`] se aclara: en cada
//! trozo de tiempo quedan el mínimo y el máximo, así que los picos no se
//! pierden y la línea se ve igual en una pantalla.

use std::collections::VecDeque;

use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value, json};

/// Los puntos de una serie, como mucho.
const MAX_POINTS: usize = 5000;
/// Las series de una gráfica, como mucho: suelen salir de `msg.topic`.
const MAX_SERIES: usize = 50;
/// Las categorías del eje X, como mucho.
const MAX_CATEGORIES: usize = 500;

/// Los últimos puntos que se cuentan en un histograma, como mucho.
const MAX_COUNTED: usize = 100_000;

/// Qué hay en el eje X.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Axis {
    /// Milisegundos desde 1970.
    #[default]
    Time,
    Linear,
    /// Textos; de cada uno queda el último valor de cada serie.
    Category,
}

/// Cómo es una gráfica.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shape {
    pub axis: Axis,
    /// No interesa Y, sino cuántos puntos caen en cada categoría.
    pub count: bool,
    /// Las categorías que hay siempre; si no, son las que van llegando.
    pub categories: Vec<String>,
}

/// Dónde cae un punto en el eje X.
#[derive(Debug, Clone, PartialEq)]
pub enum X {
    /// En un eje de categorías, el número de una de las de [`Shape`].
    Number(f64),
    Category(String),
}

/// Un punto que llega.
#[derive(Debug, Clone, PartialEq)]
pub struct NewPoint {
    pub series: String,
    pub x: X,
    pub y: f64,
}

/// Lo que se guarda.
#[derive(Debug, Clone, Copy, Default)]
pub struct Limits {
    /// Lo más viejo, en ms; solo con un eje de tiempo.
    pub age: Option<f64>,
    /// Puntos de cada serie.
    pub points: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
struct Point {
    /// En un eje de categorías, el número de la categoría.
    x: f64,
    y: f64,
    /// El número del cambio que lo trajo.
    added: u64,
}

#[derive(Debug, Default)]
struct Series {
    points: VecDeque<Point>,
    /// El ancho de los trozos con los que se aclara; 0 hasta que hace falta.
    bucket: f64,
    /// En qué categoría cayó cada uno, si solo se cuentan los últimos.
    counted: VecDeque<u16>,
}

#[derive(Debug, Default)]
pub struct History {
    shape: Shape,
    series: IndexMap<String, Series>,
    categories: IndexSet<String>,
    /// El último cambio que no se puede contar como «más puntos».
    reset: u64,
    /// Los puntos anteriores ya no están.
    cut: Option<f64>,
}

impl History {
    /// La prepara para un nodo: si ya no es igual, lo que había no vale.
    pub fn set_shape(&mut self, shape: &Shape, version: u64) {
        if self.shape != *shape {
            self.shape = shape.clone();
            self.clear(version);
        }
    }

    pub fn clear(&mut self, version: u64) {
        self.series.clear();
        self.categories = self.shape.categories.iter().cloned().collect();
        self.cut = None;
        self.reset = version;
    }

    /// Añade puntos en el cambio `version`. Devuelve `false` si alguno no cabe
    /// porque ya hay demasiadas series o categorías.
    pub fn add(&mut self, points: Vec<NewPoint>, limits: Limits, now: f64, version: u64) -> bool {
        let mut all_fit = true;
        for NewPoint { series, x, y } in points {
            if !self.series.contains_key(&series) && self.series.len() >= MAX_SERIES {
                all_fit = false;
                continue;
            }
            let x = match x {
                X::Number(x) => x,
                X::Category(name) => match self.categories.get_index_of(&name) {
                    Some(index) => index as f64,
                    None if self.categories.len() >= MAX_CATEGORIES => {
                        all_fit = false;
                        continue;
                    }
                    None => self.categories.insert_full(name).0 as f64,
                },
            };
            let series = self.series.entry(series).or_default();
            if self.shape.count {
                series.count(x, limits.points);
                continue;
            }
            if self.shape.axis == Axis::Category {
                series.points.retain(|p| p.x != x);
            }
            let added = version;
            series.points.push_back(Point { x, y, added });
            if series.points.len() > MAX_POINTS {
                series.thin(self.shape.axis);
                self.reset = version;
            }
        }
        if self.shape.count {
            return all_fit;
        }
        if self.shape.axis == Axis::Time {
            self.cut = limits.age.map(|age| now - age);
        }
        for series in self.series.values_mut() {
            if let Some(cut) = self.cut {
                // Casi siempre vienen en orden; si no, hay que mirarlos todos.
                while series.points.front().is_some_and(|p| p.x <= cut) {
                    series.points.pop_front();
                }
            }
            if let Some(most) = limits.points {
                let extra = series.points.len().saturating_sub(most);
                series.points.drain(..extra);
            }
        }
        if self.series.values().any(|s| s.points.is_empty()) {
            self.series.retain(|_, s| !s.points.is_empty());
            self.reset = version;
        }
        all_fit
    }

    /// Lo que ha cambiado después de `since`: los puntos nuevos o, con `reset`,
    /// todos los que hay.
    pub fn update(&self, since: u64) -> Value {
        let reset = since < self.reset || since == 0 || self.shape.axis == Axis::Category;
        let mut series = Map::new();
        for (name, data) in &self.series {
            let new = data
                .points
                .iter()
                .rev()
                .take_while(|p| reset || p.added > since)
                .count();
            if new > 0 {
                let points = || data.points.range(data.points.len() - new..);
                let x: Vec<f64> = points().map(|p| p.x).collect();
                let y: Vec<f64> = points().map(|p| p.y).collect();
                series.insert(name.clone(), json!([x, y]));
            }
        }
        json!({
            "reset": reset,
            "cut": self.cut,
            "categories": self.categories.iter().collect::<Vec<_>>(),
            "series": series,
        })
    }
}

impl Series {
    /// Cuenta uno más en la categoría `x`. Con `last`, solo cuentan los últimos.
    fn count(&mut self, x: f64, last: Option<usize>) {
        match self.points.iter_mut().find(|p| p.x == x) {
            Some(point) => point.y += 1.0,
            None => self.points.push_back(Point {
                x,
                y: 1.0,
                added: 0,
            }),
        }
        let Some(last) = last else {
            return;
        };
        self.counted.push_back(x as u16);
        while self.counted.len() > last.min(MAX_COUNTED) {
            let old = self.counted.pop_front().map(f64::from);
            if let Some(point) = self.points.iter_mut().find(|p| Some(p.x) == old) {
                point.y -= 1.0;
            }
        }
        self.points.retain(|p| p.y > 0.0);
    }

    fn thin(&mut self, axis: Axis) {
        if axis != Axis::Time {
            // Sin un orden en el que fiarse, se van los primeros.
            self.points.drain(..self.points.len() / 2);
            return;
        }
        let (mut from, mut to) = (f64::INFINITY, f64::NEG_INFINITY);
        for point in &self.points {
            from = from.min(point.x);
            to = to.max(point.x);
        }
        let narrowest = (to - from) / (MAX_POINTS as f64 / 4.0);
        // Repetirlo con el mismo ancho no quita nada más: lo viejo no va
        // perdiendo detalle cada vez.
        if self.bucket < narrowest {
            self.bucket = narrowest * 1.5;
        }
        if self.bucket <= 0.0 {
            self.points.drain(..self.points.len() / 2);
            return;
        }
        let points: Vec<Point> = self.points.drain(..).collect();
        let bucket = self.bucket;
        for chunk in points.chunk_by(|a, b| (a.x / bucket).floor() == (b.x / bucket).floor()) {
            let index = |better: fn(f64, f64) -> bool| {
                (0..chunk.len()).fold(0, |best, i| {
                    if better(chunk[i].y, chunk[best].y) {
                        i
                    } else {
                        best
                    }
                })
            };
            let (low, high) = (index(|a, b| a < b), index(|a, b| a > b));
            self.points.push_back(chunk[low.min(high)]);
            if low != high {
                self.points.push_back(chunk[low.max(high)]);
            }
        }
        // Con las fechas desordenadas puede no haber quitado bastante.
        let extra = self.points.len().saturating_sub(MAX_POINTS * 3 / 4);
        self.points.drain(..extra);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(series: &str, x: f64, y: f64) -> NewPoint {
        NewPoint {
            series: series.into(),
            x: X::Number(x),
            y,
        }
    }

    #[test]
    fn sends_only_the_new_points() {
        let mut history = History::default();
        let limits = Limits {
            age: Some(100.0),
            points: Some(3),
        };
        history.add(
            vec![point("a", 1.0, 5.0), point("b", 1.0, 6.0)],
            limits,
            1.0,
            1,
        );
        history.add(vec![point("a", 2.0, 7.0)], limits, 2.0, 2);
        let update = history.update(1);
        assert_eq!(update["reset"], false);
        assert_eq!(update["series"], json!({"a": [[2.0], [7.0]]}));
        assert_eq!(history.update(0)["reset"], true);

        // Solo los tres últimos, y nada de hace más de 100 ms.
        for i in 3..=5 {
            history.add(vec![point("a", f64::from(i), 0.0)], limits, f64::from(i), 3);
        }
        assert_eq!(
            history.update(0)["series"]["a"],
            json!([[3.0, 4.0, 5.0], [0.0, 0.0, 0.0]])
        );
        history.add(vec![point("a", 104.5, 1.0)], limits, 104.5, 4);
        let update = history.update(3);
        assert_eq!(update["cut"], 4.5);
        assert_eq!(update["reset"], true, "la serie b se ha quedado vacía");
        assert_eq!(update["series"], json!({"a": [[5.0, 104.5], [0.0, 1.0]]}));
    }

    /// Seis horas a 100 puntos por segundo, con un pico de un solo punto.
    #[test]
    fn memory_is_bounded_and_spikes_survive() {
        let mut history = History::default();
        let limits = Limits {
            age: Some(3_600_000.0),
            points: None,
        };
        let total = 2_160_000_u32;
        for i in 0..total {
            let x = f64::from(i) * 10.0;
            let y = if i == total - 200_000 {
                99.0
            } else {
                f64::from(i % 7)
            };
            history.add(vec![point("a", x, y)], limits, x, u64::from(i) + 1);
            assert!(history.series["a"].points.len() <= MAX_POINTS);
        }
        let points = &history.series["a"].points;
        assert!(points.iter().any(|p| p.y == 99.0), "se ha perdido el pico");
        let span = points.back().unwrap().x - points.front().unwrap().x;
        assert!(span > 3_500_000.0, "solo cubre {span} ms");
        // Lo viejo conserva el detalle: no hay huecos grandes.
        let gap = points
            .iter()
            .zip(points.iter().skip(1))
            .map(|(a, b)| b.x - a.x)
            .fold(0.0, f64::max);
        assert!(gap < 20_000.0, "hay un hueco de {gap} ms");
    }

    #[test]
    fn categories_keep_their_latest_value() {
        let mut history = History::default();
        let shape = Shape {
            axis: Axis::Category,
            ..Shape::default()
        };
        history.set_shape(&shape, 1);
        for (version, name, y) in [(2, "lunes", 1.0), (3, "martes", 2.0), (4, "lunes", 3.0)] {
            let point = NewPoint {
                series: "a".into(),
                x: X::Category(name.into()),
                y,
            };
            history.add(vec![point], Limits::default(), 0.0, version);
        }
        let update = history.update(3);
        assert_eq!(update["categories"], json!(["lunes", "martes"]));
        assert_eq!(update["series"], json!({"a": [[1.0, 0.0], [2.0, 3.0]]}));
    }

    #[test]
    fn a_histogram_counts_and_can_forget() {
        let mut history = History::default();
        let shape = Shape {
            axis: Axis::Category,
            count: true,
            categories: vec!["0–5".into(), "5–10".into()],
        };
        history.set_shape(&shape, 1);
        let all = Limits::default();
        history.add(vec![point("a", 1.0, 7.0); 3], all, 0.0, 2);
        history.add(vec![point("a", 0.0, 0.0)], all, 0.0, 3);
        let update = history.update(3);
        assert_eq!(update["categories"], json!(["0–5", "5–10"]));
        assert_eq!(update["series"], json!({"a": [[1.0, 0.0], [3.0, 1.0]]}));

        history.clear(4);
        assert_eq!(history.update(0)["categories"], json!(["0–5", "5–10"]));
        let last = Limits {
            points: Some(2),
            ..Limits::default()
        };
        for (version, x) in [(5, 0.0), (6, 1.0), (7, 1.0)] {
            history.add(vec![point("a", x, 0.0)], last, 0.0, version);
        }
        assert_eq!(history.update(0)["series"], json!({"a": [[1.0], [2.0]]}));
    }

    #[test]
    fn too_many_series_do_not_fit() {
        let mut history = History::default();
        for i in 0..MAX_SERIES {
            assert!(history.add(
                vec![point(&i.to_string(), 1.0, 1.0)],
                Limits::default(),
                1.0,
                1
            ));
        }
        assert!(!history.add(vec![point("otra", 1.0, 1.0)], Limits::default(), 1.0, 2));
        assert_eq!(history.series.len(), MAX_SERIES);
    }
}
