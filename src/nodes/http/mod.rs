//! Nodos HTTP: `http in` y `http response`, que atienden peticiones con un
//! servidor HTTP compartido por todo el despliegue, y `http request`, el
//! cliente. Usan los mismos campos que los nodos del núcleo de Node-RED.
//!
//! Como en Node-RED, el servidor solo se abre si el flujo tiene algún
//! `http in`. Escucha en la dirección de [`HttpSettings::listen`]
//! (`0.0.0.0:1880` si no se indica otra, el `uiPort` de Node-RED), o
//! comparte el servidor de la API de administración si se le da un
//! [`HttpMount`], como hace Node-RED con su puerto 1880. Con la feature
//! `websocket`, los `websocket-listener` atienden en ese mismo servidor.

mod multipart;
mod request;
mod server;

use std::collections::BTreeMap;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};

use crate::runtime::Registry;
use crate::variant::Variant;

/// Ajustes de los nodos HTTP, el equivalente a las opciones de `settings.js`.
#[derive(Debug, Clone)]
pub struct HttpSettings {
    /// Dónde escucha el servidor de los `http in` (`uiHost` y `uiPort`).
    pub listen: SocketAddr,
    /// Tamaño máximo del cuerpo de una petición entrante (`httpNodeMaxLength`).
    pub max_body: usize,
    /// Cuánto espera una petición entrante a que el flujo la conteste con un
    /// `http response` antes de responder 503.
    pub response_timeout: Duration,
    /// Límite de tiempo de un `http request` (`httpRequestTimeout`); un
    /// mensaje puede cambiarlo con `msg.requestTimeout`.
    pub request_timeout: Duration,
    /// Si está, los `http in` no abren su propio puerto: atienden sus rutas
    /// desde el servidor que monta este punto (la API de administración).
    pub mount: Option<HttpMount>,
    /// Los paneles (nodos `ui-*`), que se sirven en este mismo servidor.
    #[cfg(feature = "panel")]
    pub panel: super::panel::PanelSettings,
}

impl Default for HttpSettings {
    fn default() -> Self {
        HttpSettings {
            listen: SocketAddr::from(([0, 0, 0, 0], 1880)),
            max_body: 5 * 1024 * 1024,
            response_timeout: Duration::from_secs(120),
            request_timeout: Duration::from_secs(120),
            mount: None,
            #[cfg(feature = "panel")]
            panel: Default::default(),
        }
    }
}

/// Respuesta de los servidores HTTP de ferrored.
pub type HttpResponse = Response<Full<Bytes>>;

/// Atiende una petición de upgrade a WebSocket en la ruta de un
/// `websocket-listener`: contesta al saludo y se queda con la conexión.
#[cfg(feature = "websocket")]
pub(crate) type UpgradeHandler = Arc<dyn Fn(Request<Incoming>, SocketAddr) -> HttpResponse + Send + Sync>;

#[cfg(feature = "websocket")]
pub(crate) use server::mount_websocket;

#[cfg(feature = "panel")]
pub(crate) use server::mount_pages;

type BoxedResponse = Pin<Box<dyn Future<Output = HttpResponse> + Send>>;
type Handler = Arc<dyn Fn(Request<Incoming>, SocketAddr) -> BoxedResponse + Send + Sync>;

/// Las rutas de un panel dentro del servidor de los `http in`.
#[cfg(feature = "panel")]
pub(crate) struct Pages {
    /// Si una ruta es suya; las demás siguen su camino hacia los `http in`.
    pub owns: Box<dyn Fn(&str) -> bool + Send + Sync>,
    pub handler: Handler,
}

/// Punto donde un servidor de fuera del despliegue deja que los `http in`
/// del despliegue en marcha atiendan las peticiones que él no atiende.
#[derive(Clone)]
pub struct HttpMount {
    addr: SocketAddr,
    handler: Arc<Mutex<Option<Handler>>>,
}

impl HttpMount {
    /// Un punto de montaje vacío para el servidor que escucha en `addr`.
    pub fn new(addr: SocketAddr) -> Self {
        HttpMount { addr, handler: Arc::default() }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Handler>> {
        self.handler.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set(&self, handler: Handler) {
        *self.lock() = Some(handler);
    }

    /// Suelta las rutas del despliegue anterior.
    pub fn clear(&self) {
        *self.lock() = None;
    }

    /// Atiende una petición con las rutas de los `http in`; sin ningún
    /// despliegue montado, 404.
    pub async fn handle(&self, req: Request<Incoming>, peer: SocketAddr) -> HttpResponse {
        let handler = self.lock().clone();
        match handler {
            Some(handler) => handler(req, peer).await,
            None => {
                let text = format!("Cannot {} {}", req.method(), req.uri().path());
                let mut response = Response::new(Full::new(Bytes::from(text)));
                *response.status_mut() = StatusCode::NOT_FOUND;
                response
            }
        }
    }
}

impl std::fmt::Debug for HttpMount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpMount").field("addr", &self.addr).finish_non_exhaustive()
    }
}

/// Registra `http in`, `http response` y `http request` con estos ajustes.
/// Si ya estaban registrados, los sustituye. Con la feature `websocket`,
/// también los nodos WebSocket, cuyos `websocket-listener` usan el mismo
/// servidor.
pub fn register(registry: &mut Registry, settings: HttpSettings) {
    #[cfg(feature = "websocket")]
    super::websocket::register(registry, &settings);
    #[cfg(feature = "panel")]
    super::panel::register(registry, &settings);
    let settings = Arc::new(settings);
    let for_in = settings.clone();
    registry.register("http in", move |cfg| server::build_in(cfg, &for_in));
    registry.register("http response", server::build_response);
    registry.register("http request", move |cfg| request::build(cfg, &settings));
}

/// Cabecera que `http request` añade a `msg.headers` con un resumen de las
/// cabeceras recibidas. Si el mensaje llega a otro nodo HTTP con las
/// cabeceras sin tocar, se descartan: son las de una respuesta, no las que
/// alguien quiere enviar.
const REQUEST_NODE_HEADER: &str = "x-node-red-request-node";

/// Resumen de unas cabeceras para [`REQUEST_NODE_HEADER`]: no es el mismo
/// cálculo que hace Node-RED, pero sirve para lo mismo.
fn headers_hash(headers: &BTreeMap<String, Variant>) -> String {
    // FNV-1a de 64 bits sobre las cabeceras en orden.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for (key, value) in headers
        .iter()
        .filter(|(k, _)| k.as_str() != REQUEST_NODE_HEADER)
    {
        for byte in key
            .bytes()
            .chain([0])
            .chain(value.to_string().into_bytes())
            .chain([0])
        {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{hash:016x}")
}

/// Las cabeceras de `msg.headers` que hay que tener en cuenta: ninguna si son
/// las que dejó un `http request` y nadie las ha cambiado.
fn msg_headers(headers: Option<&Variant>) -> Vec<(String, Variant)> {
    let Some(Variant::Object(map)) = headers else {
        return Vec::new();
    };
    if let Some(mark) = map.get(REQUEST_NODE_HEADER) {
        let sorted: BTreeMap<String, Variant> =
            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        if mark.as_str() == Some(headers_hash(&sorted).as_str()) {
            return Vec::new();
        }
    }
    map.iter()
        .filter(|(k, _)| !k.eq_ignore_ascii_case(REQUEST_NODE_HEADER))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}
