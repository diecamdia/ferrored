//! Lo que un widget tiene en común con los demás, y cómo cambia con
//! `msg.ui_update`.
//!
//! Lo que llega en `msg.ui_update` se pone encima de la configuración del nodo y
//! se vuelve a leer todo, con las mismas comprobaciones que al desplegar: así lo
//! que la página pinta y lo que ferrored admite son siempre lo mismo.

use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Result, bail};
use serde_json::{Map, Value, json};
use tracing::warn;

use super::check_place;
use super::layout::text;
use super::store::Store;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::NodeContext;
use crate::value::TypedValue;
use crate::variant;
use crate::variant::{Object, Variant};

/// Lo que ocupa lo que se cambia con `msg.ui_update` en un widget, como mucho.
const MAX_UPDATES: usize = 200_000;
/// Los campos que son listas.
const LISTS: [&str; 4] = ["options", "dropdownOptions", "segments", "states"];
/// Los campos que son números; un número en cualquier otro es un texto.
const NUMBERS: [&str; 6] = ["min", "max", "step", "columns", "fontSize", "displayTime"];

/// Lo que cambia de un tipo de widget a otro. El valor es su configuración ya
/// leída, que `msg.ui_update` sustituye entera.
pub trait Widget: Sized + Send + Sync + 'static {
    /// Los campos que se pueden cambiar con `msg.ui_update`.
    fn updates(kind: &str) -> &'static [&'static str];

    /// Lee la configuración del nodo, o dice por qué no vale.
    fn read(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Self>;

    /// Cómo pintarlo.
    fn props(cfg: &NodeConfig) -> Value;

    /// Acaba de cambiar la configuración: aquí se conserva lo que no sale de ella.
    fn inherit(&mut self, _old: &Self) {}

    /// Adapta lo que se enseña a una configuración que puede ser otra.
    fn settle(&self, _store: &Store, _id: &str) {}
}

/// Un widget en marcha.
pub struct Live<T> {
    pub store: Arc<Store>,
    /// La configuración con la que se desplegó.
    cfg: NodeConfig,
    now: Mutex<Arc<T>>,
    topic: Option<TypedValue>,
    /// El último mensaje, sin su payload: como en Dashboard 2, lo que se manda
    /// lleva sus demás propiedades.
    last: Mutex<Object>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl<T: Widget> Live<T> {
    pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Arc<Live<T>>> {
        check_place(cfg)?;
        let topic = match (text(cfg, "topic"), text(cfg, "topicType")) {
            ("", "") => None,
            (topic, "") => Some(TypedValue::parse(&json!(topic), "str")?),
            (topic, kind) => Some(TypedValue::parse(&json!(topic), kind)?),
        };
        Ok(Arc::new(Live {
            now: Mutex::new(Arc::new(T::read(cfg, store)?)),
            store: store.clone(),
            cfg: cfg.clone(),
            topic,
            last: Mutex::default(),
        }))
    }

    /// Recupera lo que `msg.ui_update` cambió antes de este despliegue.
    pub fn start(&self, ctx: &NodeContext) {
        let updates = self.store.updates(ctx.id());
        if !updates.is_empty()
            && let Err(reason) = self.apply(updates, ctx.id())
        {
            tell(
                ctx,
                &format!("lo que cambió msg.ui_update ya no vale: {reason:#}"),
            );
            self.store.set_updates(ctx.id(), Map::new(), None);
        }
        self.now().settle(&self.store, ctx.id());
    }

    /// La configuración de ahora.
    pub fn now(&self) -> Arc<T> {
        lock(&self.now).clone()
    }

    /// La configuración con estos cambios, y cómo pintarla.
    pub fn with(&self, updates: &Map<String, Value>) -> Result<(T, Value)> {
        let mut cfg = self.cfg.clone();
        for (key, value) in updates {
            cfg.props.insert(key.clone(), value.clone());
            // El título de un indicador y el color de un aviso dependen además
            // de otro campo.
            match (cfg.kind.as_str(), key.as_str()) {
                ("ui-gauge", "label") => cfg.props.insert("title".into(), value.clone()),
                ("ui-notification", "color") => {
                    cfg.props.insert("colorDefault".into(), json!(false))
                }
                _ => None,
            };
        }
        let mut read = T::read(&cfg, &self.store)?;
        read.inherit(&self.now());
        Ok((read, T::props(&cfg)))
    }

    fn apply(&self, updates: Map<String, Value>, id: &str) -> Result<()> {
        if Value::Object(updates.clone()).to_string().len() > MAX_UPDATES {
            bail!("pasa de {MAX_UPDATES} caracteres");
        }
        let (read, props) = self.with(&updates)?;
        *lock(&self.now) = Arc::new(read);
        self.store.set_updates(id, updates, Some(props));
        Ok(())
    }

    /// Lo que todos los widgets hacen con un mensaje que llega.
    pub fn receive(&self, msg: &mut Msg, ctx: &NodeContext) {
        receive(msg, &self.store, ctx);
        if let Some(update) = msg.get("ui_update") {
            self.update(&self.understood(update, ctx), ctx);
        }
    }

    /// Lo que se puede cambiar de un `msg.ui_update`; de lo demás se avisa.
    pub fn understood(&self, update: &Variant, ctx: &NodeContext) -> Map<String, Value> {
        let mut found = Map::new();
        let Variant::Object(update) = update else {
            tell(ctx, "msg.ui_update tiene que ser un objeto");
            return found;
        };
        for (key, value) in update {
            let value = match value.to_json() {
                Value::Number(value) if !NUMBERS.contains(&key.as_str()) => {
                    json!(value.to_string())
                }
                value => value,
            };
            if !T::updates(&self.cfg.kind).contains(&key.as_str()) {
                tell(ctx, &format!("msg.ui_update.{key} no está soportado"));
            } else if LISTS.contains(&key.as_str()) && !value.is_array() {
                tell(ctx, &format!("msg.ui_update.{key} tiene que ser un array"));
            } else {
                found.insert(key.clone(), value);
            }
        }
        found
    }

    /// Cambia el widget en todas las pantallas, y en las que se abran después.
    /// Si algo no vale, no cambia nada.
    pub fn update(&self, update: &Map<String, Value>, ctx: &NodeContext) {
        let before = self.store.updates(ctx.id());
        let mut updates = before.clone();
        updates.extend(update.clone());
        if updates == before {
            return;
        }
        match self.apply(updates, ctx.id()) {
            Ok(()) => self.now().settle(&self.store, ctx.id()),
            Err(reason) => tell(ctx, &format!("msg.ui_update no vale: {reason:#}")),
        }
    }

    pub fn set_topic(&self, msg: &mut Msg, ctx: &NodeContext) -> Result<()> {
        self.set_topic_from(msg, None, ctx)
    }

    /// Igual, pero si el tema es una propiedad de un mensaje, la de `source`.
    pub fn set_topic_from(
        &self,
        msg: &mut Msg,
        source: Option<&Msg>,
        ctx: &NodeContext,
    ) -> Result<()> {
        if let Some(topic) = &self.topic {
            let topic = match topic.eval(source.unwrap_or(msg), ctx.scopes())? {
                Variant::Null => Variant::from(""),
                topic => topic,
            };
            msg.set("topic", topic)?;
        }
        Ok(())
    }

    /// Guarda las propiedades de `msg` para la próxima orden.
    pub fn remember(&self, msg: &Msg) {
        let mut last = msg.as_object().clone();
        for own in ["_msgid", "_client", "payload"] {
            last.shift_remove(own);
        }
        *lock(&self.last) = last;
    }

    /// El último mensaje guardado.
    pub fn last(&self) -> Msg {
        Msg::from_object(lock(&self.last).clone())
    }
}

/// Lo que hace con un mensaje cualquier nodo de un panel: quitar lo que es de
/// una petición HTTP y atender a `msg.enabled` y `msg.visible`.
pub fn receive(msg: &mut Msg, store: &Store, ctx: &NodeContext) {
    msg.remove("req");
    msg.remove("res");
    for key in ["enabled", "visible"] {
        if let Some(value) = msg.get(key) {
            store.set(ctx.id(), key, Value::Bool(is_on(value)));
        }
    }
}

/// `false`, 0, nada y el texto «false» apagan; lo demás enciende.
fn is_on(value: &Variant) -> bool {
    match value {
        Variant::Bool(value) => *value,
        Variant::Null => false,
        Variant::String(text) => !text.is_empty() && text != "false",
        Variant::Number(n) => n.as_f64() != Some(0.0),
        _ => true,
    }
}

/// Un aviso, como `node.warn()`: al registro y a la barra de depuración, sin
/// pasar por los `catch`.
pub fn tell(ctx: &NodeContext, text: &str) {
    warn!("[{}] {text}", ctx.label());
    ctx.publish(
        "debug",
        || variant!({"id": ctx.id(), "name": ctx.name(), "level": 30, "msg": text}),
    );
}
