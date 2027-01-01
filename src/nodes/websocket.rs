//! Nodos WebSocket: `websocket in` y `websocket out`, con sus nodos de
//! configuración `websocket-listener` (servidor) y `websocket-client`
//! (cliente). Usan los mismos campos que los nodos del núcleo de Node-RED.
//!
//! Un `websocket-listener` atiende en una ruta del servidor HTTP de los nodos
//! `http in` (el mismo puerto, o el de la API de administración si se
//! comparte, como el puerto 1880 de Node-RED). Un `websocket-client` se
//! conecta a una URL `ws://` o `wss://` en cuanto lo usa algún nodo y se
//! reconecta solo a los 3 s si se pierde la conexión.
//!
//! Cada nodo de configuración reúne sus conexiones en un registro compartido
//! por el despliegue: los `websocket in` que lo usan emiten lo que llega por
//! cualquiera de ellas con `msg._session`, y los `websocket out` envían a
//! todas o, si el mensaje trae `msg._session`, solo a esa.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::header::{CONNECTION, HeaderName, HeaderValue, UPGRADE};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{OnceCell, mpsc, watch};
use tokio::time::{MissedTickBehavior, interval_at, sleep, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use super::http::{HttpSettings, UpgradeHandler, mount_websocket};
use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext, Registry};
use crate::subflow::Env;
use crate::value::to_js_string;
use crate::variant;
use crate::variant::{Object, Variant};

/// Espera antes de reconectar un cliente (fija en Node-RED).
const RECONNECT: Duration = Duration::from_secs(3);
/// Tiempo que se da a un cliente para cerrar con orden al parar, como Node-RED.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

/// Registra los nodos WebSocket. Los `websocket-listener` usan el servidor
/// HTTP de estos ajustes.
pub(crate) fn register(registry: &mut Registry, http: &HttpSettings) {
    let site = Site {
        http: http.clone(),
        starting: Starting::default(),
    };
    let for_in = site.clone();
    let for_out = site.clone();
    let for_config = site.clone();
    registry.register("websocket in", move |cfg| build_in(cfg, &for_in));
    registry.register("websocket out", move |cfg| build_out(cfg, &for_out));
    registry.register("websocket-listener", move |cfg| {
        build_config(cfg, &for_config)
    });
    let for_config = site;
    registry.register("websocket-client", move |cfg| {
        build_config(cfg, &for_config)
    });
}

/// Lo común a todos los nodos WebSocket.
#[derive(Clone)]
struct Site {
    http: HttpSettings,
    starting: Starting,
}

/// Cuántos nodos WebSocket están construidos pero aún no han arrancado. Todos
/// se construyen antes de que arranque el primero, y arrancan a la vez: antes
/// de que esto llegue a cero, un `websocket-client` que llama al propio ferrored
/// puede encontrarse la ruta sin abrir, y lo que llega por una conexión, a
/// ningún `websocket in` apuntado.
#[derive(Clone)]
struct Starting(Arc<watch::Sender<usize>>);

impl Default for Starting {
    fn default() -> Self {
        Starting(Arc::new(watch::Sender::new(0)))
    }
}

impl Starting {
    fn begin(&self) -> PendingStart {
        self.0.send_modify(|n| *n += 1);
        PendingStart(self.clone())
    }

    /// Espera a que hayan arrancado todos.
    async fn finished(&self) {
        // Solo falla sin emisor, y `self` tiene uno.
        let _ = self.0.subscribe().wait_for(|n| *n == 0).await;
    }
}

/// Un nodo por arrancar. Cuenta hasta que se suelta, también si el despliegue
/// falla y el nodo no llega a hacerlo.
struct PendingStart(Starting);

impl Drop for PendingStart {
    fn drop(&mut self) {
        self.0.0.send_modify(|n| *n = n.saturating_sub(1));
    }
}

// ---------------------------------------------------------------------------
// Configuración

#[derive(Deserialize)]
struct RawConfig {
    #[serde(default)]
    path: String,
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    wholemsg: Option<bool>,
    #[serde(default)]
    tls: Value,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    hb: Option<f64>,
    #[serde(default)]
    subprotocol: Value,
    #[serde(default)]
    headers: Value,
}

/// Una cabecera de `headers` del `websocket-client`, como la guarda el
/// editor: el nombre y el valor son o uno de la lista (`keyType`,
/// `valueType`) o `other` con el texto en `keyValue`/`valueValue`; el valor
/// también puede ser `env`, una variable de entorno.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawHeader {
    #[serde(default)]
    key_type: String,
    #[serde(default)]
    key_value: String,
    #[serde(default)]
    value_type: String,
    #[serde(default)]
    value_value: String,
}

/// Lo que hace falta para conectarse como cliente.
struct ClientSettings {
    url: String,
    host: String,
    port: u16,
    /// Con `wss://`, el conector TLS.
    #[cfg(feature = "tls")]
    tls: Option<crate::tls::Connector>,
    /// `hb`: cada cuánto se manda un ping; sin pong antes del siguiente, se
    /// da la conexión por perdida.
    heartbeat: Option<Duration>,
    /// `subprotocol`: los subprotocolos que se ofrecen, separados por comas.
    subprotocols: Vec<String>,
    /// `headers`: cabeceras extra del saludo.
    headers: Vec<(HeaderName, HeaderValue)>,
}

#[derive(Clone)]
enum Mode {
    /// `websocket-listener`: la ruta completa y el servidor HTTP.
    Server { path: String, http: HttpSettings },
    /// `websocket-client`.
    Client(Arc<ClientSettings>),
}

/// Un nodo de configuración ya leído y comprobado.
#[derive(Clone)]
struct Settings {
    id: String,
    label: String,
    /// `wholemsg`: se envía y recibe el mensaje entero como JSON.
    wholemsg: bool,
    mode: Mode,
    starting: Starting,
}

/// `ws://…` o `wss://…`: en Node-RED, una ruta así hace de cliente.
fn is_url(path: &str) -> bool {
    let lower = path.trim().to_ascii_lowercase();
    lower.starts_with("ws://") || lower.starts_with("wss://")
}

impl Settings {
    /// Busca y lee el nodo de configuración `id` al que apunta `cfg`.
    fn resolve(cfg: &NodeConfig, id: &str, site: &Site) -> Result<Self> {
        let node = cfg
            .config_node(id)
            .ok_or_else(|| anyhow!("no existe la configuración WebSocket «{id}»"))?;
        Self::from_node(node, cfg, site).with_context(|| format!("«{}»", node.label()))
    }

    /// Lee el nodo de configuración `node`. Su `tls-config` se busca desde
    /// `user`, el nodo del flujo que lo usa (los nodos de configuración que
    /// devuelve `config_node` no pueden buscar otros).
    fn from_node(node: &NodeConfig, user: &NodeConfig, site: &Site) -> Result<Self> {
        let raw: RawConfig = node.parse()?;
        let path = raw.path.trim();
        if path.is_empty() {
            bail!("falta la ruta (path)");
        }
        let mode = match node.kind.as_str() {
            "websocket-listener" => {
                if is_url(path) {
                    bail!(
                        "la ruta de un websocket-listener no puede ser una URL «{path}»: para conectarse a otro servidor usa un websocket-client"
                    );
                }
                // Como Node-RED con `httpNodeRoot` «/»: una sola barra inicial.
                let path = format!("/{}", path.strip_prefix('/').unwrap_or(path));
                Mode::Server {
                    path,
                    http: site.http.clone(),
                }
            }
            "websocket-client" => Mode::Client(Arc::new(client_settings(node, user, path, &raw)?)),
            other => bail!(
                "el nodo «{}» no es un websocket-listener ni un websocket-client sino un «{other}»",
                node.id
            ),
        };
        Ok(Settings {
            id: node.id.clone(),
            label: node.label(),
            wholemsg: raw.wholemsg.unwrap_or(false),
            mode,
            starting: site.starting.clone(),
        })
    }
}

fn client_settings(
    node: &NodeConfig,
    user: &NodeConfig,
    url: &str,
    raw: &RawConfig,
) -> Result<ClientSettings> {
    if !is_url(url) {
        bail!("la URL debe empezar por ws:// o wss://: «{url}»");
    }
    // Comprueba la URL y que se puede preparar el saludo.
    let request = url
        .into_client_request()
        .map_err(|e| anyhow!("URL no válida «{url}»: {e}"))?;
    let uri = request.uri();
    let secure = uri
        .scheme_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("wss"));
    let host = uri
        .host()
        .ok_or_else(|| anyhow!("falta el servidor en la URL «{url}»"))?;
    // Las direcciones IPv6 llegan entre corchetes.
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host)
        .to_string();
    let port = uri.port_u16().unwrap_or(if secure { 443 } else { 80 });

    #[cfg(feature = "tls")]
    let tls = if secure {
        let tls = match raw.tls.as_str().map(str::trim) {
            Some(id) if !id.is_empty() => crate::tls::TlsConfig::resolve(user, id)?,
            _ => crate::tls::TlsConfig::system(),
        };
        Some(tls.connector()?)
    } else {
        None
    };
    #[cfg(not(feature = "tls"))]
    if secure {
        let _ = (user, &raw.tls);
        bail!(
            "wss:// necesita compilar ferrored con la feature «tls» (cargo build --features websocket,tls)"
        );
    }

    let heartbeat = match raw.hb {
        // Como `parseInt`: se quedan los segundos enteros.
        Some(hb) if hb.is_finite() && hb.trunc() > 0.0 => {
            Some(Duration::from_secs(hb.trunc() as u64))
        }
        _ => None,
    };
    // Node-RED solo lo lee si es una cadena.
    let subprotocols = match &raw.subprotocol {
        Value::String(s) => s
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(String::from)
            .collect(),
        _ => Vec::new(),
    };
    let headers = match &raw.headers {
        Value::Null => Vec::new(),
        Value::Array(items) => {
            let mut headers = Vec::new();
            for item in items {
                let header: RawHeader = serde_json::from_value(item.clone())
                    .map_err(|e| anyhow!("cabecera no válida en headers: {e}"))?;
                if let Some(header) = header_pair(&header, node.env())? {
                    headers.push(header);
                }
            }
            headers
        }
        other => bail!("headers debe ser una lista, no {other}"),
    };
    Ok(ClientSettings {
        url: url.to_string(),
        host,
        port,
        #[cfg(feature = "tls")]
        tls,
        heartbeat,
        subprotocols,
        headers,
    })
}

/// Una cabecera del `websocket-client`; `None` si el nombre o el valor
/// quedan vacíos (Node-RED la omite).
fn header_pair(header: &RawHeader, env: &Env) -> Result<Option<(HeaderName, HeaderValue)>> {
    let name = match header.key_type.as_str() {
        "other" => header.key_value.trim(),
        other => other,
    };
    let value = match header.value_type.as_str() {
        "other" => header.value_value.clone(),
        // Se lee al desplegar.
        "env" => env.text(header.value_value.trim()),
        other => other.to_string(),
    };
    if name.is_empty() || value.is_empty() {
        return Ok(None);
    }
    let name = HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| anyhow!("nombre de cabecera no válido: «{name}»"))?;
    let value = HeaderValue::from_str(&value)
        .map_err(|_| anyhow!("valor no válido en la cabecera «{name}»"))?;
    Ok(Some((name, value)))
}

/// El nodo de configuración al que apunta un `websocket in`/`websocket out`:
/// `client` si lo tiene, si no `server`, como en Node-RED.
fn endpoint_id(cfg: &NodeConfig) -> Result<String> {
    let field = |name: &str| {
        cfg.props
            .get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    field("client")
        .or_else(|| field("server"))
        .ok_or_else(|| anyhow!("falta la configuración del servidor o del cliente WebSocket"))
}

// ---------------------------------------------------------------------------
// Las conexiones de un nodo de configuración

/// Por dónde se manda a una conexión abierta.
type Session = mpsc::UnboundedSender<Message>;

/// Un `websocket-listener` o `websocket-client` en marcha, compartido por
/// los nodos que lo usan.
struct Endpoint {
    settings: Settings,
    /// Los `websocket in`, a los que se entrega lo que llega.
    inputs: Mutex<Vec<NodeContext>>,
    /// Los `websocket in` y `websocket out`, que muestran el estado.
    users: Mutex<Vec<NodeContext>>,
    /// Servidor: las conexiones abiertas por id de sesión.
    sessions: Mutex<HashMap<String, Session>>,
    /// Cliente: la conexión abierta ahora, si la hay.
    current: Mutex<Option<Session>>,
    /// Servidor: la ruta se monta una vez.
    mounted: OnceCell<std::result::Result<SocketAddr, String>>,
    /// Cliente: ya se ha lanzado la tarea que conecta.
    connecting: Mutex<bool>,
    /// Se cancela cuando se va el último nodo que lo usa: hay que cerrar.
    closing: CancellationToken,
    /// Cliente: se cancela cuando termina la tarea que conecta.
    finished: CancellationToken,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Id de una conexión, del estilo de `RED.util.generateId()`.
fn session_id() -> String {
    format!("{:016x}", fastrand::u64(..))
}

impl Endpoint {
    fn of(ctx: &NodeContext, settings: &Settings) -> Arc<Endpoint> {
        ctx.shared(&format!("websocket:{}", settings.id), || Endpoint {
            settings: settings.clone(),
            inputs: Mutex::default(),
            users: Mutex::default(),
            sessions: Mutex::default(),
            current: Mutex::default(),
            mounted: OnceCell::new(),
            connecting: Mutex::new(false),
            closing: CancellationToken::new(),
            finished: CancellationToken::new(),
        })
    }

    /// Apunta un nodo que usa este endpoint. Un cliente conecta con el primero.
    fn add_user(self: &Arc<Self>, ctx: &NodeContext, input: bool) {
        if input {
            lock(&self.inputs).push(ctx.clone());
        }
        lock(&self.users).push(ctx.clone());
        if let Mode::Client(client) = &self.settings.mode {
            let mut connecting = lock(&self.connecting);
            if !*connecting {
                *connecting = true;
                let endpoint = self.clone();
                let client = client.clone();
                ctx.spawn(async move { endpoint.run_client(client).await });
            }
        }
    }

    /// Quita un nodo. Con el último, se cierran las conexiones.
    async fn remove_user(&self, ctx: &NodeContext) {
        lock(&self.inputs).retain(|c| c.id() != ctx.id());
        let empty = {
            let mut users = lock(&self.users);
            users.retain(|c| c.id() != ctx.id());
            users.is_empty()
        };
        if !empty {
            return;
        }
        self.closing.cancel();
        if matches!(self.settings.mode, Mode::Client(_)) && *lock(&self.connecting) {
            let _ = timeout(CLOSE_TIMEOUT, self.finished.cancelled()).await;
        }
    }

    /// Servidor: monta la ruta en el servidor HTTP (la primera vez).
    async fn mount(self: &Arc<Self>, ctx: &NodeContext) -> Result<SocketAddr> {
        let Mode::Server { path, http } = &self.settings.mode else {
            bail!("no es un websocket-listener");
        };
        let result = self
            .mounted
            .get_or_init(|| async {
                // Con una referencia débil: el servidor HTTP no debe alargar la
                // vida del endpoint.
                let endpoint = Arc::downgrade(self);
                let spawner = ctx.clone();
                let handler: UpgradeHandler = Arc::new(move |req, peer| match endpoint.upgrade() {
                    Some(endpoint) => endpoint.accept(req, peer, &spawner),
                    None => plain_response(StatusCode::NOT_FOUND, "el flujo se ha parado"),
                });
                let addr = mount_websocket(ctx, http, path, handler)
                    .await
                    .map_err(|e| format!("{e:#}"))?;
                info!("WebSocket escuchando en ws://{addr}{path}");
                Ok(addr)
            })
            .await;
        result.clone().map_err(|e| anyhow!(e))
    }

    /// Servidor: contesta al saludo de un cliente y, si es válido, atiende la
    /// conexión cuando hyper la suelta.
    fn accept(
        self: Arc<Self>,
        mut req: Request<Incoming>,
        peer: SocketAddr,
        spawner: &NodeContext,
    ) -> Response<Full<Bytes>> {
        let headers = req.headers();
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        let has_token = |value: Option<&str>, token: &str| {
            value.is_some_and(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case(token)))
        };
        if req.method() != hyper::Method::GET
            || !has_token(header(UPGRADE.as_str()), "websocket")
            || !has_token(header(CONNECTION.as_str()), "upgrade")
        {
            return plain_response(StatusCode::BAD_REQUEST, "saludo WebSocket no válido");
        }
        if header("sec-websocket-version") != Some("13") {
            let mut response =
                plain_response(StatusCode::BAD_REQUEST, "versión de WebSocket no soportada");
            response
                .headers_mut()
                .insert("sec-websocket-version", HeaderValue::from_static("13"));
            return response;
        }
        let Some(key) = header("sec-websocket-key") else {
            return plain_response(StatusCode::BAD_REQUEST, "falta Sec-WebSocket-Key");
        };
        let accept = derive_accept_key(key.as_bytes());
        // Como el `ws` de Node.js: se acepta el primer subprotocolo ofrecido.
        let protocol = header("sec-websocket-protocol")
            .and_then(|p| p.split(',').map(str::trim).find(|p| !p.is_empty()))
            .map(String::from);

        let upgrade = hyper::upgrade::on(&mut req);
        let endpoint = self;
        spawner.spawn(async move {
            match upgrade.await {
                Ok(upgraded) => {
                    let ws = WebSocketStream::from_raw_socket(
                        TokioIo::new(upgraded),
                        Role::Server,
                        None,
                    )
                    .await;
                    // Lo que llegue mientras tanto espera en la conexión.
                    endpoint.settings.starting.finished().await;
                    endpoint.serve(ws).await;
                }
                Err(e) => warn!("WebSocket de {peer}: no se pudo abrir la conexión: {e}"),
            }
        });

        let mut response = Response::new(Full::new(Bytes::new()));
        *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
        let headers = response.headers_mut();
        headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
        headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
        if let Ok(accept) = HeaderValue::from_str(&accept) {
            headers.insert("sec-websocket-accept", accept);
        }
        if let Some(protocol) = protocol.and_then(|p| HeaderValue::from_str(&p).ok()) {
            headers.insert("sec-websocket-protocol", protocol);
        }
        response
    }

    /// Servidor: atiende una conexión aceptada hasta que se cierra.
    async fn serve<S>(&self, ws: WebSocketStream<S>)
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let id = session_id();
        let (tx, rx) = mpsc::unbounded_channel();
        let count = {
            let mut sessions = lock(&self.sessions);
            sessions.insert(id.clone(), tx);
            sessions.len()
        };
        self.notify(connected(Some(count), &id)).await;
        let result = self.session(ws, rx, &id, None).await;
        let count = {
            let mut sessions = lock(&self.sessions);
            sessions.remove(&id);
            sessions.len()
        };
        if let Err(e) = result {
            warn!("[{}] conexión WebSocket {id}: {e}", self.settings.label);
            self.notify(failed(&id)).await;
        }
        self.notify(disconnected(Some(count), &id)).await;
    }

    /// Cliente: conecta y reconecta hasta que hay que cerrar.
    async fn run_client(self: Arc<Self>, client: Arc<ClientSettings>) {
        let _finished = self.finished.clone().drop_guard();
        // Puede que llame a un `websocket-listener` de este mismo despliegue, y
        // los nodos que arranquen después no se enterarían de que ha conectado.
        tokio::select! {
            _ = self.closing.cancelled() => return,
            _ = self.settings.starting.finished() => {}
        }
        loop {
            if self.closing.is_cancelled() {
                return;
            }
            let id = session_id();
            let connected_ws = tokio::select! {
                _ = self.closing.cancelled() => return,
                result = connect(&client) => result,
            };
            match connected_ws {
                Ok(ws) => {
                    let (tx, rx) = mpsc::unbounded_channel();
                    *lock(&self.current) = Some(tx);
                    self.notify(connected(None, &id)).await;
                    let result = self.session(ws, rx, &id, client.heartbeat).await;
                    *lock(&self.current) = None;
                    if let Err(e) = result {
                        warn!(
                            "[{}] conexión WebSocket con {}: {e}",
                            self.settings.label, client.url
                        );
                        self.notify(failed(&id)).await;
                    }
                }
                Err(e) => {
                    warn!(
                        "[{}] no se pudo conectar con {}: {e:#}",
                        self.settings.label, client.url
                    );
                    self.notify(failed(&id)).await;
                }
            }
            self.notify(disconnected(None, &id)).await;
            tokio::select! {
                _ = self.closing.cancelled() => return,
                _ = sleep(RECONNECT) => {}
            }
        }
    }

    /// Lee y escribe en una conexión hasta que se cierra. Un `Err` es un
    /// fallo de la conexión (no un cierre normal).
    async fn session<S>(
        &self,
        ws: WebSocketStream<S>,
        mut rx: mpsc::UnboundedReceiver<Message>,
        id: &str,
        heartbeat: Option<Duration>,
    ) -> std::result::Result<(), String>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let (mut sink, mut stream) = ws.split();
        // Sin latido, un intervalo que no llega a sonar.
        let period = heartbeat.unwrap_or(Duration::from_secs(365 * 24 * 3600));
        let mut ticks = interval_at(tokio::time::Instant::now() + period, period);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut waiting_pong = false;
        loop {
            tokio::select! {
                _ = self.closing.cancelled() => {
                    // Cierre ordenado: se avisa y se espera la respuesta un rato.
                    let _ = sink.send(Message::Close(None)).await;
                    let _ = timeout(CLOSE_TIMEOUT, async {
                        while let Some(Ok(_)) = stream.next().await {}
                    })
                    .await;
                    return Ok(());
                }
                out = rx.recv() => match out {
                    Some(message) => {
                        sink.send(message).await.map_err(|e| e.to_string())?;
                    }
                    None => return Ok(()),
                },
                _ = ticks.tick(), if heartbeat.is_some() => {
                    if waiting_pong {
                        return Err("timeout".to_string());
                    }
                    waiting_pong = true;
                    sink.send(Message::Ping(Bytes::new())).await.map_err(|e| e.to_string())?;
                }
                incoming = stream.next() => match incoming {
                    Some(Ok(Message::Text(text))) => {
                        self.deliver(Variant::String(text.as_str().to_string()), id).await;
                    }
                    Some(Ok(Message::Binary(data))) => {
                        self.deliver(Variant::Bytes(data), id).await;
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => waiting_pong = false,
                    Some(Ok(Message::Close(_))) | None => return Ok(()),
                    Some(Ok(Message::Frame(_))) => {}
                    Some(Err(e)) => return Err(e.to_string()),
                },
            }
        }
    }

    /// Entrega a los `websocket in` lo que llega por una conexión.
    async fn deliver(&self, data: Variant, id: &str) {
        let inputs = lock(&self.inputs).clone();
        if inputs.is_empty() {
            return;
        }
        let mut msg = if self.settings.wholemsg {
            whole_msg(data)
        } else {
            Object::from_iter([("payload".to_string(), data)])
        };
        msg.insert(
            "_session".to_string(),
            variant!({"type": "websocket", "id": id}),
        );
        let msg = Msg::from_object(msg);
        for ctx in inputs {
            ctx.send(msg.clone()).await;
        }
    }

    /// Publica un estado en todos los nodos que usan el endpoint.
    async fn notify(&self, status: Variant) {
        let users = lock(&self.users).clone();
        for ctx in users {
            ctx.status(status.clone()).await;
        }
    }

    /// Envía a todas las conexiones (o a la del cliente).
    fn broadcast(&self, message: Message) -> Result<()> {
        match &self.settings.mode {
            Mode::Server { .. } => {
                for session in lock(&self.sessions).values() {
                    let _ = session.send(message.clone());
                }
                Ok(())
            }
            Mode::Client(_) => match &*lock(&self.current) {
                Some(session) if session.send(message).is_ok() => Ok(()),
                _ => bail!("la conexión WebSocket no está abierta"),
            },
        }
    }

    /// Envía a una conexión concreta del servidor. Como en Node-RED, si no
    /// existe (o es un cliente) no se envía nada.
    fn reply(&self, id: &str, message: Message) {
        if let Some(session) = lock(&self.sessions).get(id) {
            let _ = session.send(message);
        }
    }
}

/// `wholemsg`: el mensaje que llegó como JSON; si no es un objeto, va en
/// `payload`, y si no es JSON, `payload` lleva lo que llegó.
fn whole_msg(data: Variant) -> Object {
    let text = match &data {
        Variant::String(text) => text.clone(),
        Variant::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        _ => String::new(),
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => match Variant::from(Value::Object(map)) {
            Variant::Object(object) => object,
            _ => Object::new(),
        },
        Ok(other) => Object::from_iter([("payload".to_string(), Variant::from(other))]),
        Err(_) => Object::from_iter([("payload".to_string(), data)]),
    }
}

/// Abre la conexión de un cliente: TCP, TLS si es `wss://` y el saludo.
async fn connect(client: &ClientSettings) -> Result<WebSocketStream<Box<dyn Stream>>> {
    let tcp = TcpStream::connect((client.host.as_str(), client.port)).await?;
    let _ = tcp.set_nodelay(true);
    #[cfg(feature = "tls")]
    let stream: Box<dyn Stream> = match &client.tls {
        Some(tls) => Box::new(tls.connect(&client.host, tcp).await?),
        None => Box::new(tcp),
    };
    #[cfg(not(feature = "tls"))]
    let stream: Box<dyn Stream> = Box::new(tcp);

    let mut request = client.url.as_str().into_client_request()?;
    let headers = request.headers_mut();
    if !client.subprotocols.is_empty() {
        headers.insert(
            "sec-websocket-protocol",
            HeaderValue::from_str(&client.subprotocols.join(", "))?,
        );
    }
    for (name, value) in &client.headers {
        headers.insert(name.clone(), value.clone());
    }
    let (ws, _response) = tokio_tungstenite::client_async(request, stream).await?;
    Ok(ws)
}

/// Una conexión, en claro o cifrada con TLS.
trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

fn plain_response(status: StatusCode, text: &str) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(text.to_string())));
    *response.status_mut() = status;
    response.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

// ---------------------------------------------------------------------------
// Estados, como los de Node-RED (con `event` y `_session`)

/// «conectado» en un cliente; en un servidor, cuántas conexiones hay.
fn connected(count: Option<usize>, id: &str) -> Variant {
    let text = match count {
        None => "conectado".to_string(),
        Some(1) => "1 conectado".to_string(),
        Some(n) => format!("{n} conectados"),
    };
    variant!({"fill": "green", "shape": "dot", "text": text, "event": "connect",
              "_session": {"type": "websocket", "id": id}})
}

fn disconnected(count: Option<usize>, id: &str) -> Variant {
    match count {
        Some(n) if n > 0 => {
            let mut status = connected(count, id);
            if let Variant::Object(map) = &mut status {
                map.insert("event".to_string(), Variant::from("disconnect"));
            }
            status
        }
        _ => variant!({"fill": "red", "shape": "ring", "text": "desconectado",
                       "event": "disconnect", "_session": {"type": "websocket", "id": id}}),
    }
}

fn failed(id: &str) -> Variant {
    variant!({"fill": "red", "shape": "ring", "text": "error", "event": "error",
              "_session": {"type": "websocket", "id": id}})
}

// ---------------------------------------------------------------------------
// websocket-listener y websocket-client

/// El nodo de configuración en sí: comprueba la configuración al desplegar
/// y, si es un `websocket-listener`, monta su ruta aunque nadie lo use.
struct WebSocketConfig {
    settings: Settings,
    starting: Option<PendingStart>,
}

fn build_config(cfg: &NodeConfig, site: &Site) -> Result<Box<dyn Node>> {
    let settings = Settings::from_node(cfg, cfg, site)?;
    let starting = Some(site.starting.begin());
    Ok(Box::new(WebSocketConfig { settings, starting }))
}

#[async_trait]
impl Node for WebSocketConfig {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        // Se suelta al salir, haya ido bien o mal.
        let _starting = self.starting.take();
        if matches!(self.settings.mode, Mode::Server { .. }) {
            Endpoint::of(ctx, &self.settings).mount(ctx).await?;
        }
        Ok(())
    }

    async fn on_msg(&mut self, _msg: Msg, _ctx: &NodeContext) -> Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// websocket in

struct WebSocketIn {
    settings: Settings,
    starting: Option<PendingStart>,
}

fn build_in(cfg: &NodeConfig, site: &Site) -> Result<Box<dyn Node>> {
    let settings = Settings::resolve(cfg, &endpoint_id(cfg)?, site)?;
    let starting = Some(site.starting.begin());
    Ok(Box::new(WebSocketIn { settings, starting }))
}

#[async_trait]
impl Node for WebSocketIn {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        Endpoint::of(ctx, &self.settings).add_user(ctx, true);
        self.starting = None;
        Ok(())
    }

    async fn on_msg(&mut self, _msg: Msg, _ctx: &NodeContext) -> Result<()> {
        // `websocket in` no tiene entrada: lo que llegue por cable se descarta.
        Ok(())
    }

    async fn stop(&mut self, ctx: &NodeContext) -> Result<()> {
        Endpoint::of(ctx, &self.settings).remove_user(ctx).await;
        ctx.status(Variant::Object(Object::new())).await;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// websocket out

struct WebSocketOut {
    settings: Settings,
    starting: Option<PendingStart>,
}

fn build_out(cfg: &NodeConfig, site: &Site) -> Result<Box<dyn Node>> {
    let settings = Settings::resolve(cfg, &endpoint_id(cfg)?, site)?;
    let starting = Some(site.starting.begin());
    Ok(Box::new(WebSocketOut { settings, starting }))
}

/// Lo que se envía por un mensaje: con `wholemsg`, el mensaje entero (sin
/// `_session`) como JSON; si no, `payload`: los bytes tal cual y lo demás
/// como texto. Como en Node-RED, un texto vacío no se envía.
fn outgoing(msg: &Msg, wholemsg: bool) -> Option<Message> {
    if wholemsg {
        let mut object = msg.as_object().clone();
        object.shift_remove("_session");
        return Some(Message::text(Variant::Object(object).to_json().to_string()));
    }
    match msg.get("payload")? {
        Variant::Bytes(bytes) => Some(Message::binary(bytes.clone())),
        other => {
            let text = to_js_string(other);
            (!text.is_empty()).then(|| Message::text(text))
        }
    }
}

#[async_trait]
impl Node for WebSocketOut {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        Endpoint::of(ctx, &self.settings).add_user(ctx, false);
        self.starting = None;
        Ok(())
    }

    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        let Some(message) = outgoing(&msg, self.settings.wholemsg) else {
            return Ok(());
        };
        let endpoint = Endpoint::of(ctx, &self.settings);
        let session = msg
            .get("_session")
            .filter(|s| s.get("type").and_then(Variant::as_str) == Some("websocket"));
        match session {
            Some(session) => {
                let id = session.get("id").map(to_js_string).unwrap_or_default();
                endpoint.reply(&id, message);
            }
            None => {
                if let Err(e) = endpoint.broadcast(message) {
                    // Node-RED solo avisa: no es un error que llegue a `catch`.
                    warn!("[{}] no se pudo enviar: {e}", ctx.label());
                }
            }
        }
        Ok(())
    }

    async fn stop(&mut self, ctx: &NodeContext) -> Result<()> {
        Endpoint::of(ctx, &self.settings).remove_user(ctx).await;
        ctx.status(Variant::Object(Object::new())).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_msg_parses_objects_and_wraps_the_rest() {
        let msg = whole_msg(Variant::from(r#"{"payload": 1, "topic": "t"}"#));
        assert_eq!(Variant::Object(msg), variant!({"payload": 1, "topic": "t"}));
        let msg = whole_msg(Variant::from("[1, 2]"));
        assert_eq!(Variant::Object(msg), variant!({"payload": [1, 2]}));
        let msg = whole_msg(Variant::from("no es JSON"));
        assert_eq!(Variant::Object(msg), variant!({"payload": "no es JSON"}));
        let msg = whole_msg(Variant::bytes(&b"{\"a\": true}"[..]));
        assert_eq!(Variant::Object(msg), variant!({"a": true}));
        let msg = whole_msg(Variant::bytes(&[0xff, 0x00][..]));
        assert_eq!(
            Variant::Object(msg),
            Variant::Object(Object::from_iter([(
                "payload".to_string(),
                Variant::bytes(&[0xff, 0x00][..])
            )]))
        );
    }

    #[test]
    fn outgoing_follows_node_red() {
        let msg = Msg::with_payload("hola");
        assert_eq!(outgoing(&msg, false), Some(Message::text("hola")));
        let msg = Msg::with_payload(Variant::bytes(&[1, 2, 3][..]));
        assert_eq!(
            outgoing(&msg, false),
            Some(Message::binary(vec![1u8, 2, 3]))
        );
        let msg = Msg::with_payload(variant!({"a": 1}));
        assert_eq!(outgoing(&msg, false), Some(Message::text(r#"{"a":1}"#)));
        assert_eq!(outgoing(&Msg::with_payload(""), false), None);
        assert_eq!(outgoing(&Msg::new(), false), None);
        assert_eq!(
            outgoing(&Msg::with_payload(false), false),
            Some(Message::text("false"))
        );
    }

    #[test]
    fn headers_like_the_editor_saves_them() {
        let header = |k: &str, kv: &str, v: &str, vv: &str| RawHeader {
            key_type: k.into(),
            key_value: kv.into(),
            value_type: v.into(),
            value_value: vv.into(),
        };
        let (name, value) = header_pair(&header("other", "X-Uno", "other", "1"), &Env::default())
            .unwrap()
            .unwrap();
        assert_eq!((name.as_str(), value.to_str().unwrap()), ("x-uno", "1"));
        let (name, value) = header_pair(&header("Content-Type", "", "application/json", ""), &Env::default())
            .unwrap()
            .unwrap();
        assert_eq!(
            (name.as_str(), value.to_str().unwrap()),
            ("content-type", "application/json")
        );
        assert!(
            header_pair(&header("other", "", "other", "x"), &Env::default())
                .unwrap()
                .is_none()
        );
        assert!(header_pair(&header("other", "mal nombre", "other", "x"), &Env::default()).is_err());
    }
}
