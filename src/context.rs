//! Contexto: datos que los nodos guardan entre mensajes.
//!
//! Hay un ámbito por nodo, uno por pestaña (`flow`) y uno común (`global`).
//! Los valores se copian al leer y al escribir: modificar un objeto leído no
//! cambia lo guardado hasta que se vuelve a escribir. Los bytes son la
//! excepción barata: su copia comparte los datos.
//!
//! Como en Node-RED, puede haber varios almacenes con nombre (`memory`,
//! `file`…), uno de ellos el predeterminado. Cada almacén implementa
//! [`ContextStorage`]; de serie hay uno en memoria ([`MemoryStorage`]) y otro
//! que además guarda en un fichero JSON ([`FileStorage`]).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::Value as Json;

use crate::subflow::Env;
use crate::msg::{get_path, parse_path, remove_path, set_path};
use crate::variant::{Object, Variant};

/// Un almacén de contexto. `scope` identifica el ámbito (`global`,
/// `flow:<pestaña>`, `node:<id>`) y `path` admite rutas como las de los
/// mensajes (`contador`, `config.limites[0]`).
///
/// Las operaciones son síncronas: un almacén persistente debería trabajar
/// sobre una copia en memoria y escribir en [`flush`](Self::flush), que el
/// runtime llama cada cierto tiempo y al parar.
pub trait ContextStorage: Send + Sync {
    fn get(&self, scope: &str, path: &str) -> Option<Variant>;
    fn set(&self, scope: &str, path: &str, value: Variant) -> Result<()>;
    fn remove(&self, scope: &str, path: &str) -> Option<Variant>;
    fn keys(&self, scope: &str) -> Vec<String>;

    /// Guarda lo pendiente. En memoria no hay nada que hacer.
    fn flush(&self) -> Result<()> {
        Ok(())
    }
}

/// El almacén predeterminado: vive en memoria y se pierde al parar.
#[derive(Default)]
pub struct MemoryStorage {
    scopes: Mutex<HashMap<String, Object>>,
}

impl MemoryStorage {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Object>> {
        // Un pánico con el cerrojo tomado no deja los datos a medias: se sigue.
        self.scopes.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn snapshot(&self) -> Object {
        self.lock()
            .iter()
            .filter(|(_, data)| !data.is_empty())
            .map(|(scope, data)| (scope.clone(), Variant::Object(data.clone())))
            .collect()
    }
}

impl ContextStorage for MemoryStorage {
    fn get(&self, scope: &str, path: &str) -> Option<Variant> {
        get_path(self.lock().get(scope)?, path).cloned()
    }

    fn set(&self, scope: &str, path: &str, value: Variant) -> Result<()> {
        set_path(self.lock().entry(scope.to_string()).or_default(), path, value)
    }

    fn remove(&self, scope: &str, path: &str) -> Option<Variant> {
        remove_path(self.lock().get_mut(scope)?, path)
    }

    fn keys(&self, scope: &str) -> Vec<String> {
        self.lock()
            .get(scope)
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default()
    }
}

/// Almacén persistente en un fichero JSON, parecido al `localfilesystem` de
/// Node-RED: trabaja en memoria y escribe el fichero entero en cada
/// [`flush`](ContextStorage::flush) si algo ha cambiado. Los bytes se guardan
/// como `{"type": "Buffer", "data": [...]}` y se recuperan como bytes.
pub struct FileStorage {
    path: PathBuf,
    memory: MemoryStorage,
    dirty: AtomicBool,
}

impl FileStorage {
    /// Carga el fichero si existe; si no, empieza vacío y lo crea al guardar.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        let memory = MemoryStorage::default();
        match fs::read_to_string(&path) {
            Ok(text) => {
                let json: Json = serde_json::from_str(&text)
                    .with_context(|| format!("{} no es JSON válido", path.display()))?;
                let Variant::Object(scopes) = revive_buffers(Variant::from(json)) else {
                    bail!("{} debe contener un objeto JSON", path.display());
                };
                let mut map = memory.lock();
                for (scope, data) in scopes {
                    let Variant::Object(data) = data else {
                        bail!("{}: el ámbito «{scope}» no es un objeto", path.display());
                    };
                    map.insert(scope, data);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("no se pudo leer {}", path.display())),
        }
        Ok(FileStorage { path, memory, dirty: AtomicBool::new(false) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn write(&self) -> Result<()> {
        let json = Variant::Object(self.memory.snapshot()).to_json();
        let text = serde_json::to_string_pretty(&json)?;
        // Se escribe aparte y se renombra: un corte a medias no deja el fichero roto.
        let mut tmp = self.path.clone().into_os_string();
        tmp.push(".tmp");
        fs::write(&tmp, text).with_context(|| format!("no se pudo escribir {:?}", tmp))?;
        fs::rename(&tmp, &self.path)
            .with_context(|| format!("no se pudo reemplazar {}", self.path.display()))
    }
}

impl ContextStorage for FileStorage {
    fn get(&self, scope: &str, path: &str) -> Option<Variant> {
        self.memory.get(scope, path)
    }

    fn set(&self, scope: &str, path: &str, value: Variant) -> Result<()> {
        self.memory.set(scope, path, value)?;
        self.dirty.store(true, Ordering::Release);
        Ok(())
    }

    fn remove(&self, scope: &str, path: &str) -> Option<Variant> {
        let removed = self.memory.remove(scope, path);
        if removed.is_some() {
            self.dirty.store(true, Ordering::Release);
        }
        removed
    }

    fn keys(&self, scope: &str) -> Vec<String> {
        self.memory.keys(scope)
    }

    fn flush(&self) -> Result<()> {
        if !self.dirty.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        self.write().inspect_err(|_| self.dirty.store(true, Ordering::Release))
    }
}

/// Convierte de vuelta en bytes los objetos `{"type": "Buffer", "data": [...]}`.
fn revive_buffers(value: Variant) -> Variant {
    match value {
        Variant::Object(map) => {
            if map.len() == 2
                && map.get("type").and_then(Variant::as_str) == Some("Buffer")
                && let Some(Variant::Array(items)) = map.get("data")
                && let Some(data) = items
                    .iter()
                    .map(|item| item.as_u64().and_then(|n| u8::try_from(n).ok()))
                    .collect::<Option<Vec<u8>>>()
            {
                return Variant::bytes(data);
            }
            Variant::Object(map.into_iter().map(|(k, v)| (k, revive_buffers(v))).collect())
        }
        Variant::Array(items) => Variant::Array(items.into_iter().map(revive_buffers).collect()),
        other => other,
    }
}

/// Los almacenes disponibles, por nombre. Sin configurar nada hay uno solo,
/// `memory`, en memoria. Una copia comparte los mismos almacenes: así el
/// contexto sobrevive a un nuevo despliegue.
#[derive(Clone)]
pub struct ContextStores {
    stores: Vec<(String, Arc<dyn ContextStorage>)>,
    default: usize,
}

impl Default for ContextStores {
    fn default() -> Self {
        Self::new("memory", MemoryStorage::default())
    }
}

impl ContextStores {
    /// Empieza con un almacén, que queda como predeterminado.
    pub fn new(name: &str, storage: impl ContextStorage + 'static) -> Self {
        ContextStores { stores: vec![(name.to_string(), Arc::new(storage))], default: 0 }
    }

    /// Añade un almacén (o reemplaza el que tenga ese nombre).
    pub fn with(mut self, name: &str, storage: impl ContextStorage + 'static) -> Self {
        let storage: Arc<dyn ContextStorage> = Arc::new(storage);
        match self.stores.iter_mut().find(|(n, _)| n == name) {
            Some(slot) => slot.1 = storage,
            None => self.stores.push((name.to_string(), storage)),
        }
        self
    }

    /// Elige el almacén predeterminado, el que se usa cuando no se dice otro.
    pub fn with_default(mut self, name: &str) -> Result<Self> {
        self.default = self
            .stores
            .iter()
            .position(|(n, _)| n == name)
            .ok_or_else(|| anyhow!("no hay ningún almacén de contexto llamado «{name}»"))?;
        Ok(self)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.stores.iter().map(|(name, _)| name.as_str())
    }

    pub fn default_name(&self) -> &str {
        &self.stores[self.default].0
    }

    /// `None` o `"default"` es el predeterminado, como en Node-RED.
    fn find(&self, name: Option<&str>) -> Result<&Arc<dyn ContextStorage>> {
        match name {
            None | Some("default") => Ok(&self.stores[self.default].1),
            Some(name) => self
                .stores
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, storage)| storage)
                .ok_or_else(|| anyhow!("almacén de contexto desconocido: «{name}»")),
        }
    }

    /// Acceso a un ámbito, en el almacén predeterminado.
    pub fn scope(self: &Arc<Self>, scope: impl Into<Arc<str>>) -> Context {
        Context {
            storage: self.stores[self.default].1.clone(),
            stores: self.clone(),
            scope: scope.into(),
            parents: Arc::default(),
        }
    }

    /// Guarda lo pendiente en todos los almacenes. Devuelve el primer error,
    /// pero intenta guardar todos.
    pub fn flush(&self) -> Result<()> {
        let mut first = Ok(());
        for (name, storage) in &self.stores {
            if let Err(e) = storage.flush() {
                let e = e.context(format!("almacén de contexto «{name}»"));
                if first.is_ok() {
                    first = Err(e);
                }
            }
        }
        first
    }
}

/// Acceso a un ámbito de un almacén.
#[derive(Clone)]
pub struct Context {
    stores: Arc<ContextStores>,
    storage: Arc<dyn ContextStorage>,
    scope: Arc<str>,
    /// Los flujos a los que llega `$parent.`, de dentro afuera: solo los tiene
    /// el contexto `flow` de un subflujo.
    parents: Arc<[String]>,
}

impl Context {
    /// Admite rutas, como los mensajes: `contador`, `config.limites[0]`.
    /// En un subflujo, `$parent.contador` es del flujo que lo contiene.
    pub fn get(&self, path: &str) -> Option<Variant> {
        let (scope, path) = self.follow(path)?;
        self.storage.get(scope, path)
    }

    /// Fuera de un subflujo no hay `$parent.`: como en Node-RED, no se guarda.
    pub fn set(&self, path: &str, value: impl Into<Variant>) -> Result<()> {
        match self.follow(path) {
            Some((scope, path)) => self.storage.set(scope, path, value.into()),
            None => Ok(()),
        }
    }

    pub fn remove(&self, path: &str) -> Option<Variant> {
        let (scope, path) = self.follow(path)?;
        self.storage.remove(scope, path)
    }

    /// El ámbito y la clave a los que lleva una ruta con `$parent.` delante.
    fn follow<'a>(&'a self, path: &'a str) -> Option<(&'a str, &'a str)> {
        if !path.starts_with("$parent") {
            return Some((&self.scope, path));
        }
        let mut found = (&*self.scope, path);
        let mut parents = self.parents.iter();
        while let Some(rest) = found.1.strip_prefix("$parent.") {
            found = (parents.next()?, rest);
        }
        (found.1 != "$parent").then_some(found)
    }

    pub fn keys(&self) -> Vec<String> {
        self.storage.keys(&self.scope)
    }

    /// El mismo ámbito en otro almacén (`None` o `"default"`: el predeterminado).
    pub fn store(&self, name: Option<&str>) -> Result<Context> {
        if name.is_none() {
            return Ok(self.clone());
        }
        Ok(Context {
            storage: self.stores.find(name)?.clone(),
            stores: self.stores.clone(),
            scope: self.scope.clone(),
            parents: self.parents.clone(),
        })
    }
}

/// Los tres ámbitos que ve un nodo, y sus variables de entorno.
#[derive(Clone)]
pub struct Scopes {
    pub node: Context,
    pub flow: Context,
    pub global: Context,
    pub env: Env,
}

impl Scopes {
    pub fn new(stores: &Arc<ContextStores>, node_id: &str, flow_id: &str) -> Self {
        Scopes {
            node: stores.scope(format!("node:{node_id}")),
            flow: stores.scope(format!("flow:{flow_id}")),
            global: stores.scope("global"),
            env: Env::default(),
        }
    }

    /// Los de un nodo que está en un subflujo, si lo está.
    pub(crate) fn with_env(mut self, env: &Env) -> Self {
        self.flow.parents = env.outer_flows().map(|id| format!("flow:{id}")).collect();
        self.env = env.clone();
        self
    }

    pub fn get(&self, scope: Scope) -> &Context {
        match scope {
            Scope::Node => &self.node,
            Scope::Flow => &self.flow,
            Scope::Global => &self.global,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Node,
    Flow,
    Global,
}

/// Una clave de contexto tal como se escribe en la configuración de los
/// nodos: `contador`, o `#:(file)::contador` para elegir el almacén.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextKey {
    pub store: Option<String>,
    pub path: String,
}

impl ContextKey {
    pub fn parse(raw: &str) -> Result<Self> {
        let (store, path) = match raw.strip_prefix("#:(").and_then(|rest| rest.split_once(")::")) {
            Some((store, path)) if !store.is_empty() && !store.contains(char::is_whitespace) => {
                (Some(store.to_string()), path)
            }
            _ => (None, raw),
        };
        parse_path(path)?;
        Ok(ContextKey { store, path: path.to_string() })
    }

    /// El ámbito ya situado en el almacén que corresponde a la clave.
    pub fn context(&self, scopes: &Scopes, scope: Scope) -> Result<Context> {
        scopes.get(scope).store(self.store.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant;

    #[test]
    fn keys_with_store() {
        let key = ContextKey::parse("#:(file)::a.b[0]").unwrap();
        assert_eq!(key.store.as_deref(), Some("file"));
        assert_eq!(key.path, "a.b[0]");
        let key = ContextKey::parse("contador").unwrap();
        assert_eq!(key.store, None);
        assert!(ContextKey::parse("").is_err());
    }

    #[test]
    fn scopes_are_separate_and_stores_too() {
        let stores = Arc::new(ContextStores::default().with("otro", MemoryStorage::default()));
        let a = Scopes::new(&stores, "n1", "pestaña1");
        let b = Scopes::new(&stores, "n2", "pestaña1");
        let c = Scopes::new(&stores, "n3", "pestaña2");
        a.flow.set("x", 1).unwrap();
        a.global.set("g", "hola").unwrap();
        a.node.set("propio", true).unwrap();
        assert_eq!(b.flow.get("x"), Some(variant!(1)));
        assert_eq!(c.flow.get("x"), None);
        assert_eq!(c.global.get("g"), Some(variant!("hola")));
        assert_eq!(b.node.get("propio"), None);

        let otro = a.flow.store(Some("otro")).unwrap();
        assert_eq!(otro.get("x"), None);
        otro.set("x", 2).unwrap();
        assert_eq!(b.flow.get("x"), Some(variant!(1)));
        assert_eq!(b.flow.store(Some("default")).unwrap().get("x"), Some(variant!(1)));
        assert!(a.flow.store(Some("nada")).is_err());
    }

    #[test]
    fn file_storage_round_trip() {
        let dir = std::env::temp_dir().join(format!("ferrored-ctx-{}", fastrand::u64(..)));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("contexto.json");

        let storage = FileStorage::open(&path).unwrap();
        storage.set("global", "n", variant!(3)).unwrap();
        storage.set("flow:t1", "datos.bin", Variant::bytes(&b"hola"[..])).unwrap();
        storage.flush().unwrap();
        assert!(path.exists());

        let again = FileStorage::open(&path).unwrap();
        assert_eq!(again.get("global", "n"), Some(variant!(3)));
        assert_eq!(again.get("flow:t1", "datos.bin"), Some(Variant::bytes(&b"hola"[..])));

        // Sin cambios no se vuelve a escribir.
        fs::remove_file(&path).unwrap();
        again.flush().unwrap();
        assert!(!path.exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
