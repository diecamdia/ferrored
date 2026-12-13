//! Nodos HTTP: `http in` y `http response`, que atienden peticiones con un
//! servidor HTTP compartido por todo el despliegue, y `http request`, el
//! cliente. Usan los mismos campos que los nodos del núcleo de Node-RED.
//!
//! Como en Node-RED, el servidor solo se abre si el flujo tiene algún
//! `http in`. Escucha en la dirección de [`HttpSettings::listen`]
//! (`0.0.0.0:1880` si no se indica otra, el `uiPort` de Node-RED).

mod request;
mod server;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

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
}

impl Default for HttpSettings {
    fn default() -> Self {
        HttpSettings {
            listen: SocketAddr::from(([0, 0, 0, 0], 1880)),
            max_body: 5 * 1024 * 1024,
            response_timeout: Duration::from_secs(120),
            request_timeout: Duration::from_secs(120),
        }
    }
}

/// Registra `http in`, `http response` y `http request` con estos ajustes.
/// Si ya estaban registrados, los sustituye.
pub fn register(registry: &mut Registry, settings: HttpSettings) {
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
