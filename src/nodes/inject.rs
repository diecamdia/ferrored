//! `inject`: genera mensajes al arrancar, cada cierto tiempo, según una
//! programación tipo cron o al recibir un disparo externo (cualquier mensaje
//! en su entrada equivale a pulsar el botón).
//!
//! El editor de Node-RED guarda las tres formas de repetir así:
//!
//! - «intervalo»: `repeat` con los segundos;
//! - «intervalo entre horas»: `crontab` como `*/10 9-17 * * 1,2,3,4,5`;
//! - «a una hora concreta»: `crontab` como `30 08 * * 1,2,3,4,5`.
//!
//! El `crontab` admite cualquier expresión cron de 5 campos (o de 6, con los
//! segundos delante) y se evalúa en la hora local.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use async_trait::async_trait;
use chrono::{DateTime, Local, TimeZone};
use croner::Cron;
use croner::parser::{CronParser, Seconds};
use serde::Deserialize;
use serde_json::Value;
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep};
use tracing::{error, warn};

use crate::context::Scopes;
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

/// Cuándo se repite el disparo, después del inicial (si lo hay).
#[derive(Clone)]
enum Repeat {
    Never,
    Every(Duration),
    Cron(Arc<Cron>),
}

struct Inject {
    props: Props,
    once: Option<Duration>,
    repeat: Repeat,
}

/// Interpreta el campo `crontab` de Node-RED.
pub(crate) fn parse_crontab(text: &str) -> Result<Cron> {
    // Node-RED separa a veces los campos con más de un espacio.
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    CronParser::builder()
        .seconds(Seconds::Optional)
        .build()
        .parse(&text)
        .map_err(|e| anyhow!("expresión cron no válida «{text}»: {e}"))
}

/// El siguiente disparo estrictamente posterior a `after`.
fn next_fire<Tz: TimeZone>(cron: &Cron, after: &DateTime<Tz>) -> Option<DateTime<Tz>> {
    cron.find_next_occurrence(after, false).ok()
}

pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    // Como en Node-RED, si hay intervalo, manda el intervalo.
    let repeat = match c.repeat.filter(|s| *s > 0.0) {
        Some(secs) => Repeat::Every(seconds(secs)?),
        None if c.crontab.trim().is_empty() => Repeat::Never,
        None => Repeat::Cron(Arc::new(parse_crontab(&c.crontab)?)),
    };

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
        repeat,
    }))
}


fn seconds(s: f64) -> Result<Duration> {
    Duration::try_from_secs_f64(s).with_context(|| format!("intervalo no válido: {s} s"))
}

fn build_msg(props: &Props, scopes: &Scopes, label: &str) -> Msg {
    let mut msg = Msg::new();
    for (path, value) in props.iter() {
        let result = value.eval(&msg, scopes).and_then(|v| msg.set(path, v));
        if let Err(e) = result {
            warn!("[{label}] msg.{path}: {e:#}");
        }
    }
    msg
}

async fn fire(props: &Props, out: &NodeContext) {
    out.send(build_msg(props, out.scopes(), out.label())).await;
}

/// Espera hasta una hora del reloj. Duerme a tramos de como mucho un minuto
/// y vuelve a mirar la hora, para no desviarse si el reloj del sistema cambia.
async fn sleep_until_wall(at: DateTime<Local>) {
    const STEP: Duration = Duration::from_secs(60);
    loop {
        let Ok(left) = (at - Local::now()).to_std() else { return };
        if left.is_zero() {
            return;
        }
        sleep(left.min(STEP)).await;
    }
}

async fn run_cron(cron: &Cron, props: &Props, out: &NodeContext) {
    let mut last = Local::now();
    loop {
        // Si el reloj ha ido hacia atrás, no se repite un disparo ya hecho;
        // si se ha quedado atrás (suspensión…), no se recuperan los perdidos.
        let after = last.max(Local::now());
        let Some(next) = next_fire(cron, &after) else {
            error!("[{}] la programación cron no tiene más disparos", out.label());
            return;
        };
        sleep_until_wall(next).await;
        fire(props, out).await;
        last = next;
    }
}

#[async_trait]
impl Node for Inject {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        let (props, once, repeat, out) =
            (self.props.clone(), self.once, self.repeat.clone(), ctx.clone());
        if once.is_none() && matches!(repeat, Repeat::Never) {
            return Ok(());
        }
        ctx.spawn(async move {
            // Como en Node-RED, la repetición empieza después del disparo inicial.
            if let Some(delay) = once {
                sleep(delay).await;
                fire(&props, &out).await;
            }
            match repeat {
                Repeat::Never => {}
                Repeat::Every(every) => {
                    let mut ticks = interval_at(Instant::now() + every, every);
                    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
                    loop {
                        ticks.tick().await;
                        fire(&props, &out).await;
                    }
                }
                Repeat::Cron(cron) => run_cron(&cron, &props, &out).await,
            }
        });
        Ok(())
    }

    async fn on_msg(&mut self, _trigger: Msg, ctx: &NodeContext) -> Result<()> {
        fire(&self.props, ctx).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    fn next(cron: &str, after: &str) -> String {
        let cron = parse_crontab(cron).unwrap();
        next_fire(&cron, &at(after)).unwrap().to_rfc3339()
    }

    #[test]
    fn node_red_schedules() {
        // Sábado 12 de diciembre de 2026.
        let now = "2026-12-12T10:07:30+00:00";
        // «Intervalo entre horas»: cada 10 minutos de 9 a 17, de lunes a viernes.
        assert_eq!(next("*/10 9-17 * * 1,2,3,4,5", now), "2026-12-14T09:00:00+00:00");
        assert_eq!(
            next("*/10 9-17 * * 1,2,3,4,5", "2026-12-14T09:00:00+00:00"),
            "2026-12-14T09:10:00+00:00"
        );
        assert_eq!(
            next("*/10 9-17 * * 1,2,3,4,5", "2026-12-14T17:55:00+00:00"),
            "2026-12-15T09:00:00+00:00"
        );
        // Todos los días, cada 5 minutos.
        assert_eq!(next("*/5 * * * *", now), "2026-12-12T10:10:00+00:00");
        // «A una hora concreta», con los ceros que pone el editor.
        assert_eq!(next("30 08 * * 1,2,3,4,5", now), "2026-12-14T08:30:00+00:00");
        assert_eq!(next("00 12 * * *", now), "2026-12-12T12:00:00+00:00");
        assert_eq!(next("00 12 * * 6", now), "2026-12-12T12:00:00+00:00");
        // Domingo vale como 0 y como 7.
        assert_eq!(next("0 9 * * 0", now), "2026-12-13T09:00:00+00:00");
        assert_eq!(next("0 9 * * 7", now), "2026-12-13T09:00:00+00:00");
        // Con segundos y con espacios de más.
        assert_eq!(next("*/15  *  * * * *", now), "2026-12-12T10:07:45+00:00");
    }

    #[test]
    fn bad_crontab() {
        assert!(parse_crontab("* * *").is_err());
        assert!(parse_crontab("61 * * * *").is_err());
        assert!(parse_crontab("hola").is_err());
    }
}
