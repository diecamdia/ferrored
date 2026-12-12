//! `inject`: genera mensajes al arrancar, cada cierto tiempo o al recibir un
//! disparo externo (cualquier mensaje en su entrada equivale a pulsar el botón).

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep};
use tracing::warn;

use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::{Msg, parse_path};
use crate::runtime::{Node, NodeContext};
use crate::value::TypedValue;

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    props: Option<Vec<Prop>>,
    #[serde(default)]
    payload: Value,
    #[serde(default, rename = "payloadType")]
    payload_type: Option<String>,
    #[serde(default)]
    topic: Value,
    /// Segundos entre repeticiones.
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    repeat: Option<f64>,
    #[serde(default)]
    crontab: String,
    #[serde(default)]
    once: bool,
    #[serde(default, rename = "onceDelay", deserialize_with = "lenient::opt_f64")]
    once_delay: Option<f64>,
}

#[derive(Deserialize)]
struct Prop {
    p: String,
    #[serde(default)]
    v: Option<Value>,
    #[serde(default)]
    vt: Option<String>,
}

type Props = Arc<Vec<(String, TypedValue)>>;

struct Inject {
    props: Props,
    once: Option<Duration>,
    repeat: Option<Duration>,
}

pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    if !c.crontab.is_empty() {
        bail!("la programación tipo cron de inject no está soportada todavía");
    }

    // Sin tipo explícito, un payload vacío es la marca de tiempo (flujos antiguos).
    let payload_type = c.payload_type.clone().unwrap_or_else(|| {
        let empty = matches!(&c.payload, Value::Null) || c.payload == "";
        if empty { "date" } else { "str" }.to_string()
    });
    // Los flujos anteriores a Node-RED 1.1 no traen `props`: solo payload y topic.
    let raw_props = c.props.unwrap_or_else(|| {
        ["payload", "topic"]
            .map(|p| Prop { p: p.to_string(), v: None, vt: None })
            .into()
    });

    let mut props = Vec::new();
    for prop in raw_props {
        parse_path(&prop.p)?;
        // payload y topic guardan su valor en campos propios del nodo.
        let (raw, kind) = match (prop.p.as_str(), prop.v) {
            ("payload", None) => (c.payload.clone(), payload_type.clone()),
            ("topic", None) => (c.topic.clone(), "str".to_string()),
            (_, v) => (v.unwrap_or_default(), prop.vt.unwrap_or_else(|| "str".to_string())),
        };
        let value = TypedValue::parse(&raw, &kind).with_context(|| format!("msg.{}", prop.p))?;
        props.push((prop.p, value));
    }

    Ok(Box::new(Inject {
        props: Arc::new(props),
        once: c
            .once
            .then(|| seconds(c.once_delay.unwrap_or(0.1)))
            .transpose()?,
        repeat: c.repeat.filter(|s| *s > 0.0).map(seconds).transpose()?,
    }))
}

fn seconds(s: f64) -> Result<Duration> {
    Duration::try_from_secs_f64(s).with_context(|| format!("intervalo no válido: {s} s"))
}

fn build_msg(props: &Props, label: &str) -> Msg {
    let mut msg = Msg::new();
    for (path, value) in props.iter() {
        let v = value.eval(&msg);
        if let Err(e) = msg.set(path, v) {
            warn!("[{label}] {e:#}");
        }
    }
    msg
}

#[async_trait]
impl Node for Inject {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        let (props, once, repeat, out) = (self.props.clone(), self.once, self.repeat, ctx.clone());
        if once.is_none() && repeat.is_none() {
            return Ok(());
        }
        ctx.spawn(async move {
            if let Some(delay) = once {
                sleep(delay).await;
                out.send(build_msg(&props, out.label())).await;
            }
            if let Some(every) = repeat {
                let mut ticks = interval_at(Instant::now() + every, every);
                ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
                loop {
                    ticks.tick().await;
                    out.send(build_msg(&props, out.label())).await;
                }
            }
        });
        Ok(())
    }

    async fn on_msg(&mut self, _trigger: Msg, ctx: &NodeContext) -> Result<()> {
        ctx.send(build_msg(&self.props, ctx.label())).await;
        Ok(())
    }
}
