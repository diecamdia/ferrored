//! Nodos TCP: `tcp in` (servidor o cliente que recibe), `tcp out` (cliente,
//! servidor o respuesta a una sesión de `tcp in`) y `tcp request` (petición y
//! respuesta). Usan los mismos campos que en Node-RED, incluido el `tls`
//! que apunta a un nodo `tls-config` (con la feature `tls`).
//!
//! Las conexiones aceptadas o abiertas por un `tcp in` se apuntan en un
//! registro compartido por el despliegue, con el id que viaja en
//! `msg._session`, para que un `tcp out` en modo respuesta escriba en ellas.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, timeout_at};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext, Registry};
use crate::value::to_js_string;
use crate::variant::{Object, Variant};

/// Espera antes de reintentar una conexión perdida (`socketReconnectTime`).
const RECONNECT: Duration = Duration::from_secs(10);
/// Reconexión rápida cuando la conexión la cerró el otro extremo tras enviar
/// datos, o la cerramos nosotros con `end`.
const QUICK_RECONNECT: Duration = Duration::from_millis(20);
const READ_BUFFER: usize = 64 * 1024;

/// Ajustes de los nodos TCP que no salen del flujo: en Node-RED serían de
/// `settings.js`, como `socketTimeout`; aquí los pone quien arranca el
/// runtime.
#[derive(Debug, Clone)]
pub struct TcpSettings {
    /// Bytes que se acumulan como mucho por conexión: en un `tcp in`, a la
    /// espera del separador (modo `stream`) o del cierre (modo `single`); en
    /// un `tcp request`, hasta completar la respuesta o, con la conexión
    /// permanente, a la espera del separador. Ni el separador ni el carácter
    /// de fin cuentan. Si un mensaje o una respuesta lo supera, se descarta y
    /// se cierra la conexión. En Node-RED no hay nada equivalente.
    pub max_pending: usize,
}

impl Default for TcpSettings {
    fn default() -> Self {
        TcpSettings { max_pending: 64 * 1024 * 1024 }
    }
}

/// Registra `tcp in`, `tcp out` y `tcp request` con estos ajustes. Si ya
/// estaban registrados, los sustituye.
pub fn register(registry: &mut Registry, settings: TcpSettings) {
    let max_pending = settings.max_pending;
    registry.register("tcp in", move |cfg| build_in(cfg, &settings));
    registry.register("tcp out", build_out);
    registry.register("tcp request", move |cfg| build_request(cfg, max_pending));
}

// ---------------------------------------------------------------------------
// Piezas comunes

/// Órdenes para la tarea que escribe en una conexión.
enum Cmd {
    Write(Bytes),
    /// Escribe (si hay algo) y cierra.
    Close(Option<Bytes>),
}

type Writer = mpsc::UnboundedSender<Cmd>;

/// Una conexión, en claro o cifrada con TLS.
trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

type Conn = Box<dyn Stream>;

/// La mitad de lectura de una conexión.
type ConnReader = ReadHalf<Conn>;

/// El id del `tls-config` de un nodo; vacío es sin TLS.
fn tls_id(tls: &Value) -> Option<&str> {
    match tls {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim()),
        _ => None,
    }
}

#[cfg(not(feature = "tls"))]
const NO_TLS: &str = "TCP con TLS necesita compilar ferrored con la feature «tls» (cargo build --features tls)";

/// Abre las conexiones salientes, en claro o con TLS.
#[derive(Clone, Default)]
struct Dialer {
    #[cfg(feature = "tls")]
    tls: Option<crate::tls::Connector>,
}

impl Dialer {
    /// Según el campo `tls` del nodo.
    #[cfg(feature = "tls")]
    fn new(cfg: &NodeConfig, tls: &Value) -> Result<Self> {
        let tls = match tls_id(tls) {
            Some(id) => Some(crate::tls::TlsConfig::resolve(cfg, id)?.connector()?),
            None => None,
        };
        Ok(Dialer { tls })
    }

    /// Según el campo `tls` del nodo.
    #[cfg(not(feature = "tls"))]
    fn new(_cfg: &NodeConfig, tls: &Value) -> Result<Self> {
        if tls_id(tls).is_some() {
            bail!(NO_TLS);
        }
        Ok(Dialer::default())
    }

    async fn connect(&self, host: &str, port: u16) -> std::io::Result<Conn> {
        let tcp = TcpStream::connect((host, port)).await?;
        let _ = tcp.set_nodelay(true);
        #[cfg(feature = "tls")]
        if let Some(tls) = &self.tls {
            return Ok(Box::new(tls.connect(host, tcp).await?));
        }
        Ok(Box::new(tcp))
    }
}

/// Atiende las conexiones entrantes, en claro o con TLS.
#[derive(Clone, Default)]
struct Acceptor {
    #[cfg(feature = "tls")]
    tls: Option<tokio_rustls::TlsAcceptor>,
}

impl Acceptor {
    /// Según el campo `tls` del nodo.
    #[cfg(feature = "tls")]
    fn new(cfg: &NodeConfig, tls: &Value) -> Result<Self> {
        let tls = match tls_id(tls) {
            Some(id) => Some(crate::tls::TlsConfig::resolve(cfg, id)?.acceptor()?),
            None => None,
        };
        Ok(Acceptor { tls })
    }

    /// Según el campo `tls` del nodo.
    #[cfg(not(feature = "tls"))]
    fn new(_cfg: &NodeConfig, tls: &Value) -> Result<Self> {
        if tls_id(tls).is_some() {
            bail!(NO_TLS);
        }
        Ok(Acceptor::default())
    }

    /// Prepara una conexión aceptada (con TLS, hace el saludo).
    async fn accept(&self, tcp: TcpStream) -> std::io::Result<Conn> {
        let _ = tcp.set_nodelay(true);
        #[cfg(feature = "tls")]
        if let Some(tls) = &self.tls {
            return Ok(Box::new(tls.accept(tcp).await?));
        }
        Ok(Box::new(tcp))
    }
}

/// Conexiones de los `tcp in`, por id de sesión.
#[derive(Default)]
struct Sessions(Mutex<HashMap<String, Writer>>);

impl Sessions {
    fn of(ctx: &NodeContext) -> Arc<Sessions> {
        ctx.shared("tcp:sessions", Sessions::default)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Writer>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn session_id() -> String {
    format!("{:016x}", fastrand::u64(..))
}

/// Separa la conexión: la escritura pasa a una tarea propia que obedece las
/// órdenes del canal; la lectura se devuelve junto con un token que se
/// cancela cuando alguien pide cerrar. Cancelarlo desde fuera corta la
/// escritura en el acto, aunque el otro extremo no esté leyendo.
fn split(stream: Conn, ctx: &NodeContext) -> (ConnReader, Writer, CancellationToken) {
    let (rd, mut wr) = tokio::io::split(stream);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let closed = CancellationToken::new();
    let token = closed.clone();
    ctx.spawn(async move {
        let write = async {
            while let Some(cmd) = rx.recv().await {
                match cmd {
                    Cmd::Write(data) => {
                        if wr.write_all(&data).await.is_err() {
                            break;
                        }
                    }
                    Cmd::Close(data) => {
                        if let Some(data) = data {
                            let _ = wr.write_all(&data).await;
                        }
                        break;
                    }
                }
            }
            let _ = wr.shutdown().await;
        };
        tokio::select! {
            _ = token.cancelled() => {}
            _ = write => token.cancel(),
        }
    });
    (rd, tx, closed)
}

/// Lee un trozo. `None` al terminar la conexión (fin, error o cierre pedido).
async fn read_chunk(rd: &mut ConnReader, buf: &mut [u8], closed: &CancellationToken) -> Option<usize> {
    tokio::select! {
        _ = closed.cancelled() => None,
        read = rd.read(buf) => match read {
            Ok(0) | Err(_) => None,
            Ok(n) => Some(n),
        },
    }
}

/// El payload como bytes para escribirlo en un socket, como `Buffer.from`.
/// `None` si no hay payload.
fn payload_bytes(msg: &Msg, base64: bool) -> Result<Option<Bytes>> {
    Ok(match msg.get("payload") {
        None | Some(Variant::Null) => None,
        Some(Variant::Bytes(b)) => Some(b.clone()),
        Some(Variant::String(s)) if base64 => {
            Some(BASE64.decode(s.trim()).context("el payload no es base64 válido")?.into())
        }
        Some(other) => Some(Bytes::from(to_js_string(other))),
    })
}

/// Un puerto como número o cadena; vacío o ausente es `None`.
fn port(value: &Value) -> Result<Option<u16>> {
    match value {
        Value::Null => Ok(None),
        Value::String(s) if s.trim().is_empty() => Ok(None),
        Value::String(s) => s.trim().parse().map(Some).map_err(|_| anyhow!("puerto no válido: «{s}»")),
        Value::Number(n) => n
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| anyhow!("puerto no válido: {n}")),
        other => bail!("puerto no válido: {other}"),
    }
}

fn required_port(value: &Value) -> Result<u16> {
    port(value)?.ok_or_else(|| anyhow!("falta el puerto"))
}

/// Booleano tolerante: `true`, `"true"`; lo demás es falso.
fn truthy(value: &Value) -> bool {
    matches!(value, Value::Bool(true)) || value == "true"
}

/// Los escapes `\n`, `\r` y `\t` que se escriben en el editor.
fn unescape(s: &str) -> String {
    s.replace("\\n", "\n").replace("\\r", "\r").replace("\\t", "\t")
}

// ---------------------------------------------------------------------------
// tcp in

#[derive(Clone, Copy, PartialEq)]
enum DataType {
    Buffer,
    Utf8,
    Base64,
}

impl DataType {
    fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "" | "buffer" => DataType::Buffer,
            "utf8" => DataType::Utf8,
            "base64" => DataType::Base64,
            other => bail!("tipo de datos desconocido «{other}»"),
        })
    }

    fn convert(self, data: &[u8]) -> Variant {
        match self {
            DataType::Buffer => Variant::Bytes(Bytes::copy_from_slice(data)),
            DataType::Utf8 => Variant::String(String::from_utf8_lossy(data).into_owned()),
            DataType::Base64 => Variant::String(BASE64.encode(data)),
        }
    }
}

/// Convierte lo que llega por la conexión en payloads según el modo.
#[derive(Clone)]
struct Framer {
    datatype: DataType,
    /// `stream`: un mensaje por trozo o por línea. `single`: uno al cerrar.
    stream: bool,
    /// Separador de mensajes en modo `stream` con texto.
    newline: Vec<u8>,
    /// Volver a poner el separador al final de cada mensaje.
    reattach: bool,
    /// Tope de lo acumulado para un mensaje, sin contar el separador.
    max_pending: usize,
    pending: Vec<u8>,
}

/// Un mensaje ha superado el tope de [`Framer`].
#[derive(Debug, PartialEq)]
struct TooLong;

impl Framer {
    fn splits(&self) -> bool {
        self.stream && self.datatype == DataType::Utf8 && !self.newline.is_empty()
    }

    /// Añade un trozo y deja en `out` los mensajes completos. Si un mensaje
    /// pasa del tope, descarta lo acumulado y da error; los que se completaron
    /// antes quedan en `out`. El tope es por mensaje, así que da igual en qué
    /// trozos llegue y cuántos mensajes vengan en una sola lectura.
    fn push(&mut self, data: &[u8], out: &mut Vec<Variant>) -> Result<(), TooLong> {
        if !self.stream {
            if self.pending.len() + data.len() > self.max_pending {
                return self.overflow();
            }
            self.pending.extend_from_slice(data);
            return Ok(());
        }
        if !self.splits() {
            out.push(self.datatype.convert(data));
            return Ok(());
        }
        let sep = self.newline.len();
        let mut start = 0;
        // En lo pendiente no hay ningún separador entero: basta con buscar
        // desde donde podría empezar uno a medias.
        let mut search = self.pending.len().saturating_sub(sep - 1);
        self.pending.extend_from_slice(data);
        while let Some(pos) = find(&self.pending[search..], &self.newline) {
            let end = search + pos;
            if end - start > self.max_pending {
                return self.overflow();
            }
            let line =
                if self.reattach { &self.pending[start..end + sep] } else { &self.pending[start..end] };
            out.push(self.datatype.convert(line));
            start = end + sep;
            search = start;
        }
        self.pending.drain(..start);
        // Lo último puede ser un separador a medias, que no cuenta.
        if self.pending.len() > self.max_pending {
            let partial =
                (1..sep).rev().find(|&n| self.pending.ends_with(&self.newline[..n])).unwrap_or(0);
            if self.pending.len() - partial > self.max_pending {
                return self.overflow();
            }
        }
        Ok(())
    }

    fn overflow(&mut self) -> Result<(), TooLong> {
        self.pending = Vec::new();
        Err(TooLong)
    }

    /// Lo que quede al terminar la conexión.
    fn finish(&mut self) -> Option<Variant> {
        let rest = std::mem::take(&mut self.pending);
        (!rest.is_empty()).then(|| self.datatype.convert(&rest))
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[derive(Deserialize)]
struct TcpInConfig {
    #[serde(default)]
    server: Value,
    #[serde(default)]
    host: String,
    #[serde(default)]
    port: Value,
    #[serde(default)]
    datamode: String,
    #[serde(default)]
    datatype: String,
    #[serde(default)]
    newline: String,
    #[serde(default)]
    topic: String,
    #[serde(default)]
    trim: Value,
    #[serde(default)]
    tls: Value,
}

struct TcpIn {
    server: bool,
    host: String,
    port: u16,
    dialer: Dialer,
    acceptor: Acceptor,
    topic: String,
    framer: Framer,
}

fn build_in(cfg: &NodeConfig, settings: &TcpSettings) -> Result<Box<dyn Node>> {
    let c: TcpInConfig = cfg.parse()?;
    let server = match &c.server {
        Value::Bool(b) => *b,
        Value::String(s) => s == "server",
        _ => false,
    };
    let (dialer, acceptor) = if server {
        (Dialer::default(), Acceptor::new(cfg, &c.tls)?)
    } else {
        (Dialer::new(cfg, &c.tls)?, Acceptor::default())
    };
    if !server && c.host.is_empty() {
        bail!("falta el host al que conectar");
    }
    let stream = match c.datamode.as_str() {
        "" | "stream" => true,
        "single" => false,
        other => bail!("modo desconocido «{other}»"),
    };
    Ok(Box::new(TcpIn {
        server,
        host: c.host,
        port: required_port(&c.port)?,
        dialer,
        acceptor,
        topic: c.topic,
        framer: Framer {
            datatype: DataType::parse(&c.datatype)?,
            stream,
            newline: unescape(&c.newline).into_bytes(),
            reattach: truthy(&c.trim),
            max_pending: settings.max_pending,
            pending: Vec::new(),
        },
    }))
}

#[async_trait]
impl Node for TcpIn {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        let reader = Reader { ctx: ctx.clone(), topic: self.topic.clone(), framer: self.framer.clone() };
        if self.server {
            let listener = TcpListener::bind(("0.0.0.0", self.port))
                .await
                .with_context(|| format!("no se pudo escuchar en el puerto {}", self.port))?;
            info!("[{}] escuchando en el puerto {}", ctx.label(), self.port);
            ctx.spawn(accept_loop(listener, self.acceptor.clone(), reader));
        } else {
            ctx.spawn(client_loop(self.host.clone(), self.port, self.dialer.clone(), reader));
        }
        Ok(())
    }

    async fn on_msg(&mut self, _msg: Msg, _ctx: &NodeContext) -> Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
struct Reader {
    ctx: NodeContext,
    topic: String,
    framer: Framer,
}

impl Reader {
    fn msg(&self, payload: Variant, id: &str, peer: Option<std::net::SocketAddr>) -> Msg {
        let mut map = Object::new();
        map.insert("topic".into(), Variant::String(self.topic.clone()));
        map.insert("payload".into(), payload);
        if let Some(peer) = peer {
            map.insert("ip".into(), Variant::String(peer.ip().to_string()));
            map.insert("port".into(), Variant::from(u64::from(peer.port())));
        }
        map.insert(
            "_session".into(),
            Variant::from(Object::from_iter([
                ("type".to_string(), Variant::from("tcp")),
                ("id".to_string(), Variant::from(id)),
            ])),
        );
        Msg::from_object(map)
    }

    /// Atiende una conexión hasta que termina. Devuelve si, en modo cliente,
    /// conviene volver a conectar enseguida: llegó algún dato y no hubo que
    /// cortar por pasarse del tope (el otro extremo repetiría lo mismo).
    async fn serve(&self, stream: Conn, peer: Option<std::net::SocketAddr>) -> bool {
        let id = session_id();
        let sessions = Sessions::of(&self.ctx);
        let (mut rd, writer, closed) = split(stream, &self.ctx);
        sessions.lock().insert(id.clone(), writer);

        let mut framer = self.framer.clone();
        let mut buf = vec![0; READ_BUFFER];
        let mut got_data = false;
        let mut too_long = false;
        let mut payloads = Vec::new();
        while let Some(n) = read_chunk(&mut rd, &mut buf, &closed).await {
            got_data = true;
            too_long = framer.push(&buf[..n], &mut payloads).is_err();
            if too_long {
                // Ya, sin esperar a lo pendiente de escribir: si el otro
                // extremo no lee, no acabaría nunca.
                closed.cancel();
            }
            for payload in payloads.drain(..) {
                self.ctx.send(self.msg(payload, &id, peer)).await;
            }
            if too_long {
                break;
            }
        }
        if let Some(payload) = framer.finish() {
            self.ctx.send(self.msg(payload, &id, peer)).await;
        }
        if let Some(writer) = sessions.lock().remove(&id) {
            let _ = writer.send(Cmd::Close(None));
        }
        if too_long {
            drop(rd);
            let from = peer.map(|p| format!(" con {p}")).unwrap_or_default();
            let text = format!(
                "conexión{from} cerrada: un mensaje supera el tope de {} bytes; se descarta lo acumulado",
                framer.max_pending
            );
            // Para los `catch`: de qué conexión era, sin payload.
            let mut msg = self.msg(Variant::Null, &id, peer);
            msg.remove("payload");
            self.ctx.error(&text, Some(msg)).await;
        }
        got_data && !too_long
    }
}

async fn accept_loop(listener: TcpListener, acceptor: Acceptor, reader: Reader) {
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(e) => {
                warn!("[{}] error al aceptar una conexión: {e}", reader.ctx.label());
                sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let reader = reader.clone();
        let acceptor = acceptor.clone();
        let count = count.clone();
        let ctx = reader.ctx.clone();
        ctx.spawn(async move {
            use std::sync::atomic::Ordering::SeqCst;
            let stream = match acceptor.accept(stream).await {
                Ok(stream) => stream,
                Err(e) => {
                    warn!("[{}] falló el saludo TLS con {peer}: {e}", reader.ctx.label());
                    return;
                }
            };
            let n = count.fetch_add(1, SeqCst) + 1;
            reader.ctx.status(format!("{n} conexión(es)")).await;
            reader.serve(stream, Some(peer)).await;
            let n = count.fetch_sub(1, SeqCst) - 1;
            reader.ctx.status(format!("{n} conexión(es)")).await;
        });
    }
}

async fn client_loop(host: String, port: u16, dialer: Dialer, reader: Reader) {
    let ctx = reader.ctx.clone();
    loop {
        ctx.status(crate::variant!({"fill": "grey", "shape": "dot", "text": "conectando"})).await;
        let wait = match dialer.connect(&host, port).await {
            Ok(stream) => {
                ctx.status(crate::variant!({"fill": "green", "shape": "dot", "text": "conectado"})).await;
                let quick = reader.serve(stream, None).await;
                ctx.status(crate::variant!({"fill": "red", "shape": "ring", "text": "desconectado"})).await;
                if quick { QUICK_RECONNECT } else { RECONNECT }
            }
            Err(e) => {
                warn!("[{}] no se pudo conectar a {host}:{port}: {e}", ctx.label());
                RECONNECT
            }
        };
        sleep(wait).await;
    }
}

// ---------------------------------------------------------------------------
// tcp out

#[derive(Deserialize)]
struct TcpOutConfig {
    #[serde(default)]
    beserver: String,
    #[serde(default)]
    host: String,
    #[serde(default)]
    port: Value,
    #[serde(default)]
    base64: Value,
    #[serde(default)]
    end: Value,
    #[serde(default)]
    tls: Value,
}

enum OutMode {
    /// Conexión saliente persistente: lo que no se pueda escribir porque no
    /// hay conexión se pierde, como en Node-RED.
    Client { host: String, port: u16, dialer: Dialer, conn: Arc<Mutex<Option<Writer>>> },
    /// Escucha y escribe a todos los que estén conectados.
    Server { port: u16, acceptor: Acceptor, conns: Arc<Mutex<HashMap<u64, Writer>>> },
    /// Responde por la conexión de `msg._session` (o a todas).
    Reply,
}

struct TcpOut {
    mode: OutMode,
    base64: bool,
    end: bool,
}

fn build_out(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: TcpOutConfig = cfg.parse()?;
    let mode = match c.beserver.as_str() {
        "" | "client" => {
            if c.host.is_empty() {
                bail!("falta el host al que conectar");
            }
            OutMode::Client {
                host: c.host,
                port: required_port(&c.port)?,
                dialer: Dialer::new(cfg, &c.tls)?,
                conn: Default::default(),
            }
        }
        "server" => OutMode::Server {
            port: required_port(&c.port)?,
            acceptor: Acceptor::new(cfg, &c.tls)?,
            conns: Default::default(),
        },
        // Responde por la conexión del `tcp in`, que ya trae su TLS: el
        // campo `tls` no cuenta (el editor ni lo muestra).
        "reply" => OutMode::Reply,
        other => bail!("tipo de conexión desconocido «{other}»"),
    };
    Ok(Box::new(TcpOut { mode, base64: truthy(&c.base64), end: truthy(&c.end) }))
}

#[async_trait]
impl Node for TcpOut {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        match &self.mode {
            OutMode::Client { host, port, dialer, conn } => {
                ctx.spawn(out_client_loop(host.clone(), *port, dialer.clone(), conn.clone(), ctx.clone()));
            }
            OutMode::Server { port, acceptor, conns } => {
                let listener = TcpListener::bind(("0.0.0.0", *port))
                    .await
                    .with_context(|| format!("no se pudo escuchar en el puerto {port}"))?;
                ctx.spawn(out_accept_loop(listener, acceptor.clone(), conns.clone(), ctx.clone()));
            }
            OutMode::Reply => {}
        }
        Ok(())
    }

    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        let data = payload_bytes(&msg, self.base64)?;
        match &self.mode {
            OutMode::Client { conn, .. } => {
                let Some(data) = data else { return Ok(()) };
                let mut conn = conn.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(writer) = conn.as_ref() {
                    if self.end {
                        let _ = writer.send(Cmd::Close(Some(data)));
                        *conn = None;
                    } else {
                        let _ = writer.send(Cmd::Write(data));
                    }
                }
            }
            OutMode::Server { conns, .. } => {
                let Some(data) = data else { return Ok(()) };
                let conns = conns.lock().unwrap_or_else(|e| e.into_inner());
                for writer in conns.values() {
                    let cmd =
                        if self.end { Cmd::Close(Some(data.clone())) } else { Cmd::Write(data.clone()) };
                    let _ = writer.send(cmd);
                }
            }
            OutMode::Reply => {
                let reset = msg.get("reset") == Some(&Variant::Bool(true));
                let cmd = |data: &Option<Bytes>| match (reset, data) {
                    (true, _) => Some(Cmd::Close(None)),
                    (false, Some(data)) => Some(Cmd::Write(data.clone())),
                    (false, None) => None,
                };
                let sessions = Sessions::of(ctx);
                let sessions = sessions.lock();
                let session = msg
                    .get("_session")
                    .filter(|s| s.get("type").and_then(Variant::as_str) == Some("tcp"))
                    .and_then(|s| s.get("id"))
                    .and_then(Variant::as_str);
                match session {
                    Some(id) => {
                        if let (Some(writer), Some(cmd)) = (sessions.get(id), cmd(&data)) {
                            let _ = writer.send(cmd);
                        }
                    }
                    None => {
                        for writer in sessions.values() {
                            if let Some(cmd) = cmd(&data) {
                                let _ = writer.send(cmd);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

async fn out_client_loop(
    host: String,
    port: u16,
    dialer: Dialer,
    slot: Arc<Mutex<Option<Writer>>>,
    ctx: NodeContext,
) {
    loop {
        let wait = match dialer.connect(&host, port).await {
            Ok(stream) => {
                ctx.status(crate::variant!({"fill": "green", "shape": "dot", "text": "conectado"})).await;
                let (mut rd, writer, closed) = split(stream, &ctx);
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(writer);
                // Lo que llegue por esta conexión se descarta.
                let mut buf = vec![0; READ_BUFFER];
                while read_chunk(&mut rd, &mut buf, &closed).await.is_some() {}
                // Si el writer ya no está, lo cerró un mensaje con `end`.
                let ours = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
                ctx.status(crate::variant!({"fill": "red", "shape": "ring", "text": "desconectado"})).await;
                match ours {
                    Some(writer) => {
                        let _ = writer.send(Cmd::Close(None));
                        RECONNECT
                    }
                    None => QUICK_RECONNECT,
                }
            }
            Err(e) => {
                warn!("[{}] no se pudo conectar a {host}:{port}: {e}", ctx.label());
                RECONNECT
            }
        };
        sleep(wait).await;
    }
}

async fn out_accept_loop(
    listener: TcpListener,
    acceptor: Acceptor,
    conns: Arc<Mutex<HashMap<u64, Writer>>>,
    ctx: NodeContext,
) {
    let mut next = 0u64;
    loop {
        let Ok((stream, peer)) = listener.accept().await else {
            sleep(Duration::from_millis(100)).await;
            continue;
        };
        next += 1;
        let key = next;
        let conns = conns.clone();
        let acceptor = acceptor.clone();
        let node = ctx.clone();
        ctx.spawn(async move {
            let stream = match acceptor.accept(stream).await {
                Ok(stream) => stream,
                Err(e) => {
                    warn!("[{}] falló el saludo TLS con {peer}: {e}", node.label());
                    return;
                }
            };
            let (mut rd, writer, closed) = split(stream, &node);
            conns.lock().unwrap_or_else(|e| e.into_inner()).insert(key, writer);
            let mut buf = vec![0; READ_BUFFER];
            while read_chunk(&mut rd, &mut buf, &closed).await.is_some() {}
            if let Some(writer) = conns.lock().unwrap_or_else(|e| e.into_inner()).remove(&key) {
                let _ = writer.send(Cmd::Close(None));
            }
        });
    }
}

// ---------------------------------------------------------------------------
// tcp request

#[derive(Deserialize)]
struct TcpRequestConfig {
    #[serde(default)]
    server: String,
    #[serde(default)]
    port: Value,
    #[serde(default)]
    out: String,
    #[serde(default)]
    ret: String,
    #[serde(default)]
    splitc: Value,
    #[serde(default)]
    newline: String,
    #[serde(default)]
    trim: Value,
    #[serde(default)]
    tls: Value,
}

/// Cuándo se da por terminada la respuesta.
#[derive(Clone, Copy)]
enum Until {
    /// Tantos milisegundos después del primer byte.
    Time(u64),
    /// Hasta este byte, incluido.
    Char(u8),
    /// Tantos bytes.
    Count(usize),
    /// No se espera respuesta: se envía y se cierra.
    Immediate,
    /// La conexión se mantiene y cada trozo que llega es un mensaje.
    Stay,
}

#[derive(Clone)]
struct RequestSettings {
    until: Until,
    /// Cómo se entrega lo que llega: el tipo de datos, el tope y, con la
    /// conexión permanente, el separador.
    framer: Framer,
}

struct TcpRequest {
    host: String,
    port: Option<u16>,
    dialer: Dialer,
    settings: Arc<RequestSettings>,
    /// Una cola por destino `host:puerto`, atendida por su propia tarea.
    workers: HashMap<String, mpsc::UnboundedSender<Msg>>,
}

fn split_char(splitc: &Value) -> Result<u8> {
    let s = match splitc {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => bail!("falta el carácter de fin de respuesta"),
    };
    let escaped = match s.as_str() {
        "\\n" => Some(0x0a),
        "\\r" => Some(0x0d),
        "\\t" => Some(0x09),
        "\\e" => Some(0x1b),
        "\\f" => Some(0x0c),
        "\\0" => Some(0x00),
        _ => None,
    };
    if let Some(byte) = escaped {
        return Ok(byte);
    }
    if let Some(hex) = s.strip_prefix("0x") {
        return u8::from_str_radix(hex, 16).map_err(|_| anyhow!("carácter no válido: «{s}»"));
    }
    match s.as_bytes().first() {
        Some(&b) => Ok(b),
        None => bail!("falta el carácter de fin de respuesta"),
    }
}

fn split_number(splitc: &Value) -> Result<f64> {
    match splitc {
        Value::Number(n) => Ok(n.as_f64().unwrap_or(0.0)),
        Value::String(s) if s.trim().is_empty() => Ok(0.0),
        Value::String(s) => s.trim().parse().map_err(|_| anyhow!("número no válido: «{s}»")),
        _ => Ok(0.0),
    }
}

fn build_request(cfg: &NodeConfig, max_pending: usize) -> Result<Box<dyn Node>> {
    let c: TcpRequestConfig = cfg.parse()?;
    let until = match c.out.as_str() {
        "" | "time" => Until::Time(split_number(&c.splitc)?.max(0.0) as u64),
        "char" => Until::Char(split_char(&c.splitc)?),
        "count" => Until::Count((split_number(&c.splitc)?.max(0.0) as usize).max(1)),
        "immed" => Until::Immediate,
        "sit" => Until::Stay,
        other => bail!("modo de respuesta desconocido «{other}»"),
    };
    let datatype = match c.ret.as_str() {
        "" | "buffer" => DataType::Buffer,
        "string" => DataType::Utf8,
        other => bail!("tipo de respuesta desconocido «{other}»"),
    };
    Ok(Box::new(TcpRequest {
        host: c.server,
        port: port(&c.port)?.filter(|&p| p != 0),
        dialer: Dialer::new(cfg, &c.tls)?,
        settings: Arc::new(RequestSettings {
            until,
            framer: Framer {
                datatype,
                stream: true,
                newline: unescape(&c.newline).into_bytes(),
                reattach: truthy(&c.trim),
                max_pending,
                pending: Vec::new(),
            },
        }),
        workers: HashMap::new(),
    }))
}

#[async_trait]
impl Node for TcpRequest {
    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        if matches!(self.settings.until, Until::Stay)
            && let Some(reset) = msg.get("reset").cloned()
        {
            match reset {
                Variant::Bool(true) => self.workers.clear(),
                Variant::String(target) if target.contains(':') => {
                    self.workers.remove(&target);
                }
                _ => {}
            }
            if msg.get("payload").is_none() {
                return Ok(());
            }
        }

        // Lo que no sea texto ni bytes se envía como texto.
        if let Some(payload) = msg.get("payload")
            && !payload.is_bytes()
            && !payload.is_string()
            && !payload.is_null()
        {
            let text = to_js_string(payload);
            msg.set("payload", text)?;
        }

        let host = if self.host.is_empty() {
            msg.get("host").and_then(Variant::as_str).map(str::to_string)
        } else {
            Some(self.host.clone())
        };
        let port = self.port.or_else(|| match msg.get("port") {
            Some(Variant::Number(n)) => n.as_u64().and_then(|p| u16::try_from(p).ok()),
            Some(Variant::String(s)) => s.trim().parse().ok(),
            _ => None,
        });
        let (Some(host), Some(port)) = (host.filter(|h| !h.is_empty()), port) else {
            bail!("no se indicó host o puerto");
        };

        let key = format!("{host}:{port}");
        if let Some(tx) = self.workers.get(&key)
            && tx.send(msg.clone()).is_ok()
        {
            return Ok(());
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let _ = tx.send(msg);
        self.workers.insert(key, tx);
        let settings = self.settings.clone();
        let dialer = self.dialer.clone();
        let worker_ctx = ctx.clone();
        ctx.spawn(async move {
            match settings.until {
                Until::Stay => stay_worker(host, port, dialer, settings, rx, worker_ctx).await,
                _ => request_worker(host, port, dialer, settings, rx, worker_ctx).await,
            }
        });
        Ok(())
    }
}

/// La respuesta como mensaje: el de la petición con el nuevo payload.
fn reply(request: &Msg, payload: Variant) -> Msg {
    let mut msg = request.clone();
    let _ = msg.set("payload", payload);
    msg
}

/// El error de una respuesta que se pasa del tope.
fn too_long_error(host: &str, port: u16, max_pending: usize) -> String {
    format!(
        "conexión con {host}:{port} cerrada: la respuesta supera el tope de {max_pending} bytes; se descarta lo acumulado"
    )
}

async fn write_payload(stream: &mut Conn, msg: &Msg) -> std::io::Result<()> {
    match msg.get("payload") {
        Some(Variant::Bytes(b)) => stream.write_all(b).await,
        Some(Variant::String(s)) => stream.write_all(s.as_bytes()).await,
        _ => Ok(()),
    }
}

/// Una conexión por petición, atendidas de una en una y en orden.
async fn request_worker(
    host: String,
    port: u16,
    dialer: Dialer,
    settings: Arc<RequestSettings>,
    mut rx: mpsc::UnboundedReceiver<Msg>,
    ctx: NodeContext,
) {
    let max_pending = settings.framer.max_pending;
    while let Some(msg) = rx.recv().await {
        let result = async {
            let mut stream = dialer.connect(&host, port).await?;
            write_payload(&mut stream, &msg).await?;
            read_response(&mut stream, settings.until, max_pending).await
        }
        .await;
        match result {
            Ok(Response::Data(data)) => {
                ctx.send(reply(&msg, settings.framer.datatype.convert(&data))).await;
            }
            Ok(Response::Nothing) => {}
            Ok(Response::TooLong) => {
                ctx.error(&too_long_error(&host, port, max_pending), Some(msg)).await;
            }
            Err(e) => ctx.error(&format!("falló la conexión con {host}:{port}: {e}"), Some(msg)).await,
        }
    }
}

/// Lo que resulta de leer una respuesta.
#[derive(Debug, PartialEq)]
enum Response {
    Data(Vec<u8>),
    /// No hay respuesta que entregar.
    Nothing,
    /// Pasa del tope: se descarta.
    TooLong,
}

/// Lee la respuesta según el modo, acumulando como mucho `max_pending` bytes.
/// Lo que llegue detrás de una respuesta completa no cuenta para el tope, ni
/// tampoco el carácter de fin.
async fn read_response(stream: &mut Conn, until: Until, max_pending: usize) -> std::io::Result<Response> {
    let mut data = Vec::new();
    let mut buf = vec![0; READ_BUFFER];
    match until {
        Until::Immediate | Until::Stay => {
            stream.shutdown().await?;
            Ok(Response::Nothing)
        }
        Until::Time(ms) => {
            let mut n = stream.read(&mut buf).await?;
            if n == 0 {
                return Ok(Response::Nothing);
            }
            let deadline = Instant::now() + Duration::from_millis(ms);
            while n > 0 {
                if data.len() + n > max_pending {
                    return Ok(Response::TooLong);
                }
                data.extend_from_slice(&buf[..n]);
                match timeout_at(deadline, stream.read(&mut buf)).await {
                    Ok(read) => n = read?,
                    Err(_) => break,
                }
            }
            Ok(Response::Data(data))
        }
        Until::Count(count) => {
            while data.len() < count {
                let n = match stream.read(&mut buf).await? {
                    0 => return Ok(Response::Nothing),
                    n => n.min(count - data.len()),
                };
                if data.len() + n > max_pending {
                    return Ok(Response::TooLong);
                }
                data.extend_from_slice(&buf[..n]);
            }
            Ok(Response::Data(data))
        }
        Until::Char(end) => loop {
            let n = match stream.read(&mut buf).await? {
                0 => return Ok(Response::Nothing),
                n => n,
            };
            let pos = buf[..n].iter().position(|&b| b == end);
            if data.len() + pos.unwrap_or(n) > max_pending {
                return Ok(Response::TooLong);
            }
            if let Some(pos) = pos {
                data.extend_from_slice(&buf[..=pos]);
                return Ok(Response::Data(data));
            }
            data.extend_from_slice(&buf[..n]);
        },
    }
}

/// La conexión permanente de un [`stay_worker`].
#[derive(Clone)]
struct StayConn {
    writer: Writer,
    /// Cancelado cuando ya no se puede escribir (ver [`split`]).
    closed: CancellationToken,
    /// Cancelado cuando `stay_reader` deja de leer: la conexión no admite más
    /// peticiones, aunque queden por escribir las anteriores.
    ended: CancellationToken,
}

impl StayConn {
    fn is_open(&self) -> bool {
        !self.closed.is_cancelled() && !self.ended.is_cancelled()
    }
}

/// Modo «mantener conectado»: una conexión persistente; cada trozo que llega
/// sale como mensaje, copia del último que se envió. Si el otro extremo la
/// cierra, la petición siguiente abre otra.
async fn stay_worker(
    host: String,
    port: u16,
    dialer: Dialer,
    settings: Arc<RequestSettings>,
    mut rx: mpsc::UnboundedReceiver<Msg>,
    ctx: NodeContext,
) {
    let last = Arc::new(Mutex::new(Msg::new()));
    let mut conn: Option<StayConn> = None;
    while let Some(msg) = rx.recv().await {
        let data = match msg.get("payload") {
            Some(Variant::Bytes(b)) => Some(b.clone()),
            Some(Variant::String(s)) => Some(Bytes::from(s.clone())),
            _ => None,
        };
        // Con el mismo cerrojo con el que `stay_reader` da por terminada la
        // conexión: o esta petición va por una nueva, o entra en la cola de
        // escritura antes del cierre y, si hay error, es el suyo.
        let connected = {
            let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
            *last = msg.clone();
            let open = conn.as_ref().filter(|conn| conn.is_open());
            if let (Some(conn), Some(data)) = (open, &data) {
                let _ = conn.writer.send(Cmd::Write(data.clone()));
            }
            open.is_some()
        };
        if connected {
            continue;
        }
        match dialer.connect(&host, port).await {
            Ok(stream) => {
                let (rd, writer, closed) = split(stream, &ctx);
                // Antes de empezar a leer: si el otro extremo cierra nada más
                // aceptar, la petición sale igualmente.
                if let Some(data) = data {
                    let _ = writer.send(Cmd::Write(data));
                }
                let new = StayConn { writer, closed, ended: CancellationToken::new() };
                conn = Some(new.clone());
                let too_long = too_long_error(&host, port, settings.framer.max_pending);
                ctx.spawn(stay_reader(rd, new, last.clone(), settings.framer.clone(), too_long, ctx.clone()));
            }
            Err(e) => {
                ctx.error(&format!("falló la conexión con {host}:{port}: {e}"), Some(msg)).await;
            }
        }
    }
    // Cola cerrada (msg.reset o parada): se cierra la conexión.
    if let Some(conn) = conn {
        let _ = conn.writer.send(Cmd::Close(None));
    }
}

/// Lee la conexión permanente hasta que termina o lo pendiente de separador
/// pasa del tope; entonces la corta y da el error `too_long` con la última
/// petición. Si es el otro extremo quien cierra, aunque solo sea su mitad, se
/// acaba de escribir lo pendiente y se cierra, como en Node-RED.
async fn stay_reader(
    mut rd: ConnReader,
    conn: StayConn,
    last: Arc<Mutex<Msg>>,
    mut framer: Framer,
    too_long: String,
    ctx: NodeContext,
) {
    let mut buf = vec![0; READ_BUFFER];
    let mut payloads = Vec::new();
    while let Some(n) = read_chunk(&mut rd, &mut buf, &conn.closed).await {
        let overflow = framer.push(&buf[..n], &mut payloads).is_err();
        let base = {
            let last = last.lock().unwrap_or_else(|e| e.into_inner());
            if overflow {
                conn.closed.cancel();
            }
            last.clone()
        };
        for payload in payloads.drain(..) {
            ctx.send(reply(&base, payload)).await;
        }
        if overflow {
            drop(rd);
            ctx.error(&too_long, Some(base)).await;
            return;
        }
    }
    let _last = last.lock().unwrap_or_else(|e| e.into_inner());
    conn.ended.cancel();
    let _ = conn.writer.send(Cmd::Close(None));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framer(stream: bool, newline: &str, max_pending: usize) -> Framer {
        Framer {
            datatype: DataType::Utf8,
            stream,
            newline: newline.as_bytes().to_vec(),
            reattach: false,
            max_pending,
            pending: Vec::new(),
        }
    }

    /// Lo que sale al meter estos trozos, y si se pasó del tope.
    fn run(mut framer: Framer, chunks: &[&str]) -> (Vec<Variant>, bool) {
        let mut out = Vec::new();
        for chunk in chunks {
            if framer.push(chunk.as_bytes(), &mut out).is_err() {
                assert!(framer.pending.is_empty(), "lo acumulado se descarta");
                assert_eq!(framer.finish(), None);
                return (out, true);
            }
        }
        out.extend(framer.finish());
        (out, false)
    }

    fn strings(items: &[&str]) -> Vec<Variant> {
        items.iter().map(|s| Variant::from(*s)).collect()
    }

    #[test]
    fn single_mode_limit() {
        assert_eq!(run(framer(false, "", 4), &["ab", "cd"]), (strings(&["abcd"]), false));
        assert_eq!(run(framer(false, "", 4), &["ab", "cde"]), (vec![], true));
        assert_eq!(run(framer(false, "", 4), &["abcde"]), (vec![], true));
    }

    #[test]
    fn separator_right_at_the_limit() {
        // Entero, con el separador en el trozo siguiente y partido en dos.
        for chunks in [&["abcd\r\nx"][..], &["abcd", "\r\nx"], &["abcd\r", "\nx"]] {
            assert_eq!(run(framer(true, "\r\n", 4), chunks), (strings(&["abcd", "x"]), false), "{chunks:?}");
        }
        // Uno más se pasa, llegue como llegue.
        for chunks in [&["abcde\r\nx"][..], &["abcde", "\r\nx"], &["abcd\r", "x"]] {
            assert_eq!(run(framer(true, "\r\n", 4), chunks), (vec![], true), "{chunks:?}");
        }
    }

    #[test]
    fn separator_split_anywhere() {
        let text = "a--b----c-d---";
        let expected = strings(&["a", "b", "", "c-d", "-"]);
        for cut in 0..=text.len() {
            for cut2 in cut..=text.len() {
                let chunks = [&text[..cut], &text[cut..cut2], &text[cut2..]];
                assert_eq!(run(framer(true, "--", 4), &chunks), (expected.clone(), false), "{chunks:?}");
            }
        }
        let bytes: Vec<&str> = text.split("").collect();
        assert_eq!(run(framer(true, "--", 4), &bytes), (expected, false));
    }

    #[test]
    fn several_messages_in_one_read_do_not_add_up() {
        assert_eq!(
            run(framer(true, "\n", 4), &["uno\ndos\ntres\ncinc", "\n"]),
            (strings(&["uno", "dos", "tres", "cinc"]), false)
        );
        // Los completos salen aunque el siguiente se pase.
        assert_eq!(run(framer(true, "\n", 4), &["uno\ndemasiado"]), (strings(&["uno"]), true));
    }

    #[test]
    fn without_separator_nothing_is_kept() {
        assert_eq!(run(framer(true, "", 2), &["abcdef"]), (strings(&["abcdef"]), false));
    }

    /// Lee una respuesta que llega en estos trozos, con un tope de 4 bytes; el
    /// otro extremo cierra al acabar.
    async fn respond(until: Until, chunks: &[&str]) -> Response {
        let (near, mut far) = tokio::io::duplex(READ_BUFFER);
        let mut near: Conn = Box::new(near);
        let send = async move {
            for chunk in chunks {
                far.write_all(chunk.as_bytes()).await.unwrap();
                tokio::task::yield_now().await;
            }
        };
        let read = tokio::time::timeout(Duration::from_secs(5), read_response(&mut near, until, 4));
        let (response, ()) = tokio::join!(read, send);
        response.expect("la respuesta no termina").unwrap()
    }

    #[tokio::test]
    async fn response_limit() {
        let data = |s: &str| Response::Data(s.as_bytes().to_vec());
        let time = Until::Time(60_000);
        let char = Until::Char(b'\n');
        for (until, chunks, expected) in [
            (time, &["abcd"][..], data("abcd")),
            (time, &["ab", "cd"], data("abcd")),
            (time, &["abcde"], Response::TooLong),
            (time, &["ab", "cde"], Response::TooLong),
            // El carácter de fin no cuenta, ni lo que venga detrás.
            (char, &["abcd\nsobra"], data("abcd\n")),
            (char, &["abcd", "\n"], data("abcd\n")),
            (char, &["abcde\n"], Response::TooLong),
            (char, &["ab", "cde\n"], Response::TooLong),
            (char, &["abcde"], Response::TooLong),
            (Until::Count(4), &["abcdefgh"], data("abcd")),
            (Until::Count(4), &["ab", "cdefgh"], data("abcd")),
            // Más bytes que el tope: no se puede completar.
            (Until::Count(5), &["abcde"], Response::TooLong),
            (Until::Count(5), &["ab", "cde"], Response::TooLong),
            (Until::Count(5), &["abcd"], Response::Nothing),
        ] {
            assert_eq!(respond(until, chunks).await, expected, "{chunks:?}");
        }
    }
}
