//! `cronplus`: varias programaciones cron en un solo nodo, que se añaden, paran
//! y arrancan con mensajes, como node-red-contrib-cron-plus (3.2.0).
//!
//! Las programaciones fijas vienen en `options`; las demás llegan en
//! `msg.payload` con la orden `add`. Una sola tarea espera a la más próxima. Si
//! lo que hay detrás del nodo se satura, ese disparo sale tarde y los que se
//! pierdan mientras tanto no se recuperan, igual que en `inject`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use chrono::{DateTime, Local, SecondsFormat, TimeZone, Utc};
use croner::Cron;
use croner::parser::{CronParser, Seconds, Year};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::Notify;
use tokio::time::{Instant, sleep};

use super::template::is_truthy;
use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::{Msg, parse_path};
use crate::runtime::{Node, NodeContext};
use crate::value::{TypedValue, to_js_string};
use crate::variant;
use crate::variant::{Object, Variant};

/// Cada cuánto se mira, como mucho, si el reloj del sistema ha cambiado.
const STEP: Duration = Duration::from_secs(30);
/// Un salto del reloj mayor que este recoloca todas las programaciones.
const CLOCK_JUMP_MS: i64 = 5000;

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    options: Option<Vec<Value>>,
    #[serde(default, rename = "outputField")]
    output_field: String,
    #[serde(default, rename = "commandResponseMsgOutput")]
    responses: String,
    #[serde(default, rename = "timeZone")]
    time_zone: Option<String>,
    #[serde(default, rename = "storeName")]
    store: Option<String>,
    /// Lo que había antes de `storeName`.
    #[serde(
        default,
        rename = "persistDynamic",
        deserialize_with = "lenient::opt_bool"
    )]
    persist: Option<bool>,
}

/// Por qué salida va cada cosa.
#[derive(Clone, Copy)]
enum Outputs {
    One,
    /// Las respuestas a las órdenes, por la segunda.
    Two,
    /// Una por programación fija; después, las dinámicas y las respuestas.
    FanOut(usize),
}

impl Outputs {
    fn of(self, schedule: &Schedule) -> usize {
        match self {
            Self::FanOut(fixed) if schedule.dynamic => fixed,
            Self::FanOut(_) => schedule.index,
            _ => 0,
        }
    }

    fn responses(self) -> usize {
        match self {
            Self::One => 0,
            Self::Two => 1,
            Self::FanOut(fixed) => fixed + 1,
        }
    }
}

/// Lo que se envía en cada disparo.
#[derive(Clone)]
enum Payload {
    /// La información de la programación, que en otro caso va en `msg.cronplus`.
    Info,
    Value(TypedValue),
}

struct Schedule {
    name: String,
    topic: Variant,
    expression: String,
    cron: Cron,
    payload: Payload,
    /// El valor y el tipo tal como llegaron, para las respuestas.
    raw_payload: Variant,
    payload_type: String,
    limit: Option<u64>,
    count: u64,
    index: usize,
    dynamic: bool,
    modified: bool,
    /// El próximo disparo; `None` si está parada.
    next: Option<DateTime<Local>>,
}

impl Schedule {
    fn finished(&self) -> bool {
        self.limit.is_some_and(|limit| self.count >= limit)
    }

    fn start(&mut self, now: DateTime<Local>) {
        if self.finished() {
            self.count = 0;
        }
        self.next = next_after(&self.cron, now);
    }

    fn stop(&mut self, reset: bool) {
        self.next = None;
        if reset {
            self.count = 0;
        }
    }

    fn matches(&self, filter: Filter) -> bool {
        filter.dynamic.is_none_or(|dynamic| dynamic == self.dynamic)
            && filter
                .active
                .is_none_or(|active| active == self.next.is_some())
    }

    /// La configuración, como la da el nodo original.
    fn config(&self, with_state: bool) -> Object {
        let mut config = object([
            ("topic", self.topic.clone()),
            ("name", self.name.as_str().into()),
            ("index", (self.index as u64).into()),
            ("payloadType", self.payload_type.as_str().into()),
            ("payload", self.raw_payload.clone()),
            ("limit", self.limit.map_or(Variant::Null, Variant::from)),
            ("expressionType", "cron".into()),
            ("expression", self.expression.as_str().into()),
        ]);
        if with_state {
            config.extend(object([
                ("isDynamic", self.dynamic.into()),
                ("modified", self.modified.into()),
                ("isRunning", self.next.is_some().into()),
                ("count", self.count.into()),
            ]));
        }
        config
    }

    fn status(&self, now: DateTime<Local>) -> Object {
        let zone = now.format("%:z").to_string();
        // Como el original: de una parada se dice cuándo le tocaría; de una que
        // ha llegado a su límite, no.
        let next = match self.finished() {
            true => None,
            false => self.next.or_else(|| next_after(&self.cron, now)),
        };
        let when = |show: fn(DateTime<Local>) -> Variant| next.map_or(Variant::Null, show);
        object([
            (
                "type",
                if self.dynamic { "dynamic" } else { "static" }.into(),
            ),
            ("modified", false.into()),
            ("isRunning", self.next.is_some().into()),
            ("count", self.count.into()),
            ("limit", self.limit.unwrap_or(0).into()),
            (
                "nextDescription",
                next.map_or(Variant::Null, |_| until(next, now).into()),
            ),
            ("nextDate", when(iso)),
            ("nextDateTZ", when(|at| short(at).into())),
            ("timeZone", zone.as_str().into()),
            ("serverTime", iso(now)),
            ("serverTimeZone", zone.into()),
            ("description", self.cron.describe().into()),
        ])
    }

    /// La respuesta a `debug`: el estado y algo de la configuración.
    fn debug(&self, now: DateTime<Local>) -> Variant {
        let mut info = self.status(now);
        info.extend(object([
            ("name", self.name.as_str().into()),
            ("topic", self.topic.clone()),
            ("expressionType", "cron".into()),
            ("expression", self.expression.as_str().into()),
        ]));
        Variant::Object(info)
    }

    fn list(&self, now: DateTime<Local>) -> Variant {
        object([
            ("config", self.config(true).into()),
            ("status", self.status(now).into()),
        ])
        .into()
    }
}

fn object<const N: usize>(fields: [(&str, Variant); N]) -> Object {
    fields.map(|(key, value)| (key.to_string(), value)).into()
}

/// De qué programaciones habla una orden como `stop-all-dynamic`.
#[derive(Clone, Copy, Default)]
struct Filter {
    dynamic: Option<bool>,
    active: Option<bool>,
}

impl Filter {
    /// `suffix` es lo que sigue al primer guion.
    fn parse(suffix: &str) -> Option<Self> {
        let (which, kind) = match suffix.split_once('-') {
            Some((which, kind)) => (which, Some(kind)),
            None => (suffix, None),
        };
        Some(Self {
            active: match which {
                "all" => None,
                "active" => Some(true),
                "inactive" => Some(false),
                _ => return None,
            },
            dynamic: match kind {
                None => None,
                Some("dynamic") => Some(true),
                Some("static") => Some(false),
                Some(_) => return None,
            },
        })
    }
}

/// Lee una expresión de 5 campos, de 6 (con los segundos delante) o de 7 (con el año detrás).
fn parse_cron(text: &str) -> Result<Cron> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    CronParser::builder()
        .seconds(Seconds::Optional)
        .year(Year::Optional)
        .build()
        .parse(&text)
        .map_err(|e| {
            anyhow!("expresión cron no válida «{text}» (las fechas sueltas no se admiten): {e}")
        })
}

fn next_after<Tz: TimeZone>(cron: &Cron, after: DateTime<Tz>) -> Option<DateTime<Tz>> {
    cron.find_next_occurrence(&after, false).ok()
}

fn iso(at: DateTime<Local>) -> Variant {
    at.with_timezone(&Utc)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
        .into()
}

/// Una fecha como la enseña el nodo original: `Dec 30, 2026, 22:07:30 GMT+1`.
fn short<Tz: TimeZone>(at: DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let offset = at.format("%:z").to_string();
    let zone = match offset.split_once(':') {
        Some(("+00", "00")) => "UTC".to_string(),
        Some((hours, minutes)) => {
            let (sign, hours) = hours.split_at(1);
            let hours = hours.trim_start_matches('0');
            let hours = if hours.is_empty() { "0" } else { hours };
            let minutes = match minutes {
                "00" => String::new(),
                minutes => format!(":{minutes}"),
            };
            format!("GMT{sign}{hours}{minutes}")
        }
        None => offset,
    };
    format!("{} {zone}", at.format("%b %d, %Y, %H:%M:%S"))
}

/// Cuánto falta: `in 2 hours 5 seconds`.
fn until<Tz: TimeZone>(next: Option<DateTime<Tz>>, now: DateTime<Tz>) -> String {
    let Some(next) = next else {
        return "Never".to_string();
    };
    let ms = (next - now).num_milliseconds().max(0);
    if ms < 1000 {
        return format!("in {ms} milliseconds");
    }
    let mut left = ms / 1000;
    let mut text = "in".to_string();
    for (unit, seconds) in [
        ("year", 31_536_000),
        ("day", 86_400),
        ("hour", 3600),
        ("minute", 60),
        ("second", 1),
    ] {
        let count = left / seconds;
        left %= seconds;
        if count > 0 {
            let plural = if count == 1 { "" } else { "s" };
            text.push_str(&format!(" {count} {unit}{plural}"));
        }
    }
    text
}

/// El texto de una propiedad; vacío si no está o es `null`.
fn text(options: &Object, key: &str) -> String {
    match options.get(key) {
        None | Some(Variant::Null) => String::new(),
        Some(value) => to_js_string(value),
    }
}

fn number(options: &Object, key: &str) -> Option<u64> {
    let n = match options.get(key)? {
        Variant::Number(n) => n.as_f64()?,
        Variant::String(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    (n >= 0.0).then_some(n as u64)
}

fn parse_payload(options: &Object) -> Result<(Payload, Variant, String)> {
    let raw = options.get("payload").cloned().unwrap_or(Variant::Null);
    let mut kind = text(options, "payloadType");
    if kind.is_empty() {
        // `type` es como se llamaba antes.
        kind = text(options, "type");
    }
    if kind.is_empty() {
        let has_text = raw.as_str().is_some_and(|s| !s.is_empty());
        kind = if has_text { "str" } else { "default" }.to_string();
    }
    let payload = match (kind.as_str(), &raw) {
        ("default", _) => Payload::Info,
        ("date", _) => Payload::Value(TypedValue::Date),
        ("bin", Variant::Bytes(_)) => Payload::Value(TypedValue::Const(raw.clone())),
        ("json", Variant::Object(_) | Variant::Array(_)) => {
            Payload::Value(TypedValue::Const(raw.clone()))
        }
        ("jsonata", _) => bail!("el payload no puede ser una expresión JSONata"),
        ("str" | "num" | "bool" | "json" | "bin" | "flow" | "global" | "env", _) => {
            let value = TypedValue::parse(&raw.to_json(), &kind).context("payload")?;
            Payload::Value(value)
        }
        (other, _) => bail!("tipo de payload no válido: «{other}»"),
    };
    Ok((payload, raw, kind))
}

/// Lee una programación, de `options` o de una orden `add`. Sale parada.
fn parse_schedule(options: &Object, index: usize, dynamic: bool) -> Result<Schedule> {
    let mut name = text(options, "name");
    if name.is_empty() && !dynamic {
        name = text(options, "topic");
        if name.is_empty() {
            name = format!("schedule{}", index + 1);
        }
    }
    if name.is_empty() {
        bail!("a la programación le falta el nombre (name)");
    }
    let parse = || -> Result<Schedule> {
        match text(options, "expressionType").as_str() {
            "" | "cron" => {}
            kind @ ("solar" | "lunar" | "sunrise" | "sunset") => {
                bail!("las programaciones solares y lunares no se admiten («{kind}»)")
            }
            "dates" => bail!("las programaciones por fechas no se admiten, solo expresiones cron"),
            other => bail!("tipo de programación no válido: «{other}»"),
        }
        let mut expression = text(options, "expression");
        if expression.is_empty() {
            if dynamic {
                bail!("falta la expresión cron (expression)");
            }
            expression = "0 * * * * * *".to_string();
        }
        let (payload, raw_payload, payload_type) = parse_payload(options)?;
        let topic = options.get("topic").filter(|topic| is_truthy(topic));
        let limit = number(options, "limit").filter(|limit| *limit > 0);
        let count = number(options, "count").unwrap_or(0);
        Ok(Schedule {
            name: name.clone(),
            topic: topic.cloned().unwrap_or_else(|| name.as_str().into()),
            cron: parse_cron(&expression)?,
            expression,
            payload,
            raw_payload,
            payload_type,
            limit,
            count: limit.map_or(count, |limit| count.min(limit)),
            index,
            dynamic,
            modified: false,
            next: None,
        })
    };
    parse().with_context(|| format!("programación «{name}»"))
}

/// Las programaciones que están en marcha y lo que cambia con ellas.
struct State {
    schedules: Vec<Schedule>,
    /// Cuándo se cambia el estado «Done…» por el del próximo disparo.
    refresh_status: Option<Instant>,
}

struct Cronplus {
    state: Mutex<State>,
    changed: Notify,
    outputs: Outputs,
    output_field: String,
}

pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    if let Some(zone) = c.time_zone.filter(|zone| !zone.trim().is_empty()) {
        bail!(
            "la zona horaria «{zone}» no se admite: se usa la del sistema (déjala vacía y, si \
             hace falta, arranca ferrored con la variable TZ)"
        );
    }
    let persists = match c.store {
        Some(store) => !store.is_empty(),
        None => c.persist.unwrap_or(false),
    };
    if persists {
        bail!("guardar las programaciones entre arranques no se admite (campo «Save State»)");
    }
    let schedules = c
        .options
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(index, options)| match Variant::from(options) {
            Variant::Object(options) => {
                let mut schedule = parse_schedule(&options, index, false)?;
                if !starts_stopped(&options) && !schedule.finished() {
                    schedule.start(Local::now());
                }
                Ok(schedule)
            }
            _ => bail!("la programación {} no es un objeto", index + 1),
        })
        .collect::<Result<Vec<_>>>()?;
    let outputs = match c.responses.as_str() {
        "" | "output1" => Outputs::One,
        "output2" => Outputs::Two,
        "fanOut" => Outputs::FanOut(schedules.len()),
        other => bail!("salida de las respuestas no válida: «{other}»"),
    };
    let output_field = match c.output_field.as_str() {
        "" => "payload".to_string(),
        field => field.to_string(),
    };
    parse_path(&output_field)?;
    Ok(Box::new(Handle(Arc::new(Cronplus {
        state: Mutex::new(State {
            schedules,
            refresh_status: None,
        }),
        changed: Notify::new(),
        outputs,
        output_field,
    }))))
}

fn starts_stopped(options: &Object) -> bool {
    options.get("dontStartTheTask") == Some(&Variant::Bool(true))
}

struct Handle(Arc<Cronplus>);

#[async_trait]
impl Node for Handle {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        // Entre leer la configuración y arrancar puede haber pasado un rato.
        self.0.reschedule();
        self.0.show_next(ctx).await;
        let (node, ctx2) = (self.0.clone(), ctx.clone());
        ctx.spawn(async move { node.run(&ctx2).await });
        Ok(())
    }

    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        let result = self.0.input(msg, ctx).await;
        self.0.changed.notify_one();
        result
    }
}

/// Las órdenes que se pueden dar solo con `msg.topic` y llevan el nombre de la
/// programación en `msg.payload`.
const NAMED: [&str; 11] = [
    "trigger", "status", "list", "export", "stop", "pause", "start", "remove", "delete", "debug",
    "describe",
];

/// Una orden: qué hacer y con cuáles.
fn split_command(command: &str) -> Option<(&str, Option<Filter>)> {
    if matches!(command, "clear" | "next" | "add" | "update") || NAMED.contains(&command) {
        return Some((command, None));
    }
    let (action, suffix) = command.split_once('-')?;
    let filter = Filter::parse(suffix)?;
    let only_all = matches!(action, "stop" | "pause" | "start");
    if action == "describe" || !NAMED.contains(&action) || only_all && filter.active.is_some() {
        return None;
    }
    Some((action, Some(filter)))
}

/// La orden que va en `msg.topic`, si lo es. `add`, `update` y `describe`
/// necesitan más datos y solo valen en `msg.payload`.
fn topic_command(msg: &Msg) -> Option<(String, bool)> {
    let topic = msg.get("topic")?.as_str()?;
    if matches!(topic, "add" | "update" | "describe") {
        return None;
    }
    let (_, filter) = split_command(topic)?;
    let named = filter.is_none() && !matches!(topic, "clear" | "next");
    Some((topic.to_string(), named))
}

impl Cronplus {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Vuelve a calcular el próximo disparo de las que están en marcha.
    fn reschedule(&self) {
        let now = Local::now();
        for schedule in &mut self.lock().schedules {
            if schedule.next.is_some() {
                schedule.next = next_after(&schedule.cron, now);
            }
        }
    }

    /// Espera a cada disparo y lo envía.
    async fn run(&self, ctx: &NodeContext) {
        let mut clock = (Instant::now(), Local::now());
        loop {
            let (instant, now) = (Instant::now(), Local::now());
            let elapsed = (instant - clock.0).as_millis() as i64;
            let jump = (now - clock.1).num_milliseconds() - elapsed;
            clock = (instant, now);
            if jump.abs() >= CLOCK_JUMP_MS {
                self.reschedule();
                self.show_next(ctx).await;
            }

            if self.fire_due(now, ctx).await {
                continue;
            }
            let refresh = self.lock().refresh_status;
            if refresh.is_some_and(|at| at <= instant) {
                self.show_next(ctx).await;
                continue;
            }

            let next = self.lock().schedules.iter().filter_map(|s| s.next).min();
            let mut wait = STEP;
            if let Some(next) = next {
                // Un pelo de más: si no, a veces despierta un instante antes.
                let left = (next - Local::now()).to_std().unwrap_or_default();
                wait = wait.min(left + Duration::from_millis(1));
            }
            if let Some(at) = refresh {
                wait = wait.min(at - instant);
            }
            tokio::select! {
                _ = sleep(wait) => {}
                _ = self.changed.notified() => {}
            }
        }
    }

    /// Dispara la programación más atrasada, si a alguna le ha llegado la hora.
    async fn fire_due(&self, now: DateTime<Local>, ctx: &NodeContext) -> bool {
        let fired = {
            let mut state = self.lock();
            let due = state
                .schedules
                .iter_mut()
                .filter(|s| s.next.is_some_and(|next| next <= now))
                .min_by_key(|s| s.next);
            let Some(schedule) = due else {
                return false;
            };
            let at = schedule.next.unwrap_or(now);
            schedule.count += 1;
            schedule.next =
                next_after(&schedule.cron, at.max(now)).filter(|_| !schedule.finished());
            let port = self.outputs.of(schedule);
            (port, self.message(schedule, at, false, ctx))
        };
        self.emit(fired, ctx).await;
        true
    }

    /// El mensaje de un disparo.
    fn message(
        &self,
        schedule: &Schedule,
        at: DateTime<Local>,
        manual: bool,
        ctx: &NodeContext,
    ) -> Result<Msg> {
        let info = object([
            ("triggerTimestamp", at.timestamp_millis().into()),
            ("status", schedule.status(Local::now()).into()),
            ("config", schedule.config(false).into()),
        ]);
        let mut msg = Msg::new();
        msg.set("topic", schedule.topic.clone())?;
        if manual {
            msg.set("manualTrigger", true)?;
        }
        msg.set("scheduledEvent", !manual)?;
        let value = match &schedule.payload {
            Payload::Info => info.into(),
            Payload::Value(value) => {
                msg.set("cronplus", info)?;
                value.eval(&msg, ctx.scopes())?
            }
        };
        msg.set(&self.output_field, value)?;
        Ok(msg)
    }

    async fn emit(&self, (port, msg): (usize, Result<Msg>), ctx: &NodeContext) {
        match msg {
            Ok(msg) => ctx.send_to(port, msg).await,
            Err(e) => {
                ctx.error(&format!("{e:#}"), Some(Msg::new())).await;
                return;
            }
        }
        let now = Local::now();
        let shape = {
            let mut state = self.lock();
            let next = next_schedule(&state.schedules);
            let soon = next
                .and_then(|s| s.next)
                .is_some_and(|next| (next - now).num_seconds() < 5);
            let shape = shape(next);
            state.refresh_status = (!soon).then(|| Instant::now() + Duration::from_secs(4));
            shape
        };
        let text = format!("Done: {}", short(now));
        ctx.status(variant!({"fill": "green", "shape": shape, "text": text}))
            .await;
    }

    /// Pone de estado cuál es el próximo disparo.
    async fn show_next(&self, ctx: &NodeContext) {
        let status = {
            let mut state = self.lock();
            state.refresh_status = None;
            let next = next_schedule(&state.schedules);
            let shape = shape(next);
            match next.and_then(|s| Some((s, s.next?))) {
                Some((schedule, at)) => {
                    let text = format!("{}: {}", schedule.name, short(at));
                    variant!({"fill": "blue", "shape": shape, "text": text})
                }
                None if state.schedules.is_empty() => variant!({}),
                None => variant!({"fill": "grey", "shape": shape, "text": "All stopped"}),
            }
        };
        ctx.status(status).await;
    }

    async fn input(&self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        let empty = |key: &str| !msg.get(key).is_some_and(is_truthy);
        // Sin payload ni topic es como pulsar el botón: dispara la primera.
        if empty("payload") && empty("topic") {
            let fired = {
                let state = self.lock();
                state.schedules.first().map(|schedule| {
                    let port = self.outputs.of(schedule);
                    (port, self.message(schedule, Local::now(), true, ctx))
                })
            };
            let Some(fired) = fired else {
                ctx.status(
                    variant!({"fill": "grey", "shape": "dot", "text": "Nothing to trigger"}),
                )
                .await;
                bail!("no hay ninguna programación que disparar");
            };
            self.emit(fired, ctx).await;
            return Ok(());
        }

        let commands: VecDeque<Variant> = match topic_command(&msg) {
            Some((command, true)) => {
                let name = msg.get("payload").and_then(Variant::as_str);
                let Some(name) = name.filter(|name| !name.is_empty()) else {
                    bail!(
                        "la orden «{command}» espera el nombre de la programación en msg.payload"
                    );
                };
                [variant!({"command": command, "name": name})].into()
            }
            Some((command, false)) => [variant!({"command": command})].into(),
            None => match msg.get("payload") {
                Some(Variant::Array(list)) => list.iter().cloned().collect(),
                Some(one @ Variant::Object(_)) => [one.clone()].into(),
                // Como el original, no hace caso a lo que no es una orden.
                _ => return Ok(()),
            },
        };
        for command in commands {
            let Variant::Object(options) = &command else {
                continue;
            };
            let name = text(options, "command");
            if name.is_empty() {
                continue;
            }
            // Una orden que falla no deja sin hacer las siguientes.
            if let Err(e) = self.command(&name, options, &msg, ctx).await {
                ctx.error(&format!("{e:#}"), Some(msg.clone())).await;
            }
        }
        Ok(())
    }

    async fn command(
        &self,
        command: &str,
        options: &Object,
        msg: &Msg,
        ctx: &NodeContext,
    ) -> Result<()> {
        let (action, filter) =
            split_command(command).ok_or_else(|| anyhow!("orden desconocida: «{command}»"))?;
        // Con filtro, las que lo cumplen; sin él, la que se llama así.
        let name = text(options, "name");
        let is_target = |schedule: &Schedule| match filter {
            Some(filter) => schedule.matches(filter),
            None => schedule.name == name,
        };
        let now = Local::now();

        let answer = match action {
            "add" | "update" => {
                self.add(options, now)?;
                None
            }
            "clear" => {
                self.lock().schedules.clear();
                None
            }
            "remove" | "delete" => {
                self.lock().schedules.retain(|s| !is_target(s));
                None
            }
            "start" | "stop" | "pause" => {
                let mut state = self.lock();
                for schedule in state.schedules.iter_mut().filter(|s| is_target(s)) {
                    match action {
                        "start" => schedule.start(now),
                        _ => schedule.stop(action == "stop"),
                    }
                }
                None
            }
            "trigger" => {
                let fired: Vec<_> = {
                    let state = self.lock();
                    let targets = state.schedules.iter().filter(|s| is_target(s));
                    targets
                        .map(|s| (self.outputs.of(s), self.message(s, now, true, ctx)))
                        .collect()
                };
                if filter.is_none() && fired.is_empty() {
                    bail!("no hay ninguna programación «{name}» que disparar");
                }
                for one in fired {
                    self.emit(one, ctx).await;
                }
                return Ok(());
            }
            "describe" => Some(Answer::Result(describe(options, now)?)),
            "next" => Some(Answer::Payload(self.next_info(now))),
            _ => {
                let info = |s: &Schedule| match action {
                    "debug" => s.debug(now),
                    "export" => Variant::Object(s.config(false)),
                    _ => s.list(now),
                };
                let found: Vec<Variant> = {
                    let state = self.lock();
                    let targets = state.schedules.iter().filter(|s| is_target(s));
                    targets.map(info).collect()
                };
                let result = match filter {
                    Some(_) => Some(Variant::from(found)),
                    None => found.into_iter().next(),
                };
                Some(match (result, action) {
                    (Some(result), "debug") => Answer::Payload(result),
                    (Some(result), _) => Answer::Result(result),
                    (None, "debug") => bail!("no hay ninguna programación «{name}»"),
                    (None, _) => Answer::NotFound,
                })
            }
        };

        match answer {
            None => self.show_next(ctx).await,
            Some(answer) => {
                let reply = |result: Variant| {
                    object([("command", options.clone().into()), ("result", result)]).into()
                };
                let mut msg = msg.clone();
                let payload = match answer {
                    Answer::Payload(payload) => payload,
                    Answer::Result(result) => reply(result),
                    Answer::NotFound => {
                        msg.set("error", format!("{name} not found"))?;
                        reply(variant!({}))
                    }
                };
                msg.set("payload", payload)?;
                ctx.send_to(self.outputs.responses(), msg).await;
            }
        }
        Ok(())
    }

    /// Añade una programación o cambia la que se llama igual, que conserva la cuenta.
    fn add(&self, options: &Object, now: DateTime<Local>) -> Result<()> {
        let mut schedule = parse_schedule(options, 0, true)?;
        let mut state = self.lock();
        let old = state.schedules.iter().position(|s| s.name == schedule.name);
        let old = old.map(|at| state.schedules.remove(at));
        schedule.index = state.schedules.len();
        if let Some(old) = old {
            schedule.modified = true;
            schedule.dynamic = old.dynamic;
            if !matches!(options.get("count"), Some(Variant::Number(_))) {
                schedule.count = old.count;
            }
            if matches!(self.outputs, Outputs::FanOut(_)) {
                schedule.index = old.index;
            }
        }
        if !starts_stopped(options) && !schedule.finished() {
            schedule.start(now);
        }
        state.schedules.push(schedule);
        Ok(())
    }

    /// La respuesta a `next`; un objeto vacío si no hay ninguna en marcha.
    fn next_info(&self, now: DateTime<Local>) -> Variant {
        let state = self.lock();
        let Some((schedule, at)) = next_schedule(&state.schedules).and_then(|s| Some((s, s.next?)))
        else {
            return variant!({});
        };
        object([
            ("name", schedule.name.as_str().into()),
            ("topic", schedule.topic.clone()),
            ("next", iso(at)),
            ("nextLocal", short(at).into()),
            ("timeZone", now.format("%:z").to_string().into()),
            ("when", schedule.cron.describe().into()),
            ("msUntil", (at - now).num_milliseconds().max(0).into()),
            ("description", until(Some(at), now).into()),
        ])
        .into()
    }
}

/// Lo que se contesta a una orden.
enum Answer {
    /// En `msg.payload.result`.
    Result(Variant),
    /// En `msg.payload`, sin más.
    Payload(Variant),
    NotFound,
}

/// La que se disparará antes.
fn next_schedule(schedules: &[Schedule]) -> Option<&Schedule> {
    schedules
        .iter()
        .filter(|s| s.next.is_some())
        .min_by_key(|s| s.next)
}

/// Un anillo si la próxima es dinámica; un punto si es fija o no hay.
fn shape(next: Option<&Schedule>) -> &'static str {
    if next.is_some_and(|s| s.dynamic) {
        "ring"
    } else {
        "dot"
    }
}

/// La respuesta a `describe`: cuándo se dispararía una expresión.
fn describe(options: &Object, now: DateTime<Local>) -> Result<Variant> {
    for key in ["time", "timeZone"] {
        if options.get(key).is_some_and(is_truthy) {
            bail!("la orden «describe» no admite «{key}»");
        }
    }
    let kind = text(options, "expressionType");
    if !matches!(kind.as_str(), "" | "cron") {
        bail!("la orden «describe» solo admite expresiones cron, no «{kind}»");
    }
    let Ok(cron) = parse_cron(&text(options, "expression")) else {
        return Ok(variant!({"description": "Invalid expression", "prettyNext": "Never"}));
    };
    let dates = std::iter::successors(next_after(&cron, now), |at| next_after(&cron, *at));
    let dates: Vec<_> = dates.take(5).collect();
    let next = dates.first().copied();
    Ok(object([
        ("description", cron.describe().into()),
        ("nextDate", next.map_or(Variant::Null, iso)),
        ("prettyNext", until(next, now).into()),
        (
            "nextDates",
            dates.into_iter().map(iso).collect::<Vec<_>>().into(),
        ),
    ])
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<chrono::FixedOffset> {
        DateTime::parse_from_rfc3339(text).unwrap()
    }

    fn next(expression: &str, after: &str) -> Option<String> {
        next_after(&parse_cron(expression).unwrap(), at(after)).map(|at| at.to_rfc3339())
    }

    #[test]
    fn expressions() {
        let now = "2026-12-30T21:07:30+01:00";
        // Seis campos, con espacios de más, y siete.
        for (expression, expected) in [
            ("0 */5  * * * *", "2026-12-30T21:10:00+01:00"),
            (" 15 30 6  * * 1-5 ", "2026-12-31T06:30:15+01:00"),
            ("*/20 * * * * *", "2026-12-30T21:07:40+01:00"),
            ("0 * * * * * *", "2026-12-30T21:08:00+01:00"),
            ("0 0 0 1 1 * 2030", "2030-01-01T00:00:00+01:00"),
            ("30 8 * * *", "2026-12-31T08:30:00+01:00"),
            ("@hourly", "2026-12-30T22:00:00+01:00"),
        ] {
            let got = next(expression, now);
            assert_eq!(got.as_deref(), Some(expected), "{expression}");
        }
        // Nunca llega, y no se queda buscando.
        assert_eq!(next("0 0 0 30 2 *", now), None);
        for bad in ["", "* * *", "61 * * * * *", "2026-12-31T10:00:00Z"] {
            assert!(parse_cron(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn texts() {
        let now = at("2026-12-30T22:07:30+01:00");
        assert_eq!(short(now), "Dec 30, 2026, 22:07:30 GMT+1");
        let india = at("2026-01-02T03:04:05+05:30");
        assert_eq!(short(india), "Jan 02, 2026, 03:04:05 GMT+5:30");
        let utc = at("2026-01-02T03:04:05Z");
        assert_eq!(short(utc), "Jan 02, 2026, 03:04:05 UTC");

        let next = at("2027-01-01T00:08:31+01:00");
        assert_eq!(until(Some(next), now), "in 1 day 2 hours 1 minute 1 second");
        assert_eq!(until(Some(now), now), "in 0 milliseconds");
        assert_eq!(until(None, now), "Never");
    }

    #[test]
    fn commands() {
        assert!(split_command("stop").unwrap().1.is_none());
        let filter = split_command("list-active-static").unwrap().1.unwrap();
        assert_eq!((filter.dynamic, filter.active), (Some(false), Some(true)));
        for bad in [
            "",
            "stop-active",
            "clear-all",
            "list-",
            "describe-all",
            "hola",
        ] {
            assert!(split_command(bad).is_none(), "{bad}");
        }
    }
}
