//! Las filas de una tabla.
//!
//! Cada fila lleva un número propio. Con él, a los navegadores solo les llega
//! lo que ha cambiado, y una orden dice a qué fila se refiere sin mandar su
//! contenido: el que sale hacia el flujo es siempre el que tiene ferrored.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Las filas de una tabla, como mucho.
pub const MAX_ROWS: usize = 1000;
/// Lo que ocupa una fila en JSON, como mucho.
pub const MAX_ROW: usize = 50_000;
/// Lo que ocupan todas.
pub const MAX_SIZE: usize = 1_000_000;
/// Lo que se recuerda una fila que ya no está: quien la ha pulsado la tenía
/// delante, aunque la tabla cambie mientras llega la orden.
const GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
struct Row {
    number: u64,
    /// El número del cambio que la trajo.
    changed: u64,
    size: usize,
    value: Value,
}

#[derive(Debug)]
pub struct Rows {
    rows: VecDeque<Row>,
    /// Las que se acaban de ir.
    gone: VecDeque<(Instant, Row)>,
    size: usize,
    next: u64,
    /// El último cambio que no se puede contar como «más filas».
    reset: u64,
    /// El último en el que se cambiaron todas por otras.
    replaced: u64,
}

impl Default for Rows {
    fn default() -> Self {
        Rows {
            rows: VecDeque::new(),
            gone: VecDeque::new(),
            size: 0,
            // Al azar: al reiniciar ferrored, una página que ya estaba abierta
            // no puede confundir una fila con otra. Y que quepa en un `Number`.
            next: fastrand::u64(1..1 << 50),
            reset: 0,
            replaced: 0,
        }
    }
}

/// Lo que identifica a una fila según `unique`, si tiene.
fn identity(row: &Value, unique: &str) -> Option<String> {
    match row.get(unique)? {
        // 1 y 1.0 son lo mismo.
        Value::Number(number) => number.as_f64().map(|n| n.to_string()),
        id @ (Value::String(_) | Value::Bool(_)) => Some(id.to_string()),
        _ => None,
    }
}

impl Rows {
    fn row(&mut self, value: Value, changed: u64) -> Row {
        self.next += 1;
        Row {
            number: self.next,
            changed,
            size: value.to_string().len(),
            value,
        }
    }

    fn drop_first(&mut self) {
        if let Some(row) = self.rows.pop_front() {
            self.size -= row.size;
            self.forget(row);
        }
    }

    fn forget(&mut self, row: Row) {
        while let Some((since, _)) = self.gone.front()
            && (since.elapsed() > GRACE || self.gone.len() >= MAX_ROWS)
        {
            self.gone.pop_front();
        }
        self.gone.push_back((Instant::now(), row));
    }

    /// Añade filas en el cambio `version`; con `unique`, las que tienen el
    /// mismo valor en esa propiedad sustituyen a la que había. Si no caben, se
    /// van las primeras.
    pub fn append(&mut self, values: Vec<Value>, unique: &str, version: u64) {
        if self.reset == 0 {
            self.reset = version;
        }
        let mut places: HashMap<String, u64> = HashMap::new();
        if !unique.is_empty() {
            for row in &self.rows {
                if let Some(id) = identity(&row.value, unique) {
                    places.insert(id, row.number);
                }
            }
        }
        for value in values {
            let id = Some(unique)
                .filter(|unique| !unique.is_empty())
                .and_then(|unique| identity(&value, unique));
            let known = id.as_ref().and_then(|id| places.get(id)).copied();
            let row = self.row(value, version);
            self.size += row.size;
            let old = known.and_then(|n| self.rows.iter_mut().find(|old| old.number == n));
            if let Some(old) = old {
                self.size -= old.size;
                let number = old.number;
                *old = Row { number, ..row };
            } else {
                if let Some(id) = id {
                    places.insert(id, row.number);
                }
                self.rows.push_back(row);
            }
            while self.rows.len() > MAX_ROWS || self.size > MAX_SIZE {
                self.drop_first();
            }
        }
    }

    /// Cambia todas por otras. Las que son iguales a una que había conservan su
    /// número. Devuelve si ha cambiado algo.
    pub fn replace(&mut self, values: Vec<Value>, version: u64) -> bool {
        let same = |(old, new): (&Row, &Value)| old.value == *new;
        if self.reset > 0
            && self.rows.len() == values.len()
            && self.rows.iter().zip(&values).all(same)
        {
            return false;
        }
        let mut before: HashMap<String, VecDeque<Row>> = HashMap::new();
        for row in std::mem::take(&mut self.rows) {
            let twins = before.entry(row.value.to_string()).or_default();
            twins.push_back(row);
        }
        self.size = 0;
        for value in values {
            let twin = before
                .get_mut(&value.to_string())
                .and_then(VecDeque::pop_front);
            let row = twin.unwrap_or_else(|| self.row(value, version));
            if self.rows.len() == MAX_ROWS || self.size + row.size > MAX_SIZE {
                break;
            }
            self.size += row.size;
            self.rows.push_back(row);
        }
        for row in before.into_values().flatten() {
            self.forget(row);
        }
        self.reset = version;
        self.replaced = version;
        true
    }

    /// La fila con ese número, aunque se acabe de ir.
    pub fn find(&self, number: u64) -> Option<&Value> {
        let gone = self
            .gone
            .iter()
            .filter(|(since, _)| since.elapsed() <= GRACE);
        self.rows
            .iter()
            .chain(gone.map(|(_, row)| row))
            .find(|row| row.number == number)
            .map(|row| &row.value)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Lo que hay que mandar a una página que está al día hasta `since`: las
    /// filas nuevas o cambiadas, y cuál es ahora la primera.
    pub fn update(&self, since: u64) -> Value {
        let all = since < self.reset;
        let rows: Vec<Value> = self
            .rows
            .iter()
            .filter(|row| all || row.changed > since)
            .map(|row| json!([row.number, row.value]))
            .collect();
        json!({
            "all": all,
            "first": self.rows.front().map(|row| row.number),
            "rows": rows,
            "replaced": self.replaced,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(rows: &Rows) -> Vec<Value> {
        rows.rows.iter().map(|row| row.value.clone()).collect()
    }

    #[test]
    fn the_same_key_replaces_the_row() {
        let mut rows = Rows::default();
        rows.append(
            vec![json!({"id": 1, "v": "a"}), json!({"id": "1"}), json!({})],
            "id",
            1,
        );
        let first = rows.rows[0].number;
        rows.append(
            vec![json!({"id": 1.0, "v": "b"}), json!({}), json!({"id": 2})],
            "id",
            2,
        );
        assert_eq!(
            values(&rows),
            [
                json!({"id": 1.0, "v": "b"}),
                json!({"id": "1"}),
                json!({}),
                json!({}),
                json!({"id": 2})
            ]
        );
        assert_eq!(rows.rows[0].number, first);
        // A quien estaba al día solo le llegan las tres que han cambiado.
        assert_eq!(rows.update(0)["rows"].as_array().unwrap().len(), 5);
        let news = rows.update(1);
        assert_eq!(
            (&news["all"], &news["first"]),
            (&json!(false), &json!(first))
        );
        assert_eq!(news["rows"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn replacing_keeps_the_number_of_equal_rows() {
        let mut rows = Rows::default();
        assert!(rows.replace(vec![json!({"a": 1}), json!({"a": 2})], 1));
        let (one, two) = (rows.rows[0].number, rows.rows[1].number);
        assert!(!rows.replace(vec![json!({"a": 1}), json!({"a": 2})], 2));
        assert!(rows.replace(vec![json!({"a": 2}), json!({"a": 3})], 3));
        assert_eq!(rows.rows[0].number, two);
        assert_eq!(rows.update(2)["all"], true);
        // La que se ha ido todavía se puede pulsar un momento.
        assert_eq!(rows.find(one), Some(&json!({"a": 1})));
        assert_eq!(rows.find(7), None);
    }

    #[test]
    fn there_is_a_limit() {
        let mut rows = Rows::default();
        let many = |n: usize| (0..n).map(|i| json!({"i": i})).collect::<Vec<_>>();
        rows.append(many(MAX_ROWS + 5), "", 1);
        assert_eq!(values(&rows)[0], json!({"i": 5}), "se van las primeras");
        assert_eq!(rows.len(), MAX_ROWS);
        rows.replace(many(MAX_ROWS + 5), 2);
        assert_eq!(values(&rows)[0], json!({"i": 0}), "sobran las últimas");
        assert_eq!(rows.len(), MAX_ROWS);
        let big = || json!({"t": "x".repeat(40_000)});
        rows.append((0..30).map(|_| big()).collect(), "", 3);
        assert!(rows.size <= MAX_SIZE && rows.len() > 20, "{}", rows.len());
    }
}
