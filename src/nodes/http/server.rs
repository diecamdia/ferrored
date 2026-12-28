//! `http in` y `http response`: el servidor HTTP del despliegue.
//!
//! Cada `http in` apunta su ruta (método y URL, con parámetros `:nombre` y
//! comodines `*` como en Express) en un servidor compartido por todo el
//! despliegue. Cada petición que encaja sale del `http in` como un mensaje con
//! `msg.req` y `msg.res`; `msg.res` lleva el id de la petición pendiente, que
//! el `http response` usa para contestar.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde::Deserialize;
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::{OnceCell, oneshot};
use tracing::{info, warn};

use super::{HttpSettings, msg_headers};
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::to_js_string;
use crate::variant::{Object, Variant};

// ---------------------------------------------------------------------------
// Rutas

/// Un trozo de la ruta de un `http in`.
#[derive(Debug, Clone, PartialEq)]
enum Segment {
    Literal(String),
    /// `:nombre` o, si es opcional, `:nombre?`.
    Param {
        name: String,
        optional: bool,
    },
    /// `*`: el resto de la ruta, que llega como `msg.req.params["0"]`.
    Wildcard,
}

/// La URL de un `http in` ya troceada.
#[derive(Debug, Clone, PartialEq)]
struct Pattern(Vec<Segment>);

impl Pattern {
    fn parse(url: &str) -> Result<Self> {
        let url = url.trim();
        if url.is_empty() {
            bail!("falta la URL");
        }
        // Node-RED añade la barra inicial si falta.
        let url = url.strip_prefix('/').unwrap_or(url);
        let mut segments = Vec::new();
        for part in url.split('/') {
            if part.is_empty() {
                continue;
            }
            let segment = if part == "*" {
                Segment::Wildcard
            } else if let Some(param) = part.strip_prefix(':') {
                let (name, optional) = match param.strip_suffix('?') {
                    Some(name) => (name, true),
                    None => (param, false),
                };
                if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    bail!("parámetro de ruta no soportado todavía: «{part}»");
                }
                Segment::Param {
                    name: name.to_string(),
                    optional,
                }
            } else if part.contains(['(', ')', '*', '+', '?', ':', '[', ']']) {
                bail!("expresiones en la URL no soportadas todavía: «{part}»");
            } else {
                Segment::Literal(part.to_lowercase())
            };
            segments.push(segment);
        }
        Ok(Pattern(segments))
    }

    /// Los parámetros de la ruta si `path` encaja. Como en Express, sin
    /// distinguir mayúsculas y con la barra final opcional.
    fn matches(&self, path: &str) -> Option<Object> {
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let mut params = Object::new();
        match_from(&self.0, &parts, &mut params).then_some(params)
    }
}

fn decode(part: &str) -> String {
    percent_decode_str(part).decode_utf8_lossy().into_owned()
}

fn match_from(segments: &[Segment], parts: &[&str], params: &mut Object) -> bool {
    let Some((segment, rest)) = segments.split_first() else {
        return parts.is_empty();
    };
    match segment {
        Segment::Literal(text) => {
            parts
                .first()
                .is_some_and(|p| decode(p).to_lowercase() == *text)
                && match_from(rest, &parts[1..], params)
        }
        Segment::Param { name, optional } => {
            if let Some(part) = parts.first()
                && match_from(rest, &parts[1..], params)
            {
                params.insert(name.clone(), Variant::String(decode(part)));
                return true;
            }
            *optional && match_from(rest, parts, params)
        }
        Segment::Wildcard => {
            // El comodín se come lo justo para que encaje el resto.
            for taken in (0..=parts.len()).rev() {
                if match_from(rest, &parts[taken..], params) {
                    let value = parts[..taken]
                        .iter()
                        .map(|p| decode(p))
                        .collect::<Vec<_>>()
                        .join("/");
                    params.insert("0".to_string(), Variant::String(value));
                    return true;
                }
            }
            false
        }
    }
}

// ---------------------------------------------------------------------------
// El servidor compartido

/// La respuesta que prepara un `http response`.
struct Reply {
    status: StatusCode,
    headers: Vec<(HeaderName, HeaderValue)>,
    body: Bytes,
}

/// Peticiones que esperan su `http response`, por el id de `msg.res._res`.
#[derive(Default)]
struct Pending(Mutex<HashMap<String, oneshot::Sender<Reply>>>);

impl Pending {
    fn of(ctx: &NodeContext) -> Arc<Pending> {
        ctx.shared("http:pending", Pending::default)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, oneshot::Sender<Reply>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Quita la petición de las pendientes cuando termina, se conteste o no.
struct PendingGuard<'a> {
    pending: &'a Pending,
    id: String,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.pending.lock().remove(&self.id);
    }
}

struct Route {
    method: hyper::Method,
    pattern: Pattern,
    /// El `http in` que la atiende: los mensajes salen por él.
    ctx: NodeContext,
}

struct Server {
    settings: HttpSettings,
    routes: Mutex<Vec<Route>>,
    pending: Arc<Pending>,
    /// Rutas de los `websocket-listener`: atienden las peticiones de upgrade.
    #[cfg(feature = "websocket")]
    upgrades: Mutex<HashMap<String, super::UpgradeHandler>>,
    /// Las páginas de los paneles.
    #[cfg(feature = "panel")]
    pages: Mutex<Vec<super::Pages>>,
    /// Se abre una sola vez, con el primer `http in` que arranca.
    listening: OnceCell<std::result::Result<SocketAddr, String>>,
}

impl Server {
    fn of(ctx: &NodeContext, settings: &HttpSettings) -> Arc<Server> {
        let pending = Pending::of(ctx);
        ctx.shared("http:server", || Server {
            settings: settings.clone(),
            routes: Mutex::new(Vec::new()),
            pending,
            #[cfg(feature = "websocket")]
            upgrades: Mutex::new(HashMap::new()),
            #[cfg(feature = "panel")]
            pages: Mutex::new(Vec::new()),
            listening: OnceCell::new(),
        })
    }

    fn add_route(&self, route: Route) {
        self.routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(route);
    }

    /// Abre el puerto la primera vez; las siguientes devuelve lo mismo.
    async fn listen(self: &Arc<Self>, ctx: &NodeContext) -> Result<SocketAddr> {
        let result = self
            .listening
            .get_or_init(|| async {
                if let Some(mount) = &self.settings.mount {
                    // Sin puerto propio: el servidor de fuera llama a este. Con
                    // una referencia débil, para no alargar la vida del despliegue.
                    let server = Arc::downgrade(self);
                    mount.set(Arc::new(move |req, peer| {
                        let server = server.upgrade();
                        Box::pin(async move {
                            match server {
                                Some(server) => server.handle(req, peer).await,
                                None => text_response(StatusCode::NOT_FOUND, "el flujo se ha parado".into()),
                            }
                        })
                    }));
                    info!("rutas de los «http in» montadas en el servidor de {}", mount.addr);
                    return Ok(mount.addr);
                }
                let listener = TcpListener::bind(self.settings.listen)
                    .await
                    .map_err(|e| format!("no se pudo escuchar en {}: {e}", self.settings.listen))?;
                let addr = listener.local_addr().map_err(|e| e.to_string())?;
                info!("servidor HTTP escuchando en {addr}");
                let server = self.clone();
                let spawner = ctx.clone();
                ctx.spawn(async move { server.accept(listener, spawner).await });
                Ok(addr)
            })
            .await;
        result.clone().map_err(|e| anyhow!(e))
    }

    async fn accept(self: Arc<Self>, listener: TcpListener, ctx: NodeContext) {
        loop {
            let (stream, peer) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(e) => {
                    warn!("servidor HTTP: no se pudo aceptar una conexión: {e}");
                    continue;
                }
            };
            let _ = stream.set_nodelay(true);
            let server = self.clone();
            ctx.spawn(async move {
                let service = service_fn(move |req| {
                    let server = server.clone();
                    async move { Ok::<_, Infallible>(server.handle(req, peer).await) }
                });
                // Un error aquí es de la conexión (el cliente se fue, basura…).
                // Con plazo para las cabeceras: sin él, conexiones que no
                // terminan de mandarlas agotan los descriptores (slowloris).
                let _ = http1::Builder::new()
                    .timer(hyper_util::rt::TokioTimer::new())
                    .header_read_timeout(std::time::Duration::from_secs(30))
                    .serve_connection(TokioIo::new(stream), service)
                    .with_upgrades()
                    .await;
            });
        }
    }

    /// El `http in` que atiende la petición, con los parámetros de la ruta.
    fn route_for(&self, method: &hyper::Method, path: &str) -> Option<(NodeContext, Object)> {
        let routes = self.routes.lock().unwrap_or_else(|e| e.into_inner());
        // Como en Express, una ruta GET también atiende HEAD.
        let wanted = |m: &hyper::Method| {
            m == method || (method == hyper::Method::HEAD && m == hyper::Method::GET)
        };
        routes.iter().filter(|r| wanted(&r.method)).find_map(|r| {
            r.pattern
                .matches(path)
                .map(|params| (r.ctx.clone(), params))
        })
    }

    async fn handle(&self, req: Request<Incoming>, peer: SocketAddr) -> Response<Full<Bytes>> {
        #[cfg(feature = "websocket")]
        if let Some(handler) = self.upgrade_for(&req) {
            return handler(req, peer);
        }
        #[cfg(feature = "panel")]
        if let Some(handler) = self.pages_for(req.uri().path()) {
            return handler(req, peer).await;
        }
        let method = req.method().clone();
        let path = req.uri().path().to_string();
        let Some((ctx, params)) = self.route_for(&method, &path) else {
            return text_response(StatusCode::NOT_FOUND, format!("Cannot {method} {path}"));
        };

        let (parts, body) = req.into_parts();
        let body = match Limited::new(body, self.settings.max_body).collect().await {
            Ok(collected) => collected.to_bytes(),
            Err(e)
                if e.downcast_ref::<http_body_util::LengthLimitError>()
                    .is_some() =>
            {
                return text_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "request entity too large".into(),
                );
            }
            Err(_) => {
                return text_response(StatusCode::BAD_REQUEST, "no se pudo leer el cuerpo".into());
            }
        };
        let content_type = parts
            .headers
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let body = match parse_body(content_type, body) {
            Ok(body) => body,
            Err(e) => return text_response(StatusCode::BAD_REQUEST, e.to_string()),
        };

        let id = format!("{:016x}{:016x}", fastrand::u64(..), fastrand::u64(..));
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(id.clone(), tx);
        let _guard = PendingGuard {
            pending: &self.pending,
            id: id.clone(),
        };

        let msg = build_msg(&parts, &params, body, peer, &id);
        ctx.send(msg).await;

        match tokio::time::timeout(self.settings.response_timeout, rx).await {
            Ok(Ok(reply)) => {
                let mut response = Response::new(Full::new(if method == hyper::Method::HEAD {
                    Bytes::new()
                } else {
                    reply.body
                }));
                *response.status_mut() = reply.status;
                let headers = response.headers_mut();
                for (name, value) in reply.headers {
                    headers.append(name, value);
                }
                response
            }
            Ok(Err(_)) => text_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "el flujo se ha parado".into(),
            ),
            Err(_) => {
                warn!(
                    "[{}] nadie contestó a {method} {path} a tiempo",
                    ctx.label()
                );
                text_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "el flujo no ha respondido a tiempo".into(),
                )
            }
        }
    }
}

#[cfg(feature = "websocket")]
impl Server {
    /// El `websocket-listener` que atiende la petición, si es un upgrade a
    /// WebSocket en una de sus rutas (la ruta exacta, como Node-RED).
    fn upgrade_for(&self, req: &Request<Incoming>) -> Option<super::UpgradeHandler> {
        let wants_websocket = req
            .headers()
            .get(hyper::header::UPGRADE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case("websocket")));
        if !wants_websocket {
            return None;
        }
        self.upgrades
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(req.uri().path())
            .cloned()
    }
}

/// Monta la ruta `path` de un `websocket-listener` en el servidor HTTP del
/// despliegue (y lo abre si aún no lo estaba). Falla si otra ya la tiene.
#[cfg(feature = "websocket")]
pub(crate) async fn mount_websocket(
    ctx: &NodeContext,
    settings: &HttpSettings,
    path: &str,
    handler: super::UpgradeHandler,
) -> Result<SocketAddr> {
    let server = Server::of(ctx, settings);
    {
        let mut upgrades = server.upgrades.lock().unwrap_or_else(|e| e.into_inner());
        if upgrades.contains_key(path) {
            bail!("no puede haber dos websocket-listener en la misma ruta: {path}");
        }
        upgrades.insert(path.to_string(), handler);
    }
    server.listen(ctx).await
}

#[cfg(feature = "panel")]
impl Server {
    fn pages_for(&self, path: &str) -> Option<super::Handler> {
        let pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
        pages
            .iter()
            .find(|p| (p.owns)(path))
            .map(|p| p.handler.clone())
    }
}

/// Monta las páginas de un panel en el servidor HTTP del despliegue (y lo abre
/// si aún no lo estaba). Van antes que los `http in`.
#[cfg(feature = "panel")]
pub(crate) async fn mount_pages(
    ctx: &NodeContext,
    settings: &HttpSettings,
    pages: super::Pages,
) -> Result<SocketAddr> {
    let server = Server::of(ctx, settings);
    server
        .pages
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(pages);
    server.listen(ctx).await
}

fn text_response(status: StatusCode, text: String) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(text)));
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    response
}

/// El tipo MIME sin parámetros y en minúsculas: `text/plain; charset=utf-8` → `text/plain`.
fn mime(content_type: &str) -> String {
    content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

/// El cuerpo como lo dejan los analizadores de Node-RED: JSON y formularios
/// como objetos, el texto como cadena y lo binario como bytes.
fn parse_body(content_type: &str, body: Bytes) -> Result<Variant> {
    let mime = mime(content_type);
    let (kind, subtype) = mime.split_once('/').unwrap_or((mime.as_str(), ""));
    if subtype == "json" || subtype.ends_with("+json") {
        if body.iter().all(u8::is_ascii_whitespace) {
            return Ok(Variant::Object(Object::new()));
        }
        let json: Value =
            serde_json::from_slice(&body).map_err(|e| anyhow!("JSON no válido: {e}"))?;
        return Ok(json.into());
    }
    if mime == "application/x-www-form-urlencoded" {
        return Ok(Variant::Object(parse_query(&body)));
    }
    let text = mime.is_empty()
        || kind == "text"
        || subtype == "xml"
        || subtype.ends_with("+xml")
        || (kind == "application" && !matches!(subtype, "octet-stream" | "cbor" | "x-protobuf"));
    Ok(if text {
        Variant::String(String::from_utf8_lossy(&body).into_owned())
    } else {
        Variant::bytes(body)
    })
}

/// Una cadena de consulta como objeto; las claves repetidas forman un array.
fn parse_query(query: &[u8]) -> Object {
    let mut out = Object::new();
    for (key, value) in form_urlencoded::parse(query) {
        let value = Variant::String(value.into_owned());
        match out.get_mut(key.as_ref()) {
            Some(Variant::Array(items)) => items.push(value),
            Some(existing) => {
                let first = std::mem::take(existing);
                *existing = Variant::Array(vec![first, value]);
            }
            None => {
                out.insert(key.into_owned(), value);
            }
        }
    }
    out
}

fn build_msg(
    parts: &hyper::http::request::Parts,
    params: &Object,
    body: Variant,
    peer: SocketAddr,
    id: &str,
) -> Msg {
    let query = parse_query(parts.uri.query().unwrap_or("").as_bytes());
    let mut headers = Object::new();
    for (name, value) in &parts.headers {
        let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
        match headers.get_mut(name.as_str()) {
            // Como en Node.js: varias `set-cookie` forman un array y el resto
            // de cabeceras repetidas se juntan con comas.
            Some(Variant::Array(items)) => items.push(Variant::String(value)),
            Some(Variant::String(prev)) => {
                prev.push_str(", ");
                prev.push_str(&value);
            }
            _ if name == hyper::header::SET_COOKIE => {
                headers.insert(
                    name.to_string(),
                    Variant::Array(vec![Variant::String(value)]),
                );
            }
            _ => {
                headers.insert(name.to_string(), Variant::String(value));
            }
        }
    }
    let cookies = headers
        .get("cookie")
        .and_then(Variant::as_str)
        .map(parse_cookies)
        .unwrap_or_default();
    let host = headers.get("host").and_then(Variant::as_str).unwrap_or("");
    let hostname = host
        .rsplit_once(':')
        .filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit()));
    let hostname = hostname.map_or(host, |(name, _)| name).to_string();
    let url = parts
        .uri
        .path_and_query()
        .map_or("/", |pq| pq.as_str())
        .to_string();

    let is_get = parts.method == hyper::Method::GET;
    let payload = if is_get {
        Variant::Object(query.clone())
    } else {
        body.clone()
    };
    let mut req = Object::new();
    req.insert("method".into(), Variant::String(parts.method.to_string()));
    req.insert("url".into(), Variant::String(url.clone()));
    req.insert("originalUrl".into(), Variant::String(url));
    req.insert("path".into(), Variant::String(parts.uri.path().to_string()));
    req.insert("baseUrl".into(), Variant::String(String::new()));
    req.insert("protocol".into(), Variant::String("http".into()));
    req.insert("hostname".into(), Variant::String(hostname));
    req.insert("ip".into(), Variant::String(peer.ip().to_string()));
    req.insert("headers".into(), Variant::Object(headers));
    req.insert("params".into(), Variant::Object(params.clone()));
    req.insert("query".into(), Variant::Object(query));
    req.insert("cookies".into(), Variant::Object(cookies));
    req.insert(
        "body".into(),
        if is_get {
            Variant::Object(Object::new())
        } else {
            body
        },
    );

    let mut res = Object::new();
    res.insert("_res".into(), Variant::String(id.to_string()));

    let mut msg = Object::new();
    msg.insert("req".into(), Variant::Object(req));
    msg.insert("res".into(), Variant::Object(res));
    msg.insert("payload".into(), payload);
    Msg::from_object(msg)
}

fn parse_cookies(header: &str) -> Object {
    let mut out = Object::new();
    for pair in header.split(';') {
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        if !name.is_empty() && !out.contains_key(name) {
            out.insert(name.to_string(), Variant::String(decode(value)));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// http in

const METHODS: &[&str] = &["get", "post", "put", "delete", "patch"];

#[derive(Deserialize)]
struct HttpInConfig {
    #[serde(default)]
    url: String,
    #[serde(default)]
    method: String,
    #[serde(default, deserialize_with = "crate::lenient::opt_bool")]
    upload: Option<bool>,
}

struct HttpIn {
    method: hyper::Method,
    pattern: Pattern,
    settings: HttpSettings,
}

pub(super) fn build_in(cfg: &NodeConfig, settings: &HttpSettings) -> Result<Box<dyn Node>> {
    let c: HttpInConfig = cfg.parse()?;
    let method = c.method.trim().to_ascii_lowercase();
    if !METHODS.contains(&method.as_str()) {
        bail!("método HTTP no soportado: «{}»", c.method);
    }
    if c.upload == Some(true) {
        bail!("la subida de ficheros (multipart) no está soportada todavía");
    }
    let pattern = Pattern::parse(&c.url)?;
    let method = hyper::Method::from_bytes(method.to_ascii_uppercase().as_bytes())?;
    Ok(Box::new(HttpIn {
        method,
        pattern,
        settings: settings.clone(),
    }))
}

#[async_trait]
impl Node for HttpIn {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        let server = Server::of(ctx, &self.settings);
        server.add_route(Route {
            method: self.method.clone(),
            pattern: self.pattern.clone(),
            ctx: ctx.clone(),
        });
        server.listen(ctx).await?;
        Ok(())
    }

    async fn on_msg(&mut self, _msg: Msg, _ctx: &NodeContext) -> Result<()> {
        // `http in` no tiene entrada: lo que llegue por cable se descarta.
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// http response

#[derive(Deserialize)]
struct HttpResponseConfig {
    #[serde(
        default,
        rename = "statusCode",
        deserialize_with = "crate::lenient::opt_f64"
    )]
    status_code: Option<f64>,
    #[serde(default)]
    headers: Option<serde_json::Map<String, Value>>,
}

struct HttpResponse {
    status: Option<StatusCode>,
    headers: Vec<(String, Variant)>,
}

fn status_code(value: f64) -> Result<StatusCode> {
    if value.fract() != 0.0 || !(100.0..=999.0).contains(&value) {
        bail!("código de estado HTTP no válido: {value}");
    }
    StatusCode::from_u16(value as u16)
        .map_err(|_| anyhow!("código de estado HTTP no válido: {value}"))
}

pub(super) fn build_response(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: HttpResponseConfig = cfg.parse()?;
    let status = c.status_code.map(status_code).transpose()?;
    let mut headers = Vec::new();
    for (name, value) in c.headers.unwrap_or_default() {
        let value = match value {
            Value::String(s) => s,
            other => other.to_string(),
        };
        HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| anyhow!("cabecera no válida: «{name}»"))?;
        headers.push((name, Variant::String(value)));
    }
    Ok(Box::new(HttpResponse { status, headers }))
}

/// Caracteres que se escapan en el valor de una cookie, como
/// `encodeURIComponent`.
const COOKIE_VALUE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// El nombre de la cookie es un token y su `domain` y su `path` no llevan
/// `;` ni caracteres de control: si no, un nombre como `a=1; Domain=otro.com`
/// colaría atributos en la cabecera `Set-Cookie`.
fn cookie_safe(name: &str, spec: &Variant) -> bool {
    const SEPARATORS: &str = "()<>@,;:\\\"/[]?={} \t";
    let token = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_graphic() && !SEPARATORS.contains(c));
    let attribute_ok = |key: &str| match spec {
        Variant::Object(map) => map
            .get(key)
            .and_then(Variant::as_str)
            .is_none_or(|v| !v.chars().any(|c| c == ';' || c.is_control())),
        _ => true,
    };
    token && attribute_ok("domain") && attribute_ok("path")
}

/// Una entrada de `msg.cookies` como cabecera `Set-Cookie`, como
/// `res.cookie` de Express: un valor suelto o `{value, path, domain, maxAge,
/// httpOnly, secure, sameSite}`. Un valor nulo borra la cookie.
fn set_cookie(name: &str, spec: &Variant) -> String {
    let (value, options) = match spec {
        Variant::Object(map) if map.contains_key("value") || map.is_empty() => {
            (map.get("value").cloned().unwrap_or_default(), Some(map))
        }
        other => (other.clone(), None),
    };
    let option = |key: &str| options.and_then(|o| o.get(key));
    let mut cookie = if value.is_null() {
        format!("{name}=; Expires=Thu, 01 Jan 1970 00:00:00 GMT")
    } else {
        let text = match &value {
            Variant::Object(_) | Variant::Array(_) => format!("j:{}", value.to_json()),
            other => to_js_string(other),
        };
        format!("{name}={}", utf8_percent_encode(&text, COOKIE_VALUE))
    };
    if let Some(max_age) = option("maxAge").and_then(Variant::as_f64)
        && !value.is_null()
    {
        cookie.push_str(&format!("; Max-Age={}", (max_age / 1000.0).floor() as i64));
    }
    if let Some(domain) = option("domain").and_then(Variant::as_str) {
        cookie.push_str(&format!("; Domain={domain}"));
    }
    let path = option("path").and_then(Variant::as_str).unwrap_or("/");
    cookie.push_str(&format!("; Path={path}"));
    if option("httpOnly").and_then(Variant::as_bool) == Some(true) {
        cookie.push_str("; HttpOnly");
    }
    if option("secure").and_then(Variant::as_bool) == Some(true) {
        cookie.push_str("; Secure");
    }
    match option("sameSite") {
        Some(Variant::Bool(true)) => cookie.push_str("; SameSite=Strict"),
        Some(Variant::String(s)) => {
            let mut chars = s.chars();
            let first = chars
                .next()
                .map(|c| c.to_ascii_uppercase().to_string())
                .unwrap_or_default();
            cookie.push_str(&format!(
                "; SameSite={first}{}",
                chars.as_str().to_ascii_lowercase()
            ));
        }
        _ => {}
    }
    cookie
}

fn header_values(value: &Variant) -> Vec<String> {
    match value {
        Variant::Array(items) => items.iter().map(to_js_string).collect(),
        other => vec![to_js_string(other)],
    }
}

impl HttpResponse {
    fn reply(&self, msg: &Msg) -> Result<Reply> {
        let status = match self.status {
            Some(status) => status,
            None => match msg.get("statusCode") {
                None | Some(Variant::Null) => StatusCode::OK,
                Some(Variant::String(s)) if s.trim().is_empty() => StatusCode::OK,
                Some(value) => match crate::value::to_number(value) {
                    n if n.is_nan() || n == 0.0 => StatusCode::OK,
                    n => status_code(n)?,
                },
            },
        };

        // Las cabeceras del nodo mandan sobre las de `msg.headers`.
        let mut entries: Vec<(String, Variant)> = self.headers.clone();
        let taken: HashSet<String> = entries
            .iter()
            .map(|(k, _)| k.to_ascii_lowercase())
            .collect();
        entries.extend(
            msg_headers(msg.get("headers"))
                .into_iter()
                .filter(|(k, _)| !taken.contains(&k.to_ascii_lowercase())),
        );

        let mut headers = Vec::new();
        for (name, value) in &entries {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| anyhow!("cabecera no válida: «{name}»"))?;
            for value in header_values(value) {
                let value = HeaderValue::from_str(&value)
                    .map_err(|_| anyhow!("valor no válido en la cabecera «{name}»"))?;
                headers.push((name.clone(), value));
            }
        }
        if let Some(Variant::Object(cookies)) = msg.get("cookies") {
            for (name, spec) in cookies {
                if !cookie_safe(name, spec) {
                    return Err(anyhow!("cookie no válida: «{name}»"));
                }
                let value = HeaderValue::from_str(&set_cookie(name, spec))
                    .map_err(|_| anyhow!("cookie no válida: «{name}»"))?;
                headers.push((hyper::header::SET_COOKIE, value));
            }
        }

        let (body, default_type) = match msg.get("payload") {
            None => (Bytes::new(), None),
            Some(Variant::Bytes(bytes)) => (bytes.clone(), Some("application/octet-stream")),
            Some(Variant::String(text)) => {
                (Bytes::from(text.clone()), Some("text/html; charset=utf-8"))
            }
            Some(number @ Variant::Number(_)) => (
                Bytes::from(to_js_string(number)),
                Some("text/html; charset=utf-8"),
            ),
            // Objetos, arrays, booleanos y null van como JSON.
            Some(other) => (
                Bytes::from(other.to_json().to_string()),
                Some("application/json; charset=utf-8"),
            ),
        };
        if let Some(default_type) = default_type
            && !headers.iter().any(|(name, _)| name == CONTENT_TYPE)
        {
            headers.push((CONTENT_TYPE, HeaderValue::from_static(default_type)));
        }
        Ok(Reply {
            status,
            headers,
            body,
        })
    }
}

#[async_trait]
impl Node for HttpResponse {
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        let Some(id) = msg.get("res._res").and_then(Variant::as_str) else {
            warn!(
                "[{}] el mensaje no trae msg.res: no hay petición a la que responder",
                ctx.label()
            );
            return Ok(());
        };
        let reply = self.reply(&msg)?;
        let tx = Pending::of(ctx).lock().remove(id);
        let Some(tx) = tx else {
            bail!(
                "la petición ya no espera respuesta: ya se contestó, se agotó el tiempo o el cliente se fue"
            );
        };
        if tx.send(reply).is_err() {
            bail!("la petición ya no espera respuesta: el cliente se fue");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant;

    fn params(url: &str, path: &str) -> Option<Variant> {
        Pattern::parse(url)
            .unwrap()
            .matches(path)
            .map(Variant::Object)
    }

    #[test]
    fn cookies_cannot_smuggle_attributes() {
        assert!(cookie_safe("sesion", &Variant::from("abc")));
        assert!(!cookie_safe("a=1; Domain=otro.com", &Variant::from("x")));
        assert!(!cookie_safe("", &Variant::from("x")));
        let mut spec = crate::variant::Object::default();
        spec.insert("value".into(), Variant::from("x"));
        spec.insert("path".into(), Variant::from("/; Domain=otro.com"));
        assert!(!cookie_safe("sesion", &Variant::Object(spec)));
    }

    #[test]
    fn routes_match_like_express() {
        assert_eq!(params("/hola", "/hola"), Some(variant!({})));
        assert_eq!(params("hola", "/HOLA/"), Some(variant!({})));
        assert_eq!(params("/hola", "/hola/x"), None);
        assert_eq!(params("/", "/"), Some(variant!({})));
        assert_eq!(params("/u/:id", "/u/a%20b"), Some(variant!({"id": "a b"})));
        assert_eq!(params("/u/:id", "/u"), None);
        assert_eq!(params("/u/:id?", "/u"), Some(variant!({})));
        assert_eq!(
            params("/f/*", "/f/a/b.txt"),
            Some(variant!({"0": "a/b.txt"}))
        );
        assert_eq!(
            params("/f/*/fin", "/f/a/b/fin"),
            Some(variant!({"0": "a/b"}))
        );
        assert!(Pattern::parse("/a/(b|c)").is_err());
        assert!(Pattern::parse("").is_err());
    }

    #[test]
    fn bodies_are_parsed_by_content_type() {
        let body =
            |ct: &str, data: &'static [u8]| parse_body(ct, Bytes::from_static(data)).unwrap();
        assert_eq!(body("application/json", br#"{"a":1}"#), variant!({"a": 1}));
        assert_eq!(body("application/json; charset=utf-8", b""), variant!({}));
        assert!(parse_body("application/json", Bytes::from_static(b"{")).is_err());
        assert_eq!(
            body("application/x-www-form-urlencoded", b"a=1&b=x+y&a=2"),
            variant!({"a": ["1", "2"], "b": "x y"})
        );
        assert_eq!(body("text/plain", b"hola"), variant!("hola"));
        assert_eq!(body("", b"hola"), variant!("hola"));
        assert_eq!(body("application/xml", b"<a/>"), variant!("<a/>"));
        assert_eq!(
            body("application/octet-stream", b"\x00\x01"),
            Variant::bytes(&b"\x00\x01"[..])
        );
        assert_eq!(body("image/png", b"\x89P"), Variant::bytes(&b"\x89P"[..]));
    }

    #[test]
    fn cookies_are_written_like_express() {
        assert_eq!(set_cookie("a", &variant!("x y")), "a=x%20y; Path=/");
        assert_eq!(
            set_cookie(
                "s",
                &variant!({"value": "1", "maxAge": 60000, "httpOnly": true, "sameSite": "lax"})
            ),
            "s=1; Max-Age=60; Path=/; HttpOnly; SameSite=Lax"
        );
        assert_eq!(
            set_cookie("b", &variant!(null)),
            "b=; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Path=/"
        );
        assert_eq!(
            parse_cookies("a=1; b=\"x%20y\""),
            variant!({"a": "1", "b": "x y"})
                .as_object()
                .unwrap()
                .clone()
        );
    }
}
