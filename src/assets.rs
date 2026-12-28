//! Los ficheros de las páginas propias (el diseñador y los paneles), que van
//! dentro del binario. En un binario de depuración se leen del código fuente
//! en cada petición, si está ahí, para ver los cambios con solo recargar.

use std::path::Path;

use bytes::Bytes;
use http_body_util::Full;
use hyper::Response;
use hyper::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderName, HeaderValue,
    X_CONTENT_TYPE_OPTIONS,
};

use crate::admin::content_type;
use crate::nodes::http::HttpResponse;

/// Un fichero de una página.
pub struct Asset {
    /// Su ruta dentro de la página.
    pub name: &'static str,
    /// Su ruta en el repositorio.
    pub source: &'static str,
    pub embedded: &'static [u8],
}

/// `assets!["js/dom.js" => "disenador/js/dom.js"]`: la ruta en la página y el
/// fichero del repositorio.
macro_rules! assets {
    ($($name:literal => $source:literal),* $(,)?) => {
        &[$($crate::assets::Asset {
            name: $name,
            source: $source,
            embedded: include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/", $source)),
        }),*]
    };
}
pub(crate) use assets;

impl Asset {
    pub fn find(assets: &'static [Asset], name: &str) -> Option<&'static Asset> {
        assets.iter().find(|asset| asset.name == name)
    }

    /// El contenido: el del binario o, al desarrollar, el del código fuente.
    pub async fn data(&self) -> Bytes {
        if cfg!(debug_assertions) {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(self.source);
            if let Ok(data) = tokio::fs::read(path).await {
                return Bytes::from(data);
            }
        }
        Bytes::from_static(self.embedded)
    }

    /// La respuesta con el fichero (`data` puede llevar algo ya rellenado) y
    /// la política de seguridad de la página.
    pub fn response(&self, data: Bytes, policy: &'static str) -> HttpResponse {
        let mut response = Response::new(Full::new(data));
        let headers = response.headers_mut();
        let mut set = |name: HeaderName, value: &'static str| {
            headers.insert(name, HeaderValue::from_static(value));
        };
        set(CONTENT_TYPE, content_type(Path::new(self.name)));
        set(CONTENT_SECURITY_POLICY, policy);
        set(X_CONTENT_TYPE_OPTIONS, "nosniff");
        // Al cambiar de versión de ferrored no puede quedar una página a medias.
        set(CACHE_CONTROL, "no-cache");
        response
    }
}

/// Todo lo que hay en la carpeta `dir` del repositorio, salvo sus pruebas,
/// está en `assets`.
#[cfg(test)]
pub fn assert_all_embedded(assets: &[Asset], dir: &str) {
    fn on_disk(dir: &Path, prefix: &str, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = format!("{prefix}/{}", entry.file_name().to_string_lossy());
            if !entry.path().is_dir() {
                out.push(name);
            } else if entry.file_name() != "pruebas" {
                on_disk(&entry.path(), &name, out);
            }
        }
    }
    let mut files = Vec::new();
    on_disk(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join(dir),
        dir,
        &mut files,
    );
    files.sort();
    let own = format!("{dir}/");
    let mut embedded: Vec<&str> = assets
        .iter()
        .map(|asset| asset.source)
        .filter(|source| source.starts_with(&own))
        .collect();
    embedded.sort_unstable();
    assert_eq!(files, embedded);
}
