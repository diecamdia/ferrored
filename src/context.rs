//! Contexto: datos que los nodos guardan entre mensajes, en memoria.
//!
//! Hay un ámbito por nodo, uno por pestaña (`flow`) y uno común (`global`).
//! Los valores se copian al leer y al escribir: modificar un objeto leído no
//! cambia lo guardado hasta que se vuelve a escribir. Los bytes son la
//! excepción barata: su copia comparte los datos.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::Result;
use crate::msg::{get_path, remove_path, set_path};
use crate::variant::{Object, Variant};

#[derive(Default)]
pub struct ContextStore {
    scopes: Mutex<HashMap<String, Object>>,
}

impl ContextStore {
    pub(crate) fn scope(self: &Arc<Self>, scope: String) -> Context {
        Context { store: self.clone(), scope }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Object>> {
        // Un pánico con el cerrojo tomado no deja los datos a medias: se sigue.
        self.scopes.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Acceso a uno de los ámbitos del almacén.
#[derive(Clone)]
pub struct Context {
    store: Arc<ContextStore>,
    scope: String,
}

impl Context {
    /// Admite rutas, como los mensajes: `contador`, `config.limites[0]`.
    pub fn get(&self, path: &str) -> Option<Variant> {
        let scopes = self.store.lock();
        get_path(scopes.get(&self.scope)?, path).cloned()
    }

    pub fn set(&self, path: &str, value: impl Into<Variant>) -> Result<()> {
        let mut scopes = self.store.lock();
        set_path(scopes.entry(self.scope.clone()).or_default(), path, value.into())
    }

    pub fn remove(&self, path: &str) -> Option<Variant> {
        let mut scopes = self.store.lock();
        remove_path(scopes.get_mut(&self.scope)?, path)
    }

    pub fn keys(&self) -> Vec<String> {
        let scopes = self.store.lock();
        scopes
            .get(&self.scope)
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default()
    }
}
