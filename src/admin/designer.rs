//! El diseñador de flujos propio de ferrored: los ficheros de la página
//! (carpeta `disenador/`), que van dentro del binario, y las descripciones de
//! los nodos con las que pinta la paleta y los formularios.
//!
//! Son módulos de JavaScript normales, sin compilación. En un binario de
//! depuración se leen del código fuente en cada petición, si está ahí, para
//! ver los cambios con solo recargar la página.

use hyper::StatusCode;
use hyper::header::{HeaderValue, LOCATION};
use serde_json::{Value, json};

use super::empty_response;
use crate::assets::{Asset, assets};
use crate::nodes::descriptions;
use crate::nodes::http::HttpResponse;
use crate::runtime::Registry;

/// Solo scripts y estilos del propio ferrored: aunque un mensaje o un flujo
/// colara HTML en la página, no podría ejecutar nada.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
    img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; \
    frame-ancestors 'none'";

/// Los ficheros de la página, por su ruta dentro de `/disenador/`.
const ASSETS: &[Asset] = assets![
    "index.html" => "disenador/index.html",
    "estilo.css" => "disenador/estilo.css",
    "js/api.js" => "disenador/js/api.js",
    "js/canvas.js" => "disenador/js/canvas.js",
    "js/catalog.js" => "disenador/js/catalog.js",
    "js/debug.js" => "disenador/js/debug.js",
    "js/dom.js" => "disenador/js/dom.js",
    "js/form.js" => "disenador/js/form.js",
    "js/main.js" => "disenador/js/main.js",
    "js/model.js" => "disenador/js/model.js",
    "js/palette.js" => "disenador/js/palette.js",
    "js/groups.js" => "disenador/js/groups.js",
    "js/panels.js" => "disenador/js/panels.js",
    "js/subflow-form.js" => "disenador/js/subflow-form.js",
    "js/subflows.js" => "disenador/js/subflows.js",
    "js/variables.js" => "disenador/js/variables.js",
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
/// `mounted` dice si las páginas de los flujos (los paneles) se sirven en este
/// mismo puerto.
pub fn nodes(registry: &Registry, mounted: bool) -> Value {
    let kinds = registry.kinds();
    let described: Vec<Value> = descriptions::all()
        .into_iter()
        .filter(|d| {
            d.get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kinds.contains(&kind))
        })
        .collect();
    json!({"nodes": described, "types": kinds, "mounted": mounted})
}

/// Un fichero de la página, o 404.
pub async fn file(path: &str) -> HttpResponse {
    let path = if path.is_empty() { "index.html" } else { path };
    match Asset::find(ASSETS, path) {
        Some(asset) => asset.response(asset.data().await, POLICY),
        None => empty_response(StatusCode::NOT_FOUND),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_of_the_page_is_embedded() {
        crate::assets::assert_all_embedded(ASSETS, "disenador");
    }
}
