//! `batch`: agrupa mensajes en secuencias nuevas (con su `msg.parts`), como
//! el nodo del núcleo de Node-RED: por número de mensajes, quizá con solape
//! entre un grupo y el siguiente; por intervalos de tiempo, o juntando en
//! una sola las secuencias de varios topics.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use serde::Deserialize;
use tokio::sync::Notify;
use tokio::time::{Instant, MissedTickBehavior, interval_at};

use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::to_js_string;
use crate::variant;
use crate::variant::{Object, Variant};

/// El intervalo más largo que admite `setInterval`, en segundos (unos 24 días).
const MAX_INTERVAL: f64 = 2_147_483.647;

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    mode: String,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    count: Option<f64>,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    overlap: Option<f64>,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    interval: Option<f64>,
    #[serde(
        default,
        rename = "allowEmptySequence",
        deserialize_with = "lenient::opt_bool"
    )]
    allow_empty: Option<bool>,
    #[serde(
        default,
        rename = "honourParts",
        deserialize_with = "lenient::opt_bool"
    )]
    honour_parts: Option<bool>,
    #[serde(default)]
    topics: Vec<Topic>,
}

#[derive(Deserialize)]
struct Topic {
    #[serde(default)]
    topic: String,
}

/// Construye el nodo `batch` a partir de su configuración de flows.json.
pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    Ok(match c.mode.as_str() {
        "" | "count" => {
            let count = whole(c.count, 1)
                .filter(|n| *n > 0)
                .ok_or_else(|| anyhow!("número de mensajes no válido"))?;
            let overlap = whole(c.overlap, 0).ok_or_else(|| anyhow!("solape no válido"))?;
            if count <= overlap {
                bail!(
                    "el solape ({overlap}) tiene que ser menor que el número de mensajes ({count})"
                );
            }
            Box::new(ByCount {
                count,
                overlap,
                honour_parts: c.honour_parts.unwrap_or(false),
                pending: Vec::new(),
            })
        }
        "interval" => {
            let seconds = c.interval.unwrap_or(0.0);
            if !(seconds > 0.0 && seconds <= MAX_INTERVAL) {
                bail!("intervalo no válido: {seconds} s");
            }
            Box::new(ByInterval {
                // `setInterval` no baja de 1 ms.
                period: Duration::from_secs_f64(seconds.max(0.001)),
                allow_empty: c.allow_empty.unwrap_or(false),
                pending: Arc::default(),
                restart: Arc::default(),
            })
        }
        "concat" => {
            let topics: Vec<String> = c.topics.into_iter().map(|t| t.topic).collect();
            Box::new(Concat {
                pending: topics
                    .iter()
                    .map(|t| (t.clone(), VecDeque::new()))
                    .collect(),
                topics,
            })
        }
        other => bail!("modo de batch no soportado todavía: «{other}»"),
    })
}

/// Un número entero no negativo; `default` si está vacío.
fn whole(n: Option<f64>, default: usize) -> Option<usize> {
    let Some(n) = n else {
        return Some(default);
    };
    (n >= 0.0 && n.fract() == 0.0 && n < u32::MAX as f64).then_some(n as usize)
}

/// Un `msg.parts` que no es un objeto no se puede rellenar: el error es de
/// ese mensaje, no del grupo al que habría ido.
fn check_parts(msg: &Msg) -> Result<()> {
    match msg.get("parts") {
        None | Some(Variant::Object(_)) => Ok(()),
        Some(_) => bail!("msg.parts no es un objeto"),
    }
}

/// Convierte los mensajes en una secuencia: el id es el `_msgid` del primero
/// y se conservan los demás campos que tuviera `msg.parts`.
fn into_sequence(mut msgs: Vec<Msg>) -> Result<Vec<Msg>> {
    let count = msgs.len();
    let id = msgs
        .first()
        .and_then(|msg| msg.get("_msgid"))
        .cloned()
        .unwrap_or_default();
    for (index, msg) in msgs.iter_mut().enumerate() {
        if msg.get("parts").is_none() {
            msg.set("parts", Object::new())?;
        }
        msg.set("parts.id", id.clone())?;
        msg.set("parts.index", index)?;
        msg.set("parts.count", count)?;
    }
    Ok(msgs)
}

async fn send_all(msgs: Vec<Msg>, ctx: &NodeContext) {
    for msg in msgs {
        ctx.send(msg).await;
    }
}

/// Un grupo cada `count` mensajes.
struct ByCount {
    count: usize,
    /// Cuántos mensajes del final de un grupo empiezan también el siguiente.
    overlap: usize,
    /// Cerrar el grupo con el último mensaje de una secuencia de entrada.
    honour_parts: bool,
    pending: Vec<Msg>,
}

#[async_trait]
impl Node for ByCount {
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        if msg.get("reset").is_some() {
            self.pending.clear();
            return Ok(());
        }
        check_parts(&msg)?;
        let part = |name| msg.get(name).and_then(Variant::as_f64);
        let last = self.honour_parts
            && part("parts.index")
                .zip(part("parts.count"))
                .is_some_and(|(index, count)| index + 1.0 == count);
        self.pending.push(msg);
        if self.pending.len() < self.count && !last {
            return Ok(());
        }
        // Los que se repiten se guardan como llegaron, con su `msg.parts`.
        let keep = self.pending.len().saturating_sub(self.overlap);
        let kept = self.pending[keep..].to_vec();
        let group = std::mem::replace(&mut self.pending, kept);
        send_all(into_sequence(group)?, ctx).await;
        Ok(())
    }
}

/// Un grupo cada cierto tiempo, con lo que haya llegado.
struct ByInterval {
    period: Duration,
    /// Enviar un mensaje con `payload` nulo si no ha llegado nada.
    allow_empty: bool,
    pending: Arc<Mutex<Vec<Msg>>>,
    /// Avisa de que hay que empezar a contar el intervalo otra vez.
    restart: Arc<Notify>,
}

fn lock(pending: &Mutex<Vec<Msg>>) -> MutexGuard<'_, Vec<Msg>> {
    pending.lock().unwrap_or_else(|e| e.into_inner())
}

fn empty_sequence() -> Result<Vec<Msg>> {
    let mut msg = Msg::with_payload(Variant::Null);
    let id = format!("{:016x}", fastrand::u64(..));
    msg.set("parts", variant!({"id": id, "index": 0, "count": 1}))?;
    Ok(vec![msg])
}

#[async_trait]
impl Node for ByInterval {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        let mut ticks = interval_at(Instant::now() + self.period, self.period);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let (pending, restart) = (self.pending.clone(), self.restart.clone());
        let (allow_empty, out) = (self.allow_empty, ctx.clone());
        ctx.spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = restart.notified() => {
                        ticks.reset();
                        continue;
                    }
                    _ = ticks.tick() => {}
                }
                let msgs = std::mem::take(&mut *lock(&pending));
                let msgs = match (msgs.is_empty(), allow_empty) {
                    (true, false) => continue,
                    (true, true) => empty_sequence(),
                    (false, _) => into_sequence(msgs),
                };
                match msgs {
                    Ok(msgs) => send_all(msgs, &out).await,
                    Err(e) => out.error(&format!("{e:#}"), None).await,
                }
            }
        });
        Ok(())
    }

    async fn on_msg(&mut self, msg: Msg, _ctx: &NodeContext) -> Result<()> {
        if msg.get("reset").is_some() {
            lock(&self.pending).clear();
            self.restart.notify_one();
            return Ok(());
        }
        check_parts(&msg)?;
        lock(&self.pending).push(msg);
        Ok(())
    }
}

/// Una secuencia de cada topic, juntas y en el orden de la lista.
struct Concat {
    topics: Vec<String>,
    /// Las secuencias que han llegado de cada topic, de la más antigua a la
    /// más nueva.
    pending: HashMap<String, VecDeque<Group>>,
}

struct Group {
    id: String,
    count: Option<f64>,
    msgs: Vec<Msg>,
}

impl Group {
    fn complete(&self) -> bool {
        self.count == Some(self.msgs.len() as f64)
    }
}

#[async_trait]
impl Node for Concat {
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        if msg.get("reset").is_some() {
            self.pending.values_mut().for_each(VecDeque::clear);
            return Ok(());
        }
        // Los topics que no están en la lista se descartan.
        let Some(groups) = msg
            .get("topic")
            .and_then(Variant::as_str)
            .and_then(|topic| self.pending.get_mut(topic))
        else {
            return Ok(());
        };
        let (Some(id), Some(_), Some(count)) = (
            msg.get("parts.id"),
            msg.get("parts.index"),
            msg.get("parts.count"),
        ) else {
            bail!("el mensaje no es parte de una secuencia: falta msg.parts");
        };
        let (id, count) = (to_js_string(id), count.as_f64());
        match groups.iter_mut().find(|group| group.id == id) {
            Some(group) => group.msgs.push(msg),
            None => groups.push_back(Group {
                id,
                count,
                msgs: vec![msg],
            }),
        }
        // Sale en cuanto la secuencia más antigua de cada topic está completa.
        let ready = self
            .pending
            .values()
            .all(|groups| groups.front().is_some_and(Group::complete));
        if !ready {
            return Ok(());
        }
        let mut done: HashMap<&str, Vec<Msg>> = self
            .pending
            .iter_mut()
            .filter_map(|(topic, groups)| Some((topic.as_str(), groups.pop_front()?.msgs)))
            .collect();
        let msgs = self
            .topics
            .iter()
            .filter_map(|topic| done.remove(topic.as_str()))
            .flatten()
            .collect();
        send_all(into_sequence(msgs)?, ctx).await;
        Ok(())
    }
}
