//! `exec`: ejecuta un comando del sistema, como el nodo del núcleo de
//! Node-RED. En modo `exec` lo pasa a un shell y espera a que termine; en modo
//! `spawn` lo lanza sin shell y envía su salida según llega. Por la primera
//! salida va stdout, por la segunda stderr y por la tercera el código de
//! retorno.
//!
//! Va tras la feature `exec`, que no está en las de por defecto: da acceso a
//! la máquina a quien pueda desplegar flujos.

mod group;

use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use regex::Regex;
use rustix::process::Signal;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tracing::debug;

use self::group::{Group, Groups, signal_by_name, signal_name};
use super::trigger::js_string;
use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::{Msg, parse_path};
use crate::runtime::{Node, NodeContext};
use crate::value::to_js_string;
use crate::variant;
use crate::variant::{Object, Variant};

/// Bytes de stdout o de stderr que admite el modo `exec`: el valor por
/// defecto de `execMaxBufferSize` en Node-RED.
const MAX_BUFFER: usize = 10_000_000;

/// Lo que se lee de una vez en modo `spawn`: como mucho, un mensaje.
const CHUNK: usize = 64 * 1024;

/// Al parar, lo que se espera a que los procesos terminen con SIGTERM antes
/// de mandarles SIGKILL, y después a que desaparezcan.
const GRACE: Duration = Duration::from_secs(3);

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    command: String,
    #[serde(default)]
    append: String,
    #[serde(default, deserialize_with = "property")]
    addpay: Option<String>,
    #[serde(default, rename = "useSpawn", deserialize_with = "lenient::opt_bool")]
    use_spawn: Option<bool>,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    timer: Option<f64>,
    /// Solo cuenta en Windows; aquí se comprueba y nada más.
    #[serde(default, rename = "winHide", deserialize_with = "lenient::opt_bool")]
    _win_hide: Option<bool>,
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    oldrc: Option<bool>,
}

/// `addpay`: la propiedad que se añade al comando, o, en los flujos antiguos,
/// si se añade el payload. Si falta, se añade (ver [`build`]).
fn property<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    match Value::deserialize(d)? {
        Value::Bool(true) => Ok(Some("payload".to_string())),
        Value::Bool(false) | Value::Null => Ok(Some(String::new())),
        Value::String(name) => Ok(Some(name)),
        other => Err(serde::de::Error::custom(format!(
            "se esperaba una propiedad, no {other}"
        ))),
    }
}

struct Exec {
    command: String,
    append: String,
    /// La propiedad del mensaje que se añade; vacía si ninguna.
    property: String,
    /// Cómo se parte el comando en palabras, en modo `spawn`.
    words: Option<Regex>,
    shell: &'static str,
    timer: Option<Duration>,
    old_code: bool,
    groups: Arc<Groups>,
}

/// Construye el nodo `exec` a partir de su configuración de flows.json.
pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let property = c.addpay.unwrap_or_else(|| "payload".to_string());
    if !property.is_empty() {
        parse_path(&property).context("propiedad que se añade al comando")?;
    }
    let timer = match c.timer {
        None | Some(0.0) => None,
        Some(seconds) => Some(
            Duration::try_from_secs_f64(seconds)
                .map_err(|_| anyhow!("tiempo máximo no válido: {seconds}"))?,
        ),
    };
    let words = match c.use_spawn {
        Some(true) => Some(Regex::new(r#"(?:[^\s"]+|"[^"]*")+"#)?),
        _ => None,
    };
    let bash = cfg!(target_os = "linux") && Path::new("/bin/bash").exists();
    Ok(Box::new(Exec {
        command: c.command.trim().to_string(),
        append: c.append.trim().to_string(),
        property,
        words,
        shell: if bash { "/bin/bash" } else { "/bin/sh" },
        timer,
        old_code: c.oldrc.unwrap_or(false),
        groups: Arc::default(),
    }))
}

#[async_trait]
impl Node for Exec {
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        if let Some(signal) = msg.get("kill") {
            return self.kill(signal, msg.get("pid"), ctx).await;
        }
        let line = self.line(&msg);
        debug!("[{}] {line}", ctx.label());
        let mut command = match &self.words {
            Some(words) => {
                let mut words = words.find_iter(&line).map(|word| unquoted(word.as_str()));
                let Some(program) = words.next() else {
                    bail!("no hay ningún comando que ejecutar");
                };
                let mut command = Command::new(program);
                command.args(words);
                command
            }
            None if line.is_empty() => bail!("no hay ningún comando que ejecutar"),
            None => {
                let mut command = Command::new(self.shell);
                command.arg("-c").arg(&line);
                command
            }
        };
        let spawned = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn();
        let child = match spawned {
            Ok(child) => child,
            Err(e) => {
                let code = e.raw_os_error().filter(|_| cannot_run(&e));
                let Some(code) = code.filter(|_| self.words.is_some()) else {
                    return Err(anyhow!(e).context("no se pudo ejecutar el comando"));
                };
                // Como en Node.js, el error del sistema es un código negativo.
                finish_spawn(msg, Some(-code), None, self.old_code, ctx).await;
                return Ok(());
            }
        };
        let pid = child.id().and_then(|pid| i32::try_from(pid).ok());
        let pid = pid.ok_or_else(|| anyhow!("el comando no tiene pid"))?;
        let running = Running {
            group: Group::new(pid, &self.groups),
            child,
            groups: self.groups.clone(),
            ctx: ctx.clone(),
            old_code: self.old_code,
        };
        // En su propia tarea: mientras tanto pueden llegar un `msg.kill` u
        // otros mensajes, cada uno con su proceso.
        let timer = self.timer;
        let line = self.words.is_none().then_some(line);
        ctx.spawn(running.run(msg, line, timer));
        Ok(())
    }

    async fn stop(&mut self, ctx: &NodeContext) -> Result<()> {
        self.groups.closing.cancel();
        self.groups.signal_all(Signal::Term);
        let finished = tokio::time::timeout(GRACE, self.groups.finished());
        if finished.await.is_err() {
            self.groups.signal_all(Signal::Kill);
            // Si se agota, lo que quede ya está muerto y sin recoger por
            // quien lo heredara.
            let _ = tokio::time::timeout(GRACE, self.groups.finished()).await;
        }
        ctx.status(variant!({})).await;
        Ok(())
    }
}

impl Exec {
    /// El comando, con la propiedad del mensaje y lo que se añade detrás.
    fn line(&self, msg: &Msg) -> String {
        let mut line = self.command.clone();
        if !self.property.is_empty()
            && let Some(value) = msg.get(&self.property)
        {
            line.push(' ');
            line.push_str(&js_string(value));
        }
        if !self.append.is_empty() {
            line.push(' ');
            line.push_str(&self.append);
        }
        line
    }

    /// `msg.kill`: manda una señal al proceso `msg.pid` o, sin él, al único
    /// que haya.
    async fn kill(&self, signal: &Variant, pid: Option<&Variant>, ctx: &NodeContext) -> Result<()> {
        let name = signal.as_str().unwrap_or_default().to_uppercase();
        let name = if name.starts_with("SIG") {
            name.as_str()
        } else {
            "SIGTERM"
        };
        let signal = signal_by_name(name).ok_or_else(|| anyhow!("no existe la señal «{name}»"))?;
        let running = self.groups.commands();
        let target = match (pid, running.as_slice()) {
            (Some(pid), all) => {
                let pid = to_js_string(pid);
                all.iter().copied().find(|p| p.to_string() == pid)
            }
            (None, [only]) => Some(*only),
            (None, _) => None,
        };
        if let Some(pid) = target {
            self.groups.signal(pid, signal);
            ctx.status(dot("red", "killed")).await;
        }
        Ok(())
    }
}

/// Una palabra del comando, sin las comillas que la envuelvan.
fn unquoted(word: &str) -> &str {
    word.strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(word)
}

/// Los errores al lanzar un comando que Node.js da como código de retorno.
fn cannot_run(error: &io::Error) -> bool {
    use rustix::io::Errno;
    let codes = [
        Errno::ACCESS,
        Errno::AGAIN,
        Errno::MFILE,
        Errno::NFILE,
        Errno::NOENT,
    ];
    let code = error.raw_os_error();
    codes.iter().any(|known| Some(known.raw_os_error()) == code)
}

fn dot(fill: &str, text: &str) -> Variant {
    variant!({"fill": fill, "shape": "dot", "text": text})
}

fn number(code: Option<i32>) -> Variant {
    code.map_or(Variant::Null, Variant::from)
}

/// Texto si es UTF-8 y, si no, bytes.
fn text_or_bytes(data: Vec<u8>) -> Variant {
    match String::from_utf8(data) {
        Ok(text) => Variant::String(text),
        Err(e) => Variant::Bytes(e.into_bytes().into()),
    }
}

/// Un comando en marcha.
struct Running {
    /// Va antes que `child`: al soltarlos, primero muere el grupo entero.
    group: Group,
    child: Child,
    groups: Arc<Groups>,
    ctx: NodeContext,
    old_code: bool,
}

impl Running {
    /// Atiende al comando hasta que termina, y luego a lo que haya dejado en
    /// marcha. `line` es el comando en modo `exec`.
    async fn run(mut self, msg: Msg, line: Option<String>, timer: Option<Duration>) {
        let (pid, groups) = (self.group.pid, self.groups.clone());
        let limit = async {
            match timer {
                Some(limit) => tokio::time::sleep(limit).await,
                None => std::future::pending().await,
            }
        };
        {
            let work = self.attend(msg, line);
            tokio::pin!(work);
            tokio::select! {
                _ = &mut work => {}
                _ = limit => {
                    groups.signal(pid, Signal::Term);
                    work.await;
                }
            }
        }
        self.group.emptied().await;
    }

    async fn attend(&mut self, msg: Msg, line: Option<String>) {
        let status = dot("blue", &format!("pid:{}", self.group.pid));
        self.ctx.status(status).await;
        // El comando se queda con la entrada abierta, como en Node-RED.
        let _stdin = self.child.stdin.take();
        if let Some(line) = line {
            let (out, err, outcome) = collect(&mut self.child, &self.group).await;
            self.group.command_finished();
            if !self.groups.closing.is_cancelled() {
                let error = failure(outcome, &line, &err);
                finish_exec(msg, out, err, error, self.old_code, &self.ctx).await;
            }
            return;
        }
        let (out, err) = (self.child.stdout.take(), self.child.stderr.take());
        tokio::join!(self.forward(out, 0, &msg), self.forward(err, 1, &msg));
        let status = self.child.wait().await.ok();
        self.group.command_finished();
        if !self.groups.closing.is_cancelled() {
            let code = status.and_then(|status| status.code());
            let signal = status.and_then(|status| status.signal());
            finish_spawn(msg, code, signal, self.old_code, &self.ctx).await;
        }
    }

    /// Envía por una salida, según llega, lo que escribe el comando.
    async fn forward(&self, pipe: Option<impl AsyncRead + Unpin>, port: usize, msg: &Msg) {
        let Some(mut pipe) = pipe else { return };
        let mut chunk = vec![0; CHUNK];
        while let Ok(n @ 1..) = pipe.read(&mut chunk).await {
            if self.groups.closing.is_cancelled() {
                continue;
            }
            let mut msg = msg.clone();
            let data = chunk.get(..n).unwrap_or_default().to_vec();
            if msg.set("payload", text_or_bytes(data)).is_ok() {
                self.ctx.send_to(port, msg).await;
            }
        }
    }
}

/// Cómo ha acabado un comando en modo `exec`.
enum Outcome {
    Finished(io::Result<ExitStatus>),
    /// Ha escrito demasiado por esa salida.
    Overflow(&'static str),
}

/// Recoge todo lo que escribe el comando y espera a que termine. Si escribe
/// demasiado, lo mata.
async fn collect(child: &mut Child, group: &Group) -> (Vec<u8>, Vec<u8>, Outcome) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let read = tokio::try_join!(
        read_all(child.stdout.take(), &mut out, "stdout"),
        read_all(child.stderr.take(), &mut err, "stderr"),
    );
    if read.is_err() {
        group.signal(Signal::Term);
    }
    let status = child.wait().await;
    let outcome = match read {
        Ok(_) => Outcome::Finished(status),
        Err(name) => Outcome::Overflow(name),
    };
    (out, err, outcome)
}

async fn read_all(
    pipe: Option<impl AsyncRead + Unpin>,
    data: &mut Vec<u8>,
    name: &'static str,
) -> Result<(), &'static str> {
    let Some(mut pipe) = pipe else { return Ok(()) };
    while let Ok(1..) = pipe.read_buf(data).await {
        if data.len() > MAX_BUFFER {
            data.truncate(MAX_BUFFER);
            return Err(name);
        }
    }
    Ok(())
}

/// El error de Node.js `{code, message, signal}`, si el comando no ha ido bien.
fn failure(outcome: Outcome, line: &str, stderr: &[u8]) -> Option<Object> {
    let mut error = Object::new();
    let mut set = |key: &str, value: Variant| error.insert(key.to_string(), value);
    match outcome {
        Outcome::Overflow(name) => {
            set("code", "ERR_CHILD_PROCESS_STDIO_MAXBUFFER".into());
            set(
                "message",
                format!("{name} maxBuffer length exceeded").into(),
            );
        }
        Outcome::Finished(Err(e)) => {
            set("code", number(e.raw_os_error()));
            set("message", e.to_string().into());
        }
        Outcome::Finished(Ok(status)) if status.success() => return None,
        Outcome::Finished(Ok(status)) => {
            let stderr = String::from_utf8_lossy(stderr);
            set("code", number(status.code()));
            set(
                "message",
                format!("Command failed: {line}\n{stderr}").into(),
            );
            if let Some(signal) = status.signal() {
                set("signal", signal_name(signal).into());
            }
        }
    }
    Some(error)
}

/// Envía el resultado del modo `exec`, por las tres salidas a la vez.
async fn finish_exec(
    msg: Msg,
    out: Vec<u8>,
    err: Vec<u8>,
    error: Option<Object>,
    old_code: bool,
    ctx: &NodeContext,
) {
    let status = match error.as_ref().map(|error| error.get("code")) {
        None => variant!({}),
        Some(None | Some(Variant::Null)) => dot("red", "killed"),
        Some(Some(code)) => dot("red", &format!("error:{}", to_js_string(code))),
    };
    ctx.status(status).await;

    let code = match error {
        Some(error) => Some(Variant::Object(error)),
        None if old_code => None,
        None => Some(variant!({"code": 0})),
    };
    let result = |code: Option<&Variant>, payload: Variant| {
        let mut msg = msg.clone();
        msg.set("payload", payload).ok()?;
        if let Some(code) = code {
            msg.set("rc", code.clone()).ok()?;
        }
        Some(msg)
    };
    let third = code.clone().and_then(|code| result(None, code));
    let second = (!err.is_empty()).then(|| result(code.as_ref(), text_or_bytes(err)));
    let first = result(code.as_ref(), text_or_bytes(out));
    for (port, msg) in [first, second.flatten(), third].into_iter().enumerate() {
        if let Some(msg) = msg {
            ctx.send_to(port, msg).await;
        }
    }
}

/// Envía el código de retorno del modo `spawn`.
async fn finish_spawn(
    mut msg: Msg,
    code: Option<i32>,
    signal: Option<i32>,
    old_code: bool,
    ctx: &NodeContext,
) {
    let status = match code {
        None => dot("red", "killed"),
        Some(code @ ..0) => dot("red", &format!("rc:{code}")),
        Some(code) => dot("yellow", &format!("rc:{code}")),
    };
    ctx.status(status).await;
    let mut payload = number(code);
    if !old_code {
        payload = Variant::Object(Object::from_iter([("code".to_string(), payload)]));
        if let (Variant::Object(payload), Some(signal)) = (&mut payload, signal) {
            payload.insert("signal".into(), signal_name(signal).into());
        }
    }
    if msg.set("payload", payload).is_ok() {
        ctx.send_to(2, msg).await;
    }
}
