//! Lo que hacen las pantallas: conectar, irse y cambiar de página. Lo cuenta el
//! servidor de cada panel y lo mandan al flujo `ui-control` y `ui-event`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::Result;
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tracing::warn;

use super::check_place;
use super::layout::text;
use super::store::Store;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::variant::Variant;

/// Lo que espera a un nodo, como mucho.
const MAX_WAITING: usize = 256;

/// Una página en una pantalla.
#[derive(Clone)]
pub struct View {
    /// Su puesto en el menú, desde 0.
    pub index: usize,
    pub name: String,
    /// El nombre de cada pestaña que puede tener, por su id.
    pub tabs: HashMap<String, String>,
    /// El nodo entero y la consulta de la dirección, para `ui-event`.
    pub payload: Value,
}

#[derive(Clone)]
pub enum Act {
    Connect,
    Lost,
    /// De una página a otra; `from`, ninguna si acaba de abrir el panel.
    Page {
        from: Option<Arc<View>>,
        to: Arc<View>,
    },
    /// La pestaña que enseña, de la página en la que está.
    Tab {
        of: Arc<View>,
        tab: Tab,
    },
}

/// Una pestaña: su id y su puesto entre las que se ven, desde 0.
#[derive(Clone)]
pub struct Tab {
    pub id: String,
    pub index: usize,
}

/// Lo que ha hecho una pantalla.
#[derive(Clone)]
pub struct Seen {
    pub act: Act,
    /// Lo que va en `msg._client`.
    pub client: Variant,
}

/// Quién mira cada panel, y quién quiere saberlo.
#[derive(Default)]
pub struct Screens(Mutex<State>);

#[derive(Default)]
struct State {
    /// Las conectadas, por su `socketId`: su panel y lo que han hecho. Un nodo
    /// que arranca después también tiene que enterarse.
    open: HashMap<String, (String, Vec<Seen>)>,
    /// Los nodos que escuchan y el panel de cada uno.
    watchers: Vec<(String, mpsc::Sender<Seen>)>,
}

impl Screens {
    pub fn of(ctx: &NodeContext) -> Arc<Screens> {
        ctx.shared("panel:screens", Screens::default)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Lo que hacen las pantallas del panel `base` desde que se desplegó.
    pub fn watch(&self, base: &str) -> mpsc::Receiver<Seen> {
        let (sender, receiver) = mpsc::channel(MAX_WAITING);
        let mut state = self.lock();
        let open = state.open.values().filter(|(of, _)| of == base);
        for seen in open.flat_map(|(_, seen)| seen) {
            let _ = sender.try_send(seen.clone());
        }
        state.watchers.push((base.to_string(), sender));
        receiver
    }

    /// Cuenta lo que ha hecho una pantalla.
    pub fn tell(&self, base: &str, screen: &str, seen: Seen) {
        let mut state = self.lock();
        match &seen.act {
            Act::Connect => {
                let entry = (base.to_string(), vec![seen.clone()]);
                state.open.insert(screen.to_string(), entry);
            }
            Act::Lost => {
                state.open.remove(screen);
            }
            Act::Page { to, .. } => {
                if let Some((_, known)) = state.open.get_mut(screen) {
                    known.truncate(1);
                    let act = Act::Page {
                        from: None,
                        to: to.clone(),
                    };
                    known.push(Seen {
                        act,
                        ..seen.clone()
                    });
                }
            }
            Act::Tab { .. } => {
                if let Some((_, known)) = state.open.get_mut(screen) {
                    known.truncate(2);
                    known.push(seen.clone());
                }
            }
        }
        for (_, watcher) in state.watchers.iter().filter(|(of, _)| of == base) {
            if watcher.try_send(seen.clone()).is_err() {
                warn!("panel: el flujo no da abasto con lo que hacen las pantallas");
            }
        }
    }
}

/// Manda al flujo lo que `describe` saca de cada cosa que hace una pantalla.
pub fn report(base: &str, ctx: &NodeContext, describe: impl Fn(&Act) -> Vec<Msg> + Send + 'static) {
    let mut seen = Screens::of(ctx).watch(base);
    let own = ctx.clone();
    ctx.spawn(async move {
        while let Some(Seen { act, client }) = seen.recv().await {
            for mut msg in describe(&act) {
                // `_client` siempre se puede poner en un mensaje recién hecho.
                if client != Variant::Null && msg.set("_client", client.clone()).is_err() {
                    continue;
                }
                own.send(msg).await;
            }
        }
    });
}

/// Un mensaje con estas propiedades.
pub fn message(fields: Value) -> Msg {
    match fields.into() {
        Variant::Object(fields) => Msg::from_object(fields),
        payload => Msg::with_payload(payload),
    }
}

/// `ui-event`: qué páginas se abren y se dejan.
struct Views(String);

pub fn build_event(cfg: &NodeConfig, _store: &Arc<Store>) -> Result<Box<dyn Node>> {
    check_place(cfg)?;
    Ok(Box::new(Views(text(cfg, "ui").to_string())))
}

#[async_trait]
impl Node for Views {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        report(&self.0, ctx, |act| {
            let Act::Page { from, to } = act else {
                return Vec::new();
            };
            let event = |topic: &str, view: &View| {
                message(json!({"topic": topic, "payload": view.payload}))
            };
            let left = from.as_ref().map(|from| event("$pageleave", from));
            left.into_iter().chain([event("$pageview", to)]).collect()
        });
        Ok(())
    }

    async fn on_msg(&mut self, _msg: Msg, _ctx: &NodeContext) -> Result<()> {
        Ok(())
    }
}
