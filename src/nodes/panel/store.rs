//! Lo que enseña cada widget ahora mismo.
//!
//! Los nodos escriben al ritmo de los mensajes y cada navegador recoge, a su
//! ritmo, los widgets que han cambiado desde la última vez. Así un dato rápido
//! o una pantalla lenta no acumulan nada: siempre llega lo último.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use serde_json::{Map, Value};
use tokio::sync::watch;

use super::history::History;
use super::rows::Rows;

/// El estado de los widgets de todos los paneles, por id de nodo.
#[derive(Debug)]
pub struct Store {
    entries: Mutex<HashMap<String, Entry>>,
    /// El número del último cambio, para despertar a los navegadores.
    version: watch::Sender<u64>,
}

#[derive(Debug, Default)]
struct Entry {
    state: Map<String, Value>,
    /// Los puntos, si es una gráfica.
    history: Option<History>,
    /// Las filas, si es una tabla.
    rows: Option<Rows>,
    /// El número del último cambio de este widget.
    changed: u64,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            entries: Mutex::default(),
            version: watch::channel(0).0,
        }
    }
}

impl Store {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Cambia una parte del estado de un widget, como `value`. Devuelve el
    /// número de su último cambio.
    pub(super) fn set(&self, id: &str, key: &str, value: Value) -> u64 {
        let mut entries = self.lock();
        let entry = match entries.get_mut(id) {
            Some(entry) => entry,
            None => entries.entry(id.to_string()).or_default(),
        };
        if entry.state.get(key) == Some(&value) {
            return entry.changed;
        }
        entry.state.insert(key.to_string(), value);
        self.touch(entry)
    }

    /// Apunta un cambio. Con el candado cogido, para que los números salgan en
    /// orden.
    fn touch(&self, entry: &mut Entry) -> u64 {
        self.version.send_modify(|version| {
            *version += 1;
            entry.changed = *version;
        });
        entry.changed
    }

    /// Cambia los puntos de una gráfica; a `change` le llega el número del cambio.
    pub(super) fn chart<T>(&self, id: &str, change: impl FnOnce(&mut History, u64) -> T) -> T {
        let mut entries = self.lock();
        let entry = entries.entry(id.to_string()).or_default();
        let version = self.touch(entry);
        change(entry.history.get_or_insert_default(), version)
    }

    /// Cambia las filas de una tabla; a `change` le llega el número del cambio y
    /// dice si lo ha habido.
    pub(super) fn rows(&self, id: &str, change: impl FnOnce(&mut Rows, u64) -> bool) {
        let mut entries = self.lock();
        let entry = entries.entry(id.to_string()).or_default();
        // El que va a dar `touch`: el candado ya está cogido.
        let version = *self.version.borrow() + 1;
        if change(entry.rows.get_or_insert_default(), version) {
            self.touch(entry);
        }
    }

    /// Una fila de una tabla, por su número.
    pub(super) fn row(&self, id: &str, number: u64) -> Option<Value> {
        self.lock().get(id)?.rows.as_ref()?.find(number).cloned()
    }

    pub(super) fn get(&self, id: &str, key: &str) -> Option<Value> {
        self.lock().get(id)?.state.get(key).cloned()
    }

    /// Deshace un [`Store::set`] que devolvió `version`, salvo que el widget
    /// haya cambiado después.
    pub(super) fn restore(&self, id: &str, key: &str, value: Option<Value>, version: u64) {
        let mut entries = self.lock();
        if let Some(entry) = entries.get_mut(id).filter(|e| e.changed == version) {
            match value {
                Some(value) => entry.state.insert(key.to_string(), value),
                None => entry.state.remove(key),
            };
            self.touch(entry);
        }
    }

    /// Olvida los widgets que ya no están en los flujos.
    pub(super) fn retain(&self, known: impl Fn(&str) -> bool) {
        self.lock().retain(|id, _| known(id));
    }

    pub(super) fn watch(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    /// El estado de los widgets de `ids` que han cambiado después de `since`,
    /// y el número del último cambio que se ha mirado.
    pub(super) fn changes<'a>(
        &self,
        ids: impl Iterator<Item = &'a String>,
        since: u64,
    ) -> (Map<String, Value>, u64) {
        let entries = self.lock();
        let version = *self.version.borrow();
        let changed = ids
            .filter_map(|id| Some((id, entries.get(id)?)))
            .filter(|(_, entry)| entry.changed > since)
            .map(|(id, entry)| {
                let mut state = entry.state.clone();
                if let Some(history) = &entry.history {
                    state.insert("chart".into(), history.update(since));
                }
                if let Some(rows) = &entry.rows {
                    state.insert("rows".into(), rows.update(since));
                }
                (id.clone(), Value::Object(state))
            })
            .collect();
        (changed, version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn restoring_does_not_undo_later_changes() {
        let store = Store::default();
        let version = store.set("a", "value", json!(true));
        store.restore("a", "value", None, version);
        assert_eq!(store.get("a", "value"), None);
        let version = store.set("a", "value", json!(true));
        store.set("a", "value", json!(false));
        store.restore("a", "value", None, version);
        assert_eq!(store.get("a", "value"), Some(json!(false)));
    }

    #[test]
    fn only_the_latest_change_of_each_widget() {
        let store = Store::default();
        let ids = ["a".to_string(), "b".to_string()];
        store.set("a", "value", json!(1));
        store.set("a", "value", json!(2));
        store.set("otro", "value", json!(3));
        let (changes, seen) = store.changes(ids.iter(), 0);
        assert_eq!(Value::Object(changes), json!({"a": {"value": 2}}));

        store.set("a", "value", json!(2));
        assert!(store.changes(ids.iter(), seen).0.is_empty(), "sin cambios");
        store.set("b", "value", json!("x"));
        let (changes, _) = store.changes(ids.iter(), seen);
        assert_eq!(Value::Object(changes), json!({"b": {"value": "x"}}));

        store.retain(|id| id == "b");
        assert_eq!(store.changes(ids.iter(), 0).0.len(), 1);
    }
}
