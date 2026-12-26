//! API HTTP de administración, compatible con la del editor de Node-RED: el
//! editor oficial se conecta a ferrored, lee los flujos, los despliega en
//! caliente, pulsa los `inject` y recibe la barra de depuración y el estado
//! de los nodos.
//!
//! Atiende las rutas de la API de Node-RED que usa el editor (`/flows`,
//! `/nodes`, `/settings`, `/comms`…). El propio editor (la página y sus
//! scripts) no viene con ferrored: se sirve desde una instalación local de
//! Node-RED si se indica con [`AdminOptions::editor`]. Sin ella, solo está la
//! API. Con [`AdminOptions::designer`] se sirve en su lugar el diseñador propio
//! de ferrored, que va dentro del binario (feature `disenador`).
//!
//! Las peticiones que no son de la API van a los `http in` del despliegue en
//! marcha (con [`HttpMount`]), como en Node-RED, donde el editor y los nodos
//! HTTP comparten el puerto 1880.
//!
//! Con [`AdminOptions::auth`] hay que entrar con usuario y contraseña, como
//! con `adminAuth` en Node-RED.

mod auth;
mod comms;
#[cfg(feature = "disenador")]
mod designer;
mod editor;
mod encode;
mod flows;
mod guard;

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use anyhow::{Context as _, Result, bail};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{
    ACCEPT, ACCEPT_LANGUAGE, CONNECTION, CONTENT_TYPE, HOST, HeaderValue, ORIGIN, UPGRADE,
};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use percent_encoding::percent_decode_str;
use serde_json::{Map, Value, json};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use crate::context::ContextStores;
use crate::flow::Flow;
use crate::msg::Msg;
use crate::nodes::http::{HttpMount, HttpResponse};
use crate::runtime::{Events, NodeFailure, Registry, Runtime};
use crate::variant::Variant;
pub use auth::AdminAuth;
use auth::{Access, Session};
use comms::Hub;
use editor::Install;

/// Tamaño máximo de una petición a la API (unos flujos enormes).
const MAX_BODY: usize = 50 * 1024 * 1024;

/// Tiempo para recibir las cabeceras de una petición. Sin él, una conexión
/// que nunca termina de mandarlas se queda abierta para siempre, y unas miles
/// así agotan los descriptores del proceso (slowloris).
pub(crate) const HEADER_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Lo que necesita la API de administración.
pub struct AdminOptions {
    /// Fichero de flujos: se lee al arrancar y se reescribe en cada despliegue.
    pub flows_file: PathBuf,
    /// Carpeta de una instalación de Node-RED de la que servir el editor.
    pub editor: Option<PathBuf>,
    /// Servir el diseñador propio en `/disenador/` (feature `disenador`).
    pub designer: bool,
    /// Los tipos de nodo disponibles.
    pub registry: Registry,
    /// El contexto, que se conserva de un despliegue a otro.
    pub stores: ContextStores,
    /// Por dónde llegan las peticiones a los `http in`, si comparten servidor.
    pub mount: Option<HttpMount>,
    /// Nombres de host, además de IP, `localhost` y `.local`, con los que se
    /// puede llegar a la API (`--admin-host`); ver [`guard`].
    pub allowed_hosts: Vec<String>,
    /// Los usuarios que pueden entrar (`--admin-usuarios`). Sin ellos, la API
    /// no pide contraseña.
    pub auth: Option<AdminAuth>,
}

/// La API de administración y el despliegue que controla.
#[derive(Clone)]
pub struct Admin {
    inner: Arc<Inner>,
}

struct Inner {
    flows_file: PathBuf,
    editor: Option<Install>,
    designer: bool,
    registry: Registry,
    stores: Arc<ContextStores>,
    mount: Option<HttpMount>,
    allowed_hosts: Vec<String>,
    auth: Option<Arc<AdminAuth>>,
    hub: Arc<Hub>,
    state: tokio::sync::Mutex<State>,
    deployed: Mutex<Deployed>,
    /// Los ajustes del editor de cada usuario; sin usuarios, los de "".
    user_settings: Mutex<HashMap<String, Value>>,
    cancel: CancellationToken,
}

/// El despliegue en marcha.
#[derive(Default)]
struct State {
    runtime: Option<Runtime>,
    /// Los flujos desplegados, con sus credenciales.
    flows: Vec<Value>,
    rev: String,
    /// Por qué están parados los flujos, si no han podido arrancar.
    failure: Option<Failure>,
}

/// Lo que impide arrancar unos flujos.
struct Failure {
    message: String,
    /// El nodo culpable, si se sabe cuál es.
    node: Option<String>,
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Failure {
            message: format!("{e:#}"),
            node: e.downcast_ref::<NodeFailure>().map(|f| f.id.clone()),
        }
    }
}

/// Lo que hace falta saber del despliegue al llegar cada evento.
#[derive(Default)]
struct Deployed {
    /// La pestaña (`z`) de cada nodo.
    tabs: HashMap<String, String>,
    /// Si cada `debug` envía a la barra de depuración (se cambia desde el
    /// editor sin desplegar).
    debug_active: HashMap<String, bool>,
}

/// Un despliegue que no ha salido bien, con el código HTTP para el editor.
struct DeployError {
    status: StatusCode,
    code: &'static str,
    message: String,
    /// El nodo que lo ha impedido, si se sabe cuál es.
    node: Option<String>,
}

impl Admin {
    /// Prepara la API; todavía no despliega nada ni escucha.
    pub fn new(options: AdminOptions) -> Result<Admin> {
        let editor = options.editor.as_deref().map(Install::find).transpose()?;
        if options.designer && cfg!(not(feature = "disenador")) {
            bail!("el diseñador necesita ferrored compilado con la feature «disenador»");
        }
        Ok(Admin {
            inner: Arc::new(Inner {
                flows_file: options.flows_file,
                editor,
                designer: options.designer,
                registry: options.registry,
                stores: Arc::new(options.stores),
                mount: options.mount,
                allowed_hosts: options.allowed_hosts,
                auth: options.auth.map(Arc::new),
                hub: Arc::default(),
                state: tokio::sync::Mutex::default(),
                deployed: Mutex::default(),
                user_settings: Mutex::default(),
                cancel: CancellationToken::new(),
            }),
        })
    }

    /// Despliega los flujos del fichero; si no existe, empieza sin flujos.
    ///
    /// Si un nodo está mal configurado no es un error: los flujos quedan
    /// cargados y parados, como en Node-RED, para poder arreglarlos desde el
    /// editor. Sí lo es que el fichero no se pueda leer o interpretar.
    pub async fn start(&self) -> Result<()> {
        let path = &self.inner.flows_file;
        let flows = flows::load(path)?;
        let flow = Flow::from_json(&Value::Array(flows.clone()).to_string())
            .with_context(|| format!("no se pudo interpretar {}", path.display()))?;
        let mut state = self.inner.state.lock().await;
        self.inner.remember(&flows);
        let started = self.inner.start_runtime(&flow).map_err(Failure::from);
        if let Err(failure) = &started {
            error!(
                "no se pudo desplegar {}: {}; los flujos quedan parados hasta que se arregle y se vuelva a desplegar",
                path.display(),
                failure.message
            );
        }
        self.inner.adopt(&mut state, flows, started);
        Ok(())
    }

    /// Nodos en marcha ahora.
    pub async fn node_count(&self) -> usize {
        self.inner
            .state
            .lock()
            .await
            .runtime
            .as_ref()
            .map_or(0, Runtime::node_count)
    }

    /// Atiende la API en `listener` hasta que se llama a [`shutdown`](Self::shutdown).
    pub async fn serve(&self, listener: TcpListener) {
        let cancel = self.inner.cancel.clone();
        loop {
            let (stream, peer) = tokio::select! {
                _ = cancel.cancelled() => return,
                accepted = listener.accept() => match accepted {
                    Ok(accepted) => accepted,
                    Err(e) => {
                        warn!("API de administración: no se pudo aceptar una conexión: {e}");
                        continue;
                    }
                },
            };
            let _ = stream.set_nodelay(true);
            let inner = self.inner.clone();
            let cancel = cancel.clone();
            tokio::spawn(async move {
                let service = service_fn(move |req| {
                    let inner = inner.clone();
                    async move { Ok::<_, Infallible>(inner.handle(req, peer).await) }
                });
                let connection = http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(HEADER_READ_TIMEOUT)
                    .serve_connection(TokioIo::new(stream), service)
                    .with_upgrades();
                tokio::select! {
                    _ = cancel.cancelled() => {}
                    _ = connection => {}
                }
            });
        }
    }

    /// Deja de atender la API y para el despliegue en marcha.
    pub async fn shutdown(&self) {
        self.inner.cancel.cancel();
        let runtime = self.inner.state.lock().await.runtime.take();
        if let Some(runtime) = runtime {
            runtime.shutdown().await;
        }
        if let Some(mount) = &self.inner.mount {
            mount.clear();
        }
    }
}

impl Inner {
    // -----------------------------------------------------------------------
    // Despliegue

    /// Para lo que hay en marcha y despliega `new`. Si no arranca, vuelve a
    /// poner en marcha lo anterior. Con `save`, guarda los flujos en el fichero.
    async fn deploy(self: &Arc<Self>, new: Vec<Value>, save: bool) -> Result<String, DeployError> {
        let flow =
            Flow::from_json(&Value::Array(new.clone()).to_string()).map_err(|e| DeployError {
                status: StatusCode::BAD_REQUEST,
                code: "invalid_flows",
                message: format!("{e:#}"),
                node: None,
            })?;

        let mut state = self.state.lock().await;
        self.hub.publish_retained(
            "notification/runtime-state",
            json!({"state": "stop", "deploy": true}),
        );
        if let Some(runtime) = state.runtime.take() {
            runtime.shutdown().await;
        }
        if let Some(mount) = &self.mount {
            mount.clear();
        }
        self.hub.clear_statuses();

        self.remember(&new);
        let runtime = match self.start_runtime(&flow) {
            Ok(runtime) => runtime,
            Err(e) => {
                let Failure { message, node } = Failure::from(e);
                error!("despliegue rechazado: {message}");
                // Vuelve lo que había.
                self.remember(&state.flows);
                let old = Flow::from_json(&Value::Array(state.flows.clone()).to_string());
                let restored = old.and_then(|old| self.start_runtime(&old));
                self.set_running(&mut state, restored.map_err(Failure::from));
                return Err(DeployError {
                    status: StatusCode::BAD_REQUEST,
                    code: "invalid_flows",
                    message,
                    node,
                });
            }
        };
        let rev = self.adopt(&mut state, new, Ok(runtime));

        if save {
            let path = self.flows_file.clone();
            let flows = state.flows.clone();
            let saved = tokio::task::spawn_blocking(move || flows::save(&path, &flows)).await;
            let error = match saved {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(format!("{e:#}")),
                Err(e) => Some(e.to_string()),
            };
            if let Some(message) = error {
                error!("desplegado, pero no se pudo guardar: {message}");
                return Err(DeployError {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    code: "unexpected_error",
                    message,
                    node: None,
                });
            }
        }
        Ok(rev)
    }

    /// Deja `flows` como lo desplegado, en marcha o parado, y avisa a los
    /// editores. Devuelve su revisión.
    fn adopt(&self, state: &mut State, flows: Vec<Value>, started: Result<Runtime, Failure>) -> String {
        state.rev = flows::revision(&flows);
        state.flows = flows;
        self.set_running(state, started);
        self.hub
            .publish_retained("notification/runtime-deploy", json!({"revision": state.rev}));
        state.rev.clone()
    }

    /// Apunta si los flujos están en marcha o por qué no, y lo publica.
    fn set_running(&self, state: &mut State, started: Result<Runtime, Failure>) {
        let name = if started.is_ok() { "start" } else { "stop" };
        match started {
            Ok(runtime) => {
                info!("desplegados {} nodos", runtime.node_count());
                state.runtime = Some(runtime);
                state.failure = None;
            }
            Err(failure) => {
                state.runtime = None;
                state.failure = Some(failure);
            }
        }
        self.hub.publish_retained(
            "notification/runtime-state",
            json!({"state": name, "deploy": true}),
        );
    }

    /// `GET /flows/state`: si los flujos están en marcha. Si están parados,
    /// añade a lo que da Node-RED el motivo y el nodo culpable.
    async fn flows_state(&self) -> Value {
        match &self.state.lock().await.failure {
            None => json!({"state": "start"}),
            Some(failure) => {
                json!({"state": "stop", "message": failure.message, "node": failure.node})
            }
        }
    }

    fn start_runtime(self: &Arc<Self>, flow: &Flow) -> Result<Runtime> {
        let weak: Weak<Inner> = Arc::downgrade(self);
        let events: Events = Arc::new(move |topic, data| {
            if let Some(inner) = weak.upgrade() {
                inner.on_event(topic, data);
            }
        });
        Runtime::start_with_events(flow, &self.registry, (*self.stores).clone(), Some(events))
    }

    /// Apunta la pestaña de cada nodo y qué `debug` están activos.
    fn remember(&self, flows: &[Value]) {
        let mut deployed = self.deployed.lock().unwrap_or_else(|e| e.into_inner());
        deployed.tabs.clear();
        deployed.debug_active.clear();
        for node in flows {
            let Some(id) = node.get("id").and_then(Value::as_str) else {
                continue;
            };
            if let Some(z) = node.get("z").and_then(Value::as_str) {
                deployed.tabs.insert(id.to_string(), z.to_string());
            }
            if node.get("type").and_then(Value::as_str) == Some("debug") {
                let active = match node.get("active") {
                    Some(Value::Bool(b)) => *b,
                    Some(Value::String(s)) => s != "false",
                    _ => true,
                };
                deployed.debug_active.insert(id.to_string(), active);
            }
        }
    }

    /// Lo que publican los nodos, camino del editor.
    fn on_event(&self, topic: &str, data: Variant) {
        if topic == "debug" {
            let id = data.get("id").and_then(Variant::as_str).unwrap_or_default();
            let deployed = self.deployed.lock().unwrap_or_else(|e| e.into_inner());
            // Los errores (con `level`) se ven siempre; lo de los `debug`, si están activos.
            if data.get("level").is_none()
                && !deployed.debug_active.get(id).copied().unwrap_or(true)
            {
                return;
            }
            let z = deployed.tabs.get(id).cloned();
            drop(deployed);
            self.hub
                .publish("debug", encode::debug_event(&data, z.as_deref()));
        } else if topic.starts_with("status/") {
            self.hub.publish_retained(topic, data.to_json());
        } else {
            self.hub.publish(topic, data.to_json());
        }
    }

    // -----------------------------------------------------------------------
    // Rutas

    async fn handle(self: Arc<Self>, req: Request<Incoming>, peer: SocketAddr) -> HttpResponse {
        let path = percent_decode_str(req.uri().path())
            .decode_utf8_lossy()
            .into_owned();
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let method = req.method().clone();
        let query = req.uri().query().unwrap_or_default().to_string();
        let get = method == Method::GET || method == Method::HEAD;
        let post = method == Method::POST;
        if parts[0] == "disenador" && !self.designer {
            return self.outside(req, peer, &path).await;
        }
        if let Some(rejected) = self.guard(&req, get, &parts) {
            return rejected;
        }

        // Con usuarios, nada llega a las rutas de la API sin su permiso: lo
        // que no está en la lista de `auth::access` va directo a los `http in`.
        let mut session = None;
        if let Some(auth) = &self.auth {
            match auth::access(&method, &parts) {
                None => return self.outside(req, peer, &path).await,
                Some(Access::Public) => {}
                Some(Access::Needs(permission)) => {
                    match auth.authorize(req.headers(), permission) {
                        Ok(found) => session = Some(found),
                        Err(rejected) => return *rejected,
                    }
                }
            }
            match parts.as_slice() {
                ["auth", "login"] => return auth.login_prompts(),
                ["auth", "token"] => return auth.token(req, peer.ip()).await,
                ["auth", "revoke"] => return auth.revoke(req).await,
                _ => {}
            }
        }
        let session = session.as_ref();

        match parts.as_slice() {
            #[cfg(feature = "disenador")]
            [""] if get && self.designer => designer::redirect(),
            #[cfg(feature = "disenador")]
            ["disenador", "nodos"] if get => {
                json_response(StatusCode::OK, designer::nodes(&self.registry))
            }
            #[cfg(feature = "disenador")]
            ["disenador", rest @ ..] if get => designer::file(&rest.join("/")).await,
            [""] if get => self.index().await,
            ["comms"] if get => self.comms(req),
            ["flows"] if get => self.get_flows(&req).await,
            ["flows"] if post => self.post_flows(req).await,
            ["flows", "state"] if get => json_response(StatusCode::OK, self.flows_state().await),
            ["settings"] if get => json_response(StatusCode::OK, self.settings(session)),
            ["settings", "user"] if get => json_response(
                StatusCode::OK,
                self.user_settings
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(session.map_or("", Session::username))
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            ),
            ["settings", "user"] if post => self.post_user_settings(req, session).await,
            ["theme"] if get => json_response(
                StatusCode::OK,
                self.editor.as_ref().map_or(json!({}), Install::theme),
            ),
            ["nodes"] if get => self.nodes(&req),
            ["nodes", "messages"] if get => {
                let lang = self.lang(&req, &query);
                json_response(
                    StatusCode::OK,
                    self.editor
                        .as_ref()
                        .map_or(json!({}), |e| e.node_messages(&lang)),
                )
            }
            ["plugins"] if get => {
                if wants_html(&req) {
                    text_response(StatusCode::OK, "text/html; charset=utf-8", String::new())
                } else {
                    json_response(StatusCode::OK, json!([]))
                }
            }
            ["plugins", "messages"] if get => json_response(StatusCode::OK, json!({})),
            ["icons"] if get => json_response(
                StatusCode::OK,
                self.editor.as_ref().map_or(json!({}), Install::icon_list),
            ),
            ["icons", module, icon] if get => {
                self.file(self.editor.as_ref().and_then(|e| e.icon(module, icon)))
                    .await
            }
            ["icons", scope, module, icon] if get => {
                let module = format!("{scope}/{module}");
                self.file(self.editor.as_ref().and_then(|e| e.icon(&module, icon)))
                    .await
            }
            ["resources", rest @ ..] if get => {
                let (module, file) = match rest {
                    [scope, name, file @ ..] if scope.starts_with('@') => {
                        (format!("{scope}/{name}"), file.join("/"))
                    }
                    [name, file @ ..] => (name.to_string(), file.join("/")),
                    [] => (String::new(), String::new()),
                };
                self.file(
                    self.editor
                        .as_ref()
                        .and_then(|e| e.resource(&module, &file)),
                )
                .await
            }
            ["locales", namespace] if get => {
                let lang = self.lang(&req, &query);
                json_response(
                    StatusCode::OK,
                    self.editor
                        .as_ref()
                        .map_or(json!({}), |e| e.locale(namespace, &lang)),
                )
            }
            ["credentials", _kind, id] if get => {
                let state = self.state.lock().await;
                // Quien solo puede leer no ve ningún valor: por el nombre del
                // campo no siempre se sabe si es un secreto.
                let values = session.is_none_or(|s| s.can("credentials.write"));
                json_response(
                    StatusCode::OK,
                    flows::safe_credentials(&state.flows, id, values),
                )
            }
            ["context", rest @ ..] if get || method == Method::DELETE => {
                self.context(&method, rest, &query)
            }
            ["inject", id] if post => self.inject(id).await,
            ["debug", state] if post => self.debug_bulk(req, state).await,
            ["debug", id, state] if post => self.debug_toggle(id, state),
            ["debug", "view", rest @ ..] if get => {
                self.file(
                    self.editor
                        .as_ref()
                        .and_then(|e| e.debug_view(&rest.join("/"))),
                )
                .await
            }
            ["red" | "vendor" | "types" | "favicon.ico", ..] if get && self.editor.is_some() => {
                self.file(
                    self.editor
                        .as_ref()
                        .and_then(|e| e.public(&parts.join("/"))),
                )
                .await
            }
            _ => self.outside(req, peer, &path).await,
        }
    }

    /// Lo que no es de la API: los `http in`, si comparten el puerto.
    async fn outside(&self, req: Request<Incoming>, peer: SocketAddr, path: &str) -> HttpResponse {
        match &self.mount {
            Some(mount) => mount.handle(req, peer).await,
            None => text_response(
                StatusCode::NOT_FOUND,
                "text/plain; charset=utf-8",
                format!("Cannot {} {path}", req.method()),
            ),
        }
    }

    /// Rechaza lo que llega a la API desde una página ajena (ver [`guard`]):
    /// un `Host` desconocido (DNS rebinding) o, en lo que cambia algo y en el
    /// WebSocket, un `Origin` de otro sitio (CSRF). Lo que no es de la API va
    /// a los `http in` sin comprobar nada.
    fn guard(&self, req: &Request<Incoming>, get: bool, parts: &[&str]) -> Option<HttpResponse> {
        const API: &[&str] = &[
            "", "comms", "flows", "settings", "theme", "nodes", "plugins", "icons", "resources",
            "locales", "credentials", "context", "inject", "debug", "disenador",
        ];
        const EDITOR: &[&str] = &["red", "vendor", "types", "favicon.ico"];
        let first = parts.first().copied().unwrap_or_default();
        // Solo estas de `/auth`: un `http in` puede tener las demás.
        let auth = self.auth.is_some() && matches!(parts, ["auth", "login" | "token" | "revoke"]);
        if !API.contains(&first) && !(self.editor.is_some() && EDITOR.contains(&first)) && !auth {
            return None;
        }
        let header = |name| req.headers().get(name).and_then(|v: &HeaderValue| v.to_str().ok());
        let host = header(HOST).or_else(|| req.uri().authority().map(|a| a.as_str()));
        if !host.is_some_and(|h| guard::host_allowed(h, &self.allowed_hosts)) {
            warn!("API de administración: rechazada una petición con Host {host:?}");
            return Some(error_response(
                StatusCode::FORBIDDEN,
                "forbidden",
                "nombre de host no permitido; añádelo con --admin-host",
            ));
        }
        let changes = !get || first == "comms";
        if changes && !guard::origin_allowed(header(ORIGIN), host, &self.allowed_hosts) {
            warn!("API de administración: rechazada una petición desde el origen {:?}", header(ORIGIN));
            return Some(error_response(
                StatusCode::FORBIDDEN,
                "forbidden",
                "petición desde otro sitio web",
            ));
        }
        None
    }

    async fn index(&self) -> HttpResponse {
        let Some(editor) = &self.editor else {
            return text_response(
                StatusCode::OK,
                "text/plain; charset=utf-8",
                "API de administración de ferrored. Para usar el editor de Node-RED, arranca con --editor <carpeta de Node-RED>; para usar el diseñador de ferrored, con --disenador.\n".into(),
            );
        };
        match editor.index() {
            Ok(page) => text_response(StatusCode::OK, "text/html; charset=utf-8", page),
            Err(e) => error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "unexpected_error",
                &format!("{e:#}"),
            ),
        }
    }

    /// El WebSocket `/comms`.
    fn comms(&self, mut req: Request<Incoming>) -> HttpResponse {
        let headers = req.headers();
        let is_upgrade = headers
            .get(UPGRADE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
        let Some(key) = headers
            .get("sec-websocket-key")
            .and_then(|v| v.to_str().ok())
        else {
            return error_response(
                StatusCode::BAD_REQUEST,
                "bad_request",
                "se esperaba un WebSocket",
            );
        };
        if !is_upgrade {
            return error_response(
                StatusCode::BAD_REQUEST,
                "bad_request",
                "se esperaba un WebSocket",
            );
        }
        let accept = comms::accept_key(key);
        let hub = self.hub.clone();
        let cancel = self.cancel.clone();
        let auth = self.auth.clone();
        let upgrade = hyper::upgrade::on(&mut req);
        tokio::spawn(async move {
            match upgrade.await {
                Ok(upgraded) => comms::serve(upgraded, hub, cancel, auth).await,
                Err(e) => warn!("comms: no se pudo abrir el WebSocket: {e}"),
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
        response
    }

    async fn get_flows(&self, req: &Request<Incoming>) -> HttpResponse {
        let state = self.state.lock().await;
        let flows = flows::without_credentials(&state.flows);
        if api_v2(req) {
            json_response(StatusCode::OK, json!({"flows": flows, "rev": state.rev}))
        } else {
            json_response(StatusCode::OK, Value::Array(flows))
        }
    }

    async fn post_flows(self: &Arc<Self>, req: Request<Incoming>) -> HttpResponse {
        let v2 = api_v2(&req);
        let kind = req
            .headers()
            .get("node-red-deployment-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("full")
            .to_string();
        let body = match read_json(req).await {
            Ok(body) => body,
            Err(response) => return response,
        };

        let result = if kind == "reload" {
            match flows::load(&self.flows_file) {
                Ok(flows) => self.deploy(flows, false).await,
                Err(e) => Err(DeployError {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    code: "unexpected_error",
                    message: format!("{e:#}"),
                    node: None,
                }),
            }
        } else {
            let (new, rev) = match body {
                Value::Array(flows) => (flows, None),
                Value::Object(mut map) => match map.remove("flows") {
                    Some(Value::Array(flows)) => (
                        flows,
                        map.get("rev").and_then(Value::as_str).map(str::to_string),
                    ),
                    _ => {
                        return error_response(
                            StatusCode::BAD_REQUEST,
                            "invalid_api_version",
                            "faltan los flujos",
                        );
                    }
                },
                _ => {
                    return error_response(
                        StatusCode::BAD_REQUEST,
                        "invalid_api_version",
                        "faltan los flujos",
                    );
                }
            };
            let mut new = new;
            {
                let state = self.state.lock().await;
                if let Some(rev) = rev
                    && rev != state.rev
                {
                    return error_response(StatusCode::CONFLICT, "version_mismatch", "Error");
                }
                flows::merge_credentials(&mut new, &state.flows);
            }
            if kind != "full" {
                info!("despliegue de tipo «{kind}»: ferrored lo hace completo");
            }
            self.deploy(new, true).await
        };

        match result {
            Ok(rev) if v2 => json_response(StatusCode::OK, json!({"rev": rev})),
            Ok(_) => empty_response(StatusCode::NO_CONTENT),
            Err(e) => {
                let mut body = json!({"code": e.code, "message": e.message});
                if let Some(node) = e.node {
                    // No está en la API de Node-RED; su editor no lo mira.
                    body["node"] = Value::String(node);
                }
                json_response(e.status, body)
            }
        }
    }

    fn settings(&self, session: Option<&Session>) -> Value {
        let version = self
            .editor
            .as_ref()
            .map_or(env!("CARGO_PKG_VERSION"), Install::version);
        let languages = self
            .editor
            .as_ref()
            .map(Install::languages)
            .unwrap_or_default();
        let mut settings = json!({
            // ferrored no consulta versiones nuevas: sin la pregunta del editor.
            "telemetryEnabled": false,
            "httpNodeRoot": "/",
            "version": version,
            "context": {
                "default": self.stores.default_name(),
                "stores": self.stores.names().collect::<Vec<_>>(),
            },
            "codeEditor": {"lib": "monaco", "options": {}},
            "markdownEditor": {"mermaid": {"enabled": true}},
            "libraries": [],
            "flowFilePretty": true,
            "externalModules": {"palette": {"allowInstall": false, "allowUpload": false}},
            "functionExternalModules": false,
            "functionTimeout": 0,
            "tlsConfigDisableLocalFiles": false,
            "diagnostics": {"enabled": false, "ui": false},
            "runtimeState": {"enabled": false, "ui": false},
            "editorTheme": {
                "palette": {},
                "projects": {"enabled": false, "workflow": {"mode": "manual"}},
                "multiplayer": {"enabled": false},
                "languages": languages,
            },
        });
        if let Some(session) = session {
            settings["user"] = session.describe();
        }
        settings
    }

    async fn post_user_settings(
        &self,
        req: Request<Incoming>,
        session: Option<&Session>,
    ) -> HttpResponse {
        let body = match read_json(req).await {
            Ok(body) => body,
            Err(response) => return response,
        };
        let Value::Object(mut changes) = body else {
            return error_response(
                StatusCode::BAD_REQUEST,
                "bad_request",
                "se esperaba un objeto",
            );
        };
        // Es un ajuste del runtime, no del usuario (y en ferrored, siempre no).
        changes.remove("telemetryEnabled");
        let mut settings = self.user_settings.lock().unwrap_or_else(|e| e.into_inner());
        let user = session.map_or("", Session::username).to_string();
        if let Value::Object(current) = settings.entry(user).or_insert_with(|| json!({})) {
            current.extend(changes);
        }
        empty_response(StatusCode::NO_CONTENT)
    }

    fn nodes(&self, req: &Request<Incoming>) -> HttpResponse {
        let Some(editor) = &self.editor else {
            return if wants_html(req) {
                text_response(StatusCode::OK, "text/html; charset=utf-8", String::new())
            } else {
                json_response(StatusCode::OK, json!([]))
            };
        };
        if wants_html(req) {
            let lang = self.lang(req, req.uri().query().unwrap_or_default());
            text_response(
                StatusCode::OK,
                "text/html; charset=utf-8",
                editor.node_html(&lang),
            )
        } else {
            json_response(StatusCode::OK, editor.node_list())
        }
    }

    fn lang(&self, req: &Request<Incoming>, query: &str) -> String {
        let wanted = form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == "lng")
            .map(|(_, v)| v.into_owned());
        let accept = req
            .headers()
            .get(ACCEPT_LANGUAGE)
            .and_then(|v| v.to_str().ok());
        match &self.editor {
            Some(editor) => editor.pick_lang(wanted.as_deref(), accept),
            None => editor::FALLBACK_LANG.to_string(),
        }
    }

    /// `/context/global[/clave]`, `/context/flow/<id>[/clave]` y
    /// `/context/node/<id>[/clave]`, con `?store=` para elegir almacén.
    fn context(&self, method: &Method, rest: &[&str], query: &str) -> HttpResponse {
        let (scope, key) = match rest {
            ["global", key @ ..] => ("global".to_string(), key.join("/")),
            [kind @ ("flow" | "node"), id, key @ ..] => (format!("{kind}:{id}"), key.join("/")),
            _ => {
                return error_response(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "ámbito de contexto desconocido",
                );
            }
        };
        let store = form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == "store")
            .map(|(_, v)| v.into_owned());
        let names: Vec<String> = match &store {
            Some(name) => vec![name.clone()],
            None => self.stores.names().map(str::to_string).collect(),
        };
        let base = self.stores.scope(scope);
        let mut contexts = Vec::new();
        for name in &names {
            match base.store(Some(name)) {
                Ok(context) => contexts.push((name, context)),
                Err(e) => {
                    return error_response(
                        StatusCode::BAD_REQUEST,
                        "bad_request",
                        &format!("{e:#}"),
                    );
                }
            }
        }

        if *method == Method::DELETE {
            if key.is_empty() || store.is_none() {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "falta la clave o el almacén",
                );
            }
            for (_, context) in &contexts {
                context.remove(&key);
            }
            return empty_response(StatusCode::NO_CONTENT);
        }

        let entry = |value: Option<&Variant>| {
            let (msg, format) = encode::encode(value);
            json!({"msg": msg, "format": format})
        };
        let mut out = Map::new();
        for (name, context) in &contexts {
            if key.is_empty() {
                let values: Map<String, Value> = context
                    .keys()
                    .into_iter()
                    .map(|k| {
                        let value = context.get(&k);
                        (k, entry(value.as_ref()))
                    })
                    .collect();
                out.insert(name.to_string(), Value::Object(values));
            } else if let Some(value) = context.get(&key) {
                if store.is_some() {
                    return json_response(StatusCode::OK, entry(Some(&value)));
                }
                out.insert(name.to_string(), entry(Some(&value)));
            }
        }
        if store.is_some() && !key.is_empty() {
            return json_response(StatusCode::OK, json!({}));
        }
        json_response(StatusCode::OK, Value::Object(out))
    }

    /// El botón de un `inject`.
    async fn inject(&self, id: &str) -> HttpResponse {
        let state = self.state.lock().await;
        let Some(runtime) = &state.runtime else {
            return empty_response(StatusCode::NOT_FOUND);
        };
        match runtime.send(id, Msg::new()).await {
            Ok(()) => text_response(StatusCode::OK, "text/plain; charset=utf-8", "OK".into()),
            Err(_) => empty_response(StatusCode::NOT_FOUND),
        }
    }

    /// El botón de un `debug`: 200 al activarlo, 201 al desactivarlo.
    fn debug_toggle(&self, id: &str, state: &str) -> HttpResponse {
        let Some(active) = debug_state(state) else {
            return empty_response(StatusCode::NOT_FOUND);
        };
        let mut deployed = self.deployed.lock().unwrap_or_else(|e| e.into_inner());
        match deployed.debug_active.get_mut(id) {
            Some(current) => {
                *current = active;
                empty_response(if active {
                    StatusCode::OK
                } else {
                    StatusCode::CREATED
                })
            }
            None => empty_response(StatusCode::NOT_FOUND),
        }
    }

    /// Activar o desactivar varios `debug` a la vez: `{"nodes": [ids]}`.
    async fn debug_bulk(&self, req: Request<Incoming>, state: &str) -> HttpResponse {
        let Some(active) = debug_state(state) else {
            return empty_response(StatusCode::NOT_FOUND);
        };
        let body = match read_json(req).await {
            Ok(body) => body,
            Err(response) => return response,
        };
        let Some(ids) = body.get("nodes").and_then(Value::as_array) else {
            return empty_response(StatusCode::BAD_REQUEST);
        };
        let mut deployed = self.deployed.lock().unwrap_or_else(|e| e.into_inner());
        for id in ids.iter().filter_map(Value::as_str) {
            if let Some(current) = deployed.debug_active.get_mut(id) {
                *current = active;
            }
        }
        empty_response(if active {
            StatusCode::OK
        } else {
            StatusCode::CREATED
        })
    }

    /// Un fichero del editor, o 404.
    async fn file(&self, path: Option<PathBuf>) -> HttpResponse {
        let Some(path) = path else {
            return empty_response(StatusCode::NOT_FOUND);
        };
        let content_type = editor::content_type(&path);
        let read = tokio::task::spawn_blocking(move || std::fs::read(&path)).await;
        match read {
            Ok(Ok(data)) => {
                let mut response = Response::new(Full::new(Bytes::from(data)));
                response
                    .headers_mut()
                    .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
                response
            }
            _ => empty_response(StatusCode::NOT_FOUND),
        }
    }
}

fn debug_state(state: &str) -> Option<bool> {
    match state {
        "enable" => Some(true),
        "disable" => Some(false),
        _ => None,
    }
}

/// El editor pide la API de la versión 2 con esta cabecera.
fn api_v2(req: &Request<Incoming>) -> bool {
    req.headers()
        .get("node-red-api-version")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("v2"))
}

fn wants_html(req: &Request<Incoming>) -> bool {
    req.headers()
        .get(ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/html"))
}

/// El cuerpo de la petición como JSON (vacío: objeto vacío).
async fn read_json(req: Request<Incoming>) -> Result<Value, HttpResponse> {
    let body = Limited::new(req.into_body(), MAX_BODY)
        .collect()
        .await
        .map_err(|_| {
            error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "bad_request",
                "la petición es demasiado grande",
            )
        })?
        .to_bytes();
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    serde_json::from_slice(&body).map_err(|e| {
        error_response(
            StatusCode::BAD_REQUEST,
            "bad_request",
            &format!("JSON no válido: {e}"),
        )
    })
}

fn json_response(status: StatusCode, value: Value) -> HttpResponse {
    text_response(status, "application/json; charset=utf-8", value.to_string())
}

/// Un error como los de la API de Node-RED: `{"code", "message"}`.
fn error_response(status: StatusCode, code: &str, message: &str) -> HttpResponse {
    json_response(status, json!({"code": code, "message": message}))
}

fn text_response(status: StatusCode, content_type: &'static str, text: String) -> HttpResponse {
    let mut response = Response::new(Full::new(Bytes::from(text)));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

fn empty_response(status: StatusCode) -> HttpResponse {
    let mut response = Response::new(Full::new(Bytes::new()));
    *response.status_mut() = status;
    response
}

/// El fichero de flujos que usará la API, para los mensajes de arranque.
pub fn describe(path: &Path) -> String {
    if path.exists() {
        path.display().to_string()
    } else {
        format!(
            "{} (todavía no existe: se creará al desplegar)",
            path.display()
        )
    }
}
