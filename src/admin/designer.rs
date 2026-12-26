//! El diseñador de flujos propio de ferrored: los ficheros de la página
//! (carpeta `disenador/`), que van dentro del binario, y las descripciones de
//! los nodos con las que pinta la paleta y los formularios.
//!
//! Son módulos de JavaScript normales, sin compilación. En un binario de
//! depuración se leen del código fuente en cada petición, si está ahí, para
//! ver los cambios con solo recargar la página.

use std::path::Path;

use bytes::Bytes;
use http_body_util::Full;
use hyper::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderName, HeaderValue, LOCATION,
    X_CONTENT_TYPE_OPTIONS,
};
use hyper::{Response, StatusCode};
use serde_json::{Value, json};

use super::{editor, empty_response};
use crate::nodes::descriptions;
use crate::nodes::http::HttpResponse;
use crate::runtime::Registry;

/// Solo scripts y estilos del propio ferrored: aunque un mensaje o un flujo
/// colara HTML en la página, no podría ejecutar nada.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
    img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; \
    frame-ancestors 'none'";

macro_rules! assets {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_bytes!(concat!("../../disenador/", $name)))),*]
    };
}

/// Los ficheros de la página, por su ruta dentro de `/disenador/`.
const ASSETS: &[(&str, &[u8])] = assets![
    "index.html",
    "estilo.css",
    "js/api.js",
    "js/canvas.js",
    "js/catalog.js",
    "js/debug.js",
    "js/dom.js",
    "js/form.js",
    "js/main.js",
    "js/model.js",
    "js/palette.js",
];

/// De `/` al diseñador.
pub fn redirect() -> HttpResponse {
    let mut response = empty_response(StatusCode::FOUND);
    response
        .headers_mut()
        .insert(LOCATION, HeaderValue::from_static("/disenador/"));
    response
}

/// `GET /disenador/nodos`: la descripción de cada tipo de nodo que tiene este
/// binario y la lista de todos, también de los que aún no tienen descripción.
pub fn nodes(registry: &Registry) -> Value {
    let kinds = registry.kinds();
    let described: Vec<Value> = descriptions::all()
        .into_iter()
        .filter(|d| {
            d.get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kinds.contains(&kind))
        })
        .collect();
    json!({"nodes": described, "types": kinds})
}

/// Un fichero de la página, o 404.
pub async fn file(path: &str) -> HttpResponse {
    let path = if path.is_empty() { "index.html" } else { path };
    let Some((name, embedded)) = ASSETS.iter().find(|(name, _)| *name == path) else {
        return empty_response(StatusCode::NOT_FOUND);
    };
    let data = match from_source(name).await {
        Some(data) => Bytes::from(data),
        None => Bytes::from_static(embedded),
    };
    let mut response = Response::new(Full::new(data));
    let headers = response.headers_mut();
    let mut set = |name: HeaderName, value: &'static str| {
        headers.insert(name, HeaderValue::from_static(value));
    };
    set(CONTENT_TYPE, editor::content_type(Path::new(name)));
    set(CONTENT_SECURITY_POLICY, POLICY);
    set(X_CONTENT_TYPE_OPTIONS, "nosniff");
    // Al cambiar de versión de ferrored no puede quedar una página a medias.
    set(CACHE_CONTROL, "no-cache");
    response
}

/// El fichero tal como está ahora en el código fuente, solo al desarrollar.
async fn from_source(name: &'static str) -> Option<Vec<u8>> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("disenador")
        .join(name);
    tokio::fs::read(path).await.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Los ficheros de una carpeta de `disenador/`, con su ruta relativa.
    fn on_disk(dir: &Path, prefix: &str, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.path().is_dir() {
                if name != "pruebas" {
                    on_disk(&entry.path(), &format!("{name}/"), out);
                }
            } else {
                out.push(name);
            }
        }
    }

    #[test]
    fn every_file_of_the_page_is_embedded() {
        let mut files = Vec::new();
        on_disk(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("disenador"),
            "",
            &mut files,
        );
        files.sort();
        let mut embedded: Vec<&str> = ASSETS.iter().map(|(name, _)| *name).collect();
        embedded.sort_unstable();
        assert_eq!(files, embedded);
    }
}
