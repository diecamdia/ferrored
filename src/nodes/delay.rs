//! `delay`: retiene cada mensaje un tiempo fijo o el que indique `msg.delay`.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, sleep_until};

use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::to_number;

#[derive(Deserialize)]
struct Config {
    #[serde(default = "default_pause", rename = "pauseType")]
    pause_type: String,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    timeout: Option<f64>,
    #[serde(default, rename = "timeoutUnits")]
    timeout_units: Option<String>,
}

fn default_pause() -> String {
    "delay".to_string()
}

struct Delay {
    base: Duration,
    /// Si es `true`, `msg.delay` (en milisegundos) manda sobre el tiempo fijo.
    per_msg: bool,
    queue: Option<mpsc::UnboundedSender<(Instant, Msg)>>,
}

pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let per_msg = match c.pause_type.as_str() {
        "delay" => false,
        "delayv" => true,
        other => bail!("modo de delay no soportado todavía: «{other}»"),
    };
    let unit_secs = match c.timeout_units.as_deref().unwrap_or("seconds") {
        "milliseconds" => 0.001,
        "seconds" => 1.0,
        "minutes" => 60.0,
        "hours" => 3600.0,
        "days" => 86400.0,
        other => bail!("unidad de tiempo desconocida: «{other}»"),
    };
    let secs = c.timeout.unwrap_or(5.0) * unit_secs;
    let base = Duration::try_from_secs_f64(secs)
        .with_context(|| format!("tiempo de espera no válido: {secs} s"))?;
    Ok(Box::new(Delay { base, per_msg, queue: None }))
}

#[async_trait]
impl Node for Delay {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        if self.per_msg {
            return Ok(());
        }
        // Con espera fija, una única tarea despacha en orden de llegada: así
        // el nodo sigue aceptando mensajes y nunca los adelanta entre sí.
        let (tx, mut rx) = mpsc::unbounded_channel::<(Instant, Msg)>();
        let out = ctx.clone();
        ctx.spawn(async move {
            while let Some((due, msg)) = rx.recv().await {
                sleep_until(due).await;
                out.send(msg).await;
            }
        });
        self.queue = Some(tx);
        Ok(())
    }

    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        if let Some(queue) = &self.queue {
            let _ = queue.send((Instant::now() + self.base, msg));
            return Ok(());
        }
        // Con espera variable, cada mensaje lleva su propio temporizador.
        let wait = msg
            .get("delay")
            .map(to_number)
            .and_then(|ms| Duration::try_from_secs_f64(ms / 1000.0).ok())
            .unwrap_or(self.base);
        let out = ctx.clone();
        ctx.spawn(async move {
            sleep(wait).await;
            out.send(msg).await;
        });
        Ok(())
    }
}
