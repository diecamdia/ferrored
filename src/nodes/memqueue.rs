//! `memqueue in`, `memqueue out`, `memqueue ack` y `memqueue resend`: una cola en
//! memoria, como node-red-contrib-memory-queue (3.0.0).
//!
//! La cola es el nodo de configuración `memory-queue`, que comparten todos los
//! que la usan. `in` guarda una copia de cada mensaje; `out` saca el primero
//! y no saca otro hasta que un `ack` lo quita; `resend` lo vuelve a sacar.
//!
//! Quien mueve la cola (un `in` o un `ack`) no espera a lo que hay detrás del
//! `out`: le deja el mensaje y lo envía la tarea del propio `out`. Si no, un
//! flujo que vuelve del `out` al `ack` podría esperarse a sí mismo.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context as _, Result};
use async_trait::async_trait;
use serde::Deserialize;
use tokio::sync::Notify;

use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::variant;

/// El nodo de configuración `memory-queue`.
#[derive(Clone, Deserialize)]
struct Settings {
    /// Cuántos mensajes caben; vacío, 0 o negativo es sin límite.
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    size: Option<f64>,
    /// Con la cola llena, quitar el más viejo en vez de rechazar el nuevo.
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    discard: Option<bool>,
}

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    queue: String,
}

/// La cola a la que apunta un nodo.
#[derive(Clone)]
struct Reference {
    id: String,
    settings: Settings,
}

impl Reference {
    fn of(cfg: &NodeConfig) -> Result<Self> {
        let id = cfg.parse::<Config>()?.queue;
        if id.is_empty() {
            anyhow::bail!("falta elegir la cola");
        }
        let queue = cfg
            .config_node(&id)
            .filter(|node| node.kind == "memory-queue")
            .with_context(|| format!("no existe la cola «{id}»"))?;
        let settings = queue
            .parse()
            .with_context(|| format!("cola «{}»", queue.label()))?;
        Ok(Reference { id, settings })
    }

    /// La cola, que crea el primero que la pide.
    fn open(&self, ctx: &NodeContext) -> Arc<Queue> {
        ctx.shared(&format!("memory-queue:{}", self.id), || Queue {
            size: self
                .settings
                .size
                .filter(|size| *size > 0.0)
                .unwrap_or(f64::INFINITY),
            discard: self.settings.discard.unwrap_or(false),
            state: Mutex::default(),
        })
    }
}

struct Queue {
    size: f64,
    discard: bool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    messages: VecDeque<Msg>,
    /// El primero ya ha salido y se espera su `ack`.
    waiting: bool,
    /// Los `memqueue out`, por id.
    outs: HashMap<String, Arc<Mailbox>>,
}

/// Lo que un `memqueue out` tiene que enviar.
#[derive(Default)]
struct Mailbox {
    messages: Mutex<VecDeque<Msg>>,
    /// Hay algo que enviar o ha cambiado lo que hay en la cola.
    changed: Notify,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl State {
    /// Saca el primero de la cola, si hay alguno, por todos los `out`.
    fn emit(&mut self) {
        self.waiting = !self.messages.is_empty();
        if let Some(first) = self.messages.front() {
            for out in self.outs.values() {
                lock(&out.messages).push_back(first.clone());
            }
        }
    }

    fn notify(&self) {
        self.outs.values().for_each(|out| out.changed.notify_one());
    }
}

impl Queue {
    /// Guarda un mensaje; `false` si no cabe.
    fn push(&self, msg: Msg) -> bool {
        let mut state = lock(&self.state);
        if state.messages.len() as f64 >= self.size {
            if !self.discard {
                return false;
            }
            state.messages.pop_front();
        }
        state.messages.push_back(msg);
        if state.messages.len() == 1 && !state.waiting {
            state.emit();
        }
        state.notify();
        true
    }

    /// Saca otra vez el primero; con `acked`, lo quita antes y saca el siguiente.
    fn next(&self, acked: bool) {
        let mut state = lock(&self.state);
        if acked {
            state.messages.pop_front();
        }
        state.emit();
        state.notify();
    }

    /// Apunta un `out`. Los nodos arrancan a la vez: si ya ha salido un
    /// mensaje, este también lo recibe.
    fn subscribe(&self, id: &str) -> Arc<Mailbox> {
        let mailbox = Arc::new(Mailbox::default());
        let mut state = lock(&self.state);
        if state.waiting {
            lock(&mailbox.messages).extend(state.messages.front().cloned());
        }
        state.outs.insert(id.to_string(), mailbox.clone());
        mailbox.changed.notify_one();
        mailbox
    }

    fn len(&self) -> usize {
        lock(&self.state).messages.len()
    }
}

/// `memqueue in`.
struct Push(Reference);

pub fn build_in(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    Ok(Box::new(Push(Reference::of(cfg)?)))
}

#[async_trait]
impl Node for Push {
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        let stored = self.0.open(ctx).push(msg.clone());
        ctx.status(if stored {
            variant!({"fill": "green", "shape": "dot", "text": "msg enqueued"})
        } else {
            variant!({"fill": "red", "shape": "ring", "text": "queue full"})
        })
        .await;
        ctx.send(msg).await;
        Ok(())
    }
}

/// `memqueue out`.
struct Out(Reference);

pub fn build_out(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    Ok(Box::new(Out(Reference::of(cfg)?)))
}

#[async_trait]
impl Node for Out {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        let queue = self.0.open(ctx);
        let mailbox = queue.subscribe(ctx.id());
        let node = ctx.clone();
        ctx.spawn(async move {
            let mut shown = None;
            loop {
                mailbox.changed.notified().await;
                loop {
                    let length = queue.len();
                    if shown != Some(length) {
                        shown = Some(length);
                        let fill = if length > 0 { "yellow" } else { "green" };
                        let text = format!("{length} in queue");
                        node.status(variant!({"fill": fill, "shape": "dot", "text": text}))
                            .await;
                    }
                    let Some(msg) = lock(&mailbox.messages).pop_front() else {
                        break;
                    };
                    node.send(msg).await;
                }
            }
        });
        Ok(())
    }

    async fn on_msg(&mut self, _msg: Msg, _ctx: &NodeContext) -> Result<()> {
        // No tiene entrada.
        Ok(())
    }
}

/// `memqueue ack` y `memqueue resend`.
struct Next {
    queue: Reference,
    acked: bool,
}

pub fn build_ack(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let queue = Reference::of(cfg)?;
    Ok(Box::new(Next { queue, acked: true }))
}

pub fn build_resend(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let queue = Reference::of(cfg)?;
    Ok(Box::new(Next {
        queue,
        acked: false,
    }))
}

#[async_trait]
impl Node for Next {
    async fn on_msg(&mut self, _msg: Msg, ctx: &NodeContext) -> Result<()> {
        self.queue.open(ctx).next(self.acked);
        Ok(())
    }
}
