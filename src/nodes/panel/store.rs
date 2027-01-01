//! Lo que enseña cada widget ahora mismo.
//!
//! Los nodos escriben al ritmo de los mensajes y cada navegador recoge, a su
//! ritmo, los widgets que han cambiado desde la última vez. Así un dato rápido
//! o una pantalla lenta no acumulan nada: siempre llega lo último.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tokio::sync::{broadcast, watch};

use super::history::History;
use super::rows::Rows;
use crate::variant::Variant;

/// Los sucesos que esperan a un navegador, como mucho.
const MAX_EVENTS: usize = 64;
/// Lo que se recuerda un suceso para una página que vuelve a conectar, por
/// ejemplo tras un despliegue.
const RECENT: Duration = Duration::from_secs(15);

/// Algo que pasa una vez, como un aviso: no es parte del estado de un widget, y
/// a quien abre la página después no le llega.
#[derive(Debug)]
pub struct Event {
    pub widget: String,
    /// La única pantalla a la que va, por su `socketId`; `None`, a todas.
    pub screen: Option<String>,
    /// Lo distingue de los demás, también tras reiniciar ferrored.
    pub mark: u32,
    pub body: Value,
    /// Lo que cambia un `ui-control`: qué, `visible` o `enabled`, y cómo queda.
    pub changes: Vec<(String, &'static str, bool)>,
    at: Instant,
}

/// El estado de los widgets de todos los paneles, por id de nodo.
#[derive(Debug)]
pub struct Store {
    entries: Mutex<HashMap<String, Entry>>,
    /// El número del último cambio, para despertar a los navegadores.
    version: watch::Sender<u64>,
    events: broadcast::Sender<Arc<Event>>,
    /// El último suceso para todos de cada widget.
    recent: Mutex<HashMap<String, Arc<Event>>>,
    /// El número de la próxima foto.
    next_image: AtomicU64,
}

#[derive(Debug, Default)]
struct Entry {
    state: Map<String, Value>,
    /// Los puntos, si es una gráfica.
    history: Option<History>,
    /// Las filas, si es una tabla.
    rows: Option<Rows>,
    /// Las fotos de una template, con un número que no se repite. No van en el
    /// estado: son grandes y a cada navegador se le mandan una vez, a trozos.
    images: Vec<(u64, Arc<str>)>,
    /// El último mensaje de una template.
    kept: Option<Variant>,
    /// Lo que ha cambiado `msg.ui_update` de su configuración.
    updates: Map<String, Value>,
    /// Cómo pintarlo, si `msg.ui_update` lo ha cambiado, y el número de ese
    /// cambio: puede ser grande y solo se manda cuando es nuevo.
    props: Option<(Value, u64)>,
    /// El número del último cambio de este widget.
    changed: u64,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            entries: Mutex::default(),
            version: watch::channel(0).0,
            events: broadcast::channel(MAX_EVENTS).0,
            recent: Mutex::default(),
            // Al azar: una página abierta desde antes de reiniciar ferrored no
            // puede confundir una foto con otra. Y que quepa en un `Number`.
            next_image: AtomicU64::new(fastrand::u64(1..1 << 50)),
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

    /// Cambia lo que enseña una template. En `tree`, `image` es el sitio de la foto
    /// en `images`; sale con su número, que es el de antes si es la misma foto.
    pub(super) fn show(&self, id: &str, mut tree: Vec<Value>, images: Vec<Arc<str>>) {
        let mut entries = self.lock();
        let entry = entries.entry(id.to_string()).or_default();
        let numbered = images.into_iter().map(|image| {
            let known = entry.images.iter().find(|(_, known)| *known == image);
            known.cloned().unwrap_or_else(|| {
                let number = self.next_image.fetch_add(1, Ordering::Relaxed);
                (number, image)
            })
        });
        let images: Vec<(u64, Arc<str>)> = numbered.collect();
        number_images(&mut tree, &images);
        entry.images = images;
        let tree = Value::Array(tree);
        if entry.state.get("tree") != Some(&tree) {
            entry.state.insert("tree".into(), tree);
            self.touch(entry);
        }
    }

    /// Una foto de los widgets de `ids` que no esté en `sent`: de quién es, su
    /// número y la foto. De `sent` se van las que ya no se enseñan.
    pub(super) fn image<'a>(
        &self,
        ids: impl Iterator<Item = &'a String>,
        sent: &mut HashSet<u64>,
    ) -> Option<(String, u64, Arc<str>)> {
        let entries = self.lock();
        let all: Vec<(&String, &(u64, Arc<str>))> = ids
            .filter_map(|id| Some((id, entries.get(id)?)))
            .flat_map(|(id, entry)| entry.images.iter().map(move |image| (id, image)))
            .collect();
        sent.retain(|number| all.iter().any(|(_, (known, _))| known == number));
        let (id, (number, image)) = all.iter().find(|(_, (number, _))| !sent.contains(number))?;
        Some((id.to_string(), *number, image.clone()))
    }

    /// Guarda el último mensaje de una template, para rellenarla al desplegar.
    pub(super) fn keep(&self, id: &str, msg: Variant) {
        let mut entries = self.lock();
        entries.entry(id.to_string()).or_default().kept = Some(msg);
    }

    pub(super) fn kept(&self, id: &str) -> Option<Variant> {
        self.lock().get(id)?.kept.clone()
    }

    pub(super) fn get(&self, id: &str, key: &str) -> Option<Value> {
        self.lock().get(id)?.state.get(key).cloned()
    }

    /// Lo que ha cambiado `msg.ui_update` de la configuración de un widget.
    pub(super) fn updates(&self, id: &str) -> Map<String, Value> {
        let entries = self.lock();
        entries
            .get(id)
            .map(|e| e.updates.clone())
            .unwrap_or_default()
    }

    /// Guarda lo que ha cambiado `msg.ui_update` y cómo se pinta con ello.
    pub(super) fn set_updates(&self, id: &str, updates: Map<String, Value>, props: Option<Value>) {
        let mut entries = self.lock();
        let entry = entries.entry(id.to_string()).or_default();
        entry.updates = updates;
        let version = self.touch(entry);
        entry.props = props.map(|props| (props, version));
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

    /// Manda un suceso a los navegadores conectados; devuelve su número.
    pub(super) fn emit(&self, id: &str, screen: Option<String>, body: Value) -> u32 {
        let event = Arc::new(Event {
            widget: id.to_string(),
            screen,
            mark: fastrand::u32(..),
            body,
            changes: Vec::new(),
            at: Instant::now(),
        });
        // Con el candado, para que el último recordado sea el último mandado.
        let mut recent = self.lock_recent();
        if event.screen.is_none() {
            recent.insert(id.to_string(), event.clone());
        }
        // Falla si no hay nadie conectado.
        let _ = self.events.send(event.clone());
        event.mark
    }

    /// Manda lo que hace un `ui-control`. No se recuerda: si una pantalla no
    /// estaba, ya no va a esa página.
    pub(super) fn steer(
        &self,
        id: &str,
        screen: Option<String>,
        body: Value,
        changes: Vec<(String, &'static str, bool)>,
    ) {
        let _ = self.events.send(Arc::new(Event {
            widget: id.to_string(),
            screen,
            mark: fastrand::u32(..),
            body,
            changes,
            at: Instant::now(),
        }));
    }

    fn lock_recent(&self) -> MutexGuard<'_, HashMap<String, Arc<Event>>> {
        self.recent.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Los sucesos desde ahora, y los que acaban de pasar.
    pub(super) fn events(&self) -> (broadcast::Receiver<Arc<Event>>, Vec<Arc<Event>>) {
        let recent = self.lock_recent();
        let mut found: Vec<Arc<Event>> = recent.values().cloned().collect();
        found.retain(|event| event.at.elapsed() < RECENT);
        found.sort_by_key(|event| event.at);
        (self.events.subscribe(), found)
    }

    /// Olvida los widgets que ya no están en los flujos.
    pub(super) fn retain(&self, known: impl Fn(&str) -> bool) {
        self.lock().retain(|id, _| known(id));
        self.lock_recent().retain(|id, _| known(id));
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
                if let Some((props, _)) = entry.props.as_ref().filter(|(_, at)| *at > since) {
                    state.insert("props".into(), props.clone());
                }
                (id.clone(), Value::Object(state))
            })
            .collect();
        (changed, version)
    }
}

/// Cambia el sitio de cada foto por su número.
fn number_images(tree: &mut [Value], images: &[(u64, Arc<str>)]) {
    for node in tree {
        if let Some(image) = node.get_mut("image") {
            let at = image.as_u64().and_then(|at| images.get(at as usize));
            *image = json!(at.map(|(number, _)| number));
        }
        if let Some(Value::Array(inside)) = node.get_mut("in") {
            number_images(inside, images);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo_keeps_its_number_while_it_is_shown() {
        let store = Store::default();
        let ids = ["a".to_string()];
        let show = |photo: &str| {
            let tree = vec![json!({"tag": "div", "in": [{"tag": "img", "image": 0}]})];
            store.show("a", tree, vec![photo.into()]);
            store.get("a", "tree").unwrap()[0]["in"][0]["image"].as_u64()
        };
        let first = show("uno");
        let mut sent = HashSet::new();
        let found = store.image(ids.iter(), &mut sent).unwrap();
        assert_eq!((found.0.as_str(), Some(found.1), &*found.2), ("a", first, "uno"));
        sent.insert(found.1);
        let (_, seen) = store.changes(ids.iter(), 0);
        assert_eq!(show("uno"), first);
        assert!(store.changes(ids.iter(), seen).0.is_empty(), "sin cambios");
        assert!(store.image(ids.iter(), &mut sent).is_none());
        assert_ne!(show("dos"), first);
        assert_eq!(&*store.image(ids.iter(), &mut sent).unwrap().2, "dos");
        assert!(sent.is_empty());
        // Si vuelve, es otra: el navegador ya no la tiene.
        assert_ne!(show("uno"), first);
    }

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
