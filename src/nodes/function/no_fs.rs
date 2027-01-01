//! El módulo `fs` de los nodos `function` donde no lo hay: en Windows no está
//! hecho recorrer las rutas sin seguir enlaces (ver `fs.rs`).

use std::path::Path;

use anyhow::{Result, bail};
use rquickjs::{Ctx, Value as JsValue};

/// La carpeta de la que no se puede salir. Aquí no se puede crear.
#[derive(Debug, Clone)]
pub struct FsRoot(std::convert::Infallible);

impl FsRoot {
    pub fn open(_folder: impl AsRef<Path>) -> Result<Self> {
        bail!("el módulo fs de los nodos function solo está en Linux, macOS y otros Unix")
    }
}

pub(super) fn module<'js>(
    _ctx: &Ctx<'js>,
    root: &FsRoot,
    _max: Option<usize>,
) -> rquickjs::Result<JsValue<'js>> {
    match root.0 {}
}
