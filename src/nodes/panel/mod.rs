//! Paneles: páginas web para ver y mandar sobre lo que hacen los flujos. Son
//! los nodos `ui-*` de Dashboard 2 de FlowFuse
//! (`@flowfuse/node-red-dashboard` 1.41.0), con sus mismos campos, y una
//! página propia (carpeta `panel/`).
//!
//! De configuración: `ui-base` (el panel y su ruta), `ui-page`, `ui-link` (un
//! enlace en el menú), `ui-group` y `ui-theme`. Los widgets: `ui-text`, `ui-gauge`, `ui-chart` (que guarda sus
//! puntos en `history`) y los que mandan (ver `control`),
//! `ui-button`, `ui-switch`, `ui-slider` y los que eligen entre unas opciones
//! (`choices`): `ui-dropdown`, `ui-radio-group` y `ui-button-group`; en los
//! que se escribe (`inputs`), `ui-text-input` y `ui-number-input`, y `ui-form`.
//! `ui-table` enseña filas (`rows`) y también manda; `ui-progress` es una barra,
//! `ui-led` (`@flowfuse/node-red-dashboard-2-ui-led`), una luz de color, y
//! `ui-spacer`, un hueco. `ui-template` enseña HTML con datos, sin ejecutar código. `ui-notification` no está en ningún grupo: es un
//! suceso que sale por encima de la página. `ui-control` (`steer`) cambia de
//! página y enseña o esconde cosas, y con `ui-event` (`screens`) cuenta qué
//! pantallas hay y qué miran.
//! Los que no están soportados dejan un recuadro que lo dice, sin impedir el
//! despliegue.
//!
//! Casi todos se pueden cambiar con `msg.ui_update` (ver `live`).
//!
//! Cada widget apunta lo que tiene que enseñar en un [`Store`] que sobrevive a
//! los despliegues, y el `ui-base` sirve la página y manda los cambios a los
//! navegadores conectados (ver `server`), en el mismo servidor que los
//! `http in`.

mod button;
mod chart;
mod choices;
mod control;
mod form;
mod gauge;
mod history;
mod inputs;
mod layout;
mod led;
mod live;
mod notification;
mod progress;
mod rows;
mod screens;
mod server;
mod slider;
mod steer;
mod store;
mod switch;
mod table;
mod template;
mod text;

use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;

use super::config;
use super::http::HttpSettings;
use crate::admin::AdminAuth;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext, Registry};
use layout::Layout;
pub use store::Store;

/// Ajustes de los paneles.
#[derive(Debug, Clone, Default)]
pub struct PanelSettings {
    /// Quién puede entrar (`--panel-usuarios`): con el permiso `read` solo se
    /// ve; con `*`, también se manda. Sin usuarios, los paneles solo responden
    /// a la propia máquina.
    pub users: Option<Arc<AdminAuth>>,
    /// Nombres de host, además de IP, `localhost` y `.local`, con los que se
    /// puede llegar a los paneles (`--admin-host`).
    pub allowed_hosts: Vec<String>,
    /// Lo que enseñan los widgets, que se conserva de un despliegue a otro.
    pub store: Arc<Store>,
}

/// Registra los nodos de los paneles, que se sirven en el servidor HTTP de
/// estos ajustes.
pub(crate) fn register(registry: &mut Registry, http: &HttpSettings) {
    let settings = http.clone();
    registry.register("ui-base", move |cfg| {
        Ok(Box::new(Base {
            layout: Some(Layout::build(cfg)?),
            settings: settings.clone(),
        }))
    });
    for kind in ["ui-page", "ui-group", "ui-theme", "ui-link"] {
        registry.register(kind, config::build);
    }
    type Build = fn(&NodeConfig, &Arc<Store>) -> Result<Box<dyn Node>>;
    let widgets: [(&str, Build); 20] = [
        ("ui-text", text::build),
        ("ui-button", button::build),
        ("ui-switch", switch::build),
        ("ui-slider", slider::build),
        ("ui-dropdown", choices::build),
        ("ui-radio-group", choices::build),
        ("ui-button-group", choices::build),
        ("ui-text-input", inputs::build_text),
        ("ui-number-input", inputs::build_number),
        ("ui-form", form::build),
        ("ui-gauge", gauge::build),
        ("ui-led", led::build),
        ("ui-chart", chart::build),
        ("ui-table", table::build),
        ("ui-progress", progress::build),
        ("ui-template", template::build),
        ("ui-spacer", spacer),
        ("ui-notification", notification::build),
        ("ui-control", steer::build),
        ("ui-event", screens::build_event),
    ];
    for (kind, build) in widgets {
        let store = http.panel.store.clone();
        registry.register(kind, move |cfg| build(cfg, &store));
    }
}

/// El `ui-spacer`: un hueco en un grupo.
fn spacer(cfg: &NodeConfig, _store: &Arc<Store>) -> Result<Box<dyn Node>> {
    check_place(cfg)?;
    config::build(cfg)
}

/// El `ui-base`: el panel entero.
struct Base {
    /// Hasta que arranca.
    layout: Option<Layout>,
    settings: HttpSettings,
}

#[async_trait]
impl Node for Base {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        match self.layout.take() {
            Some(layout) => server::start(layout, &self.settings, ctx).await,
            None => Ok(()),
        }
    }

    async fn on_msg(&mut self, _msg: Msg, _ctx: &NodeContext) -> Result<()> {
        Ok(())
    }
}

/// Comprueba que un widget está en un grupo de una página de un panel: si no,
/// no saldría en ningún sitio.
fn check_place(cfg: &NodeConfig) -> Result<()> {
    let mut node = cfg;
    let path = [
        ("group", "ui-group"),
        ("page", "ui-page"),
        ("ui", "ui-base"),
    ];
    // Estos son del panel entero.
    let whole = ["ui-notification", "ui-control", "ui-event"];
    let skip = if whole.contains(&cfg.kind.as_str()) {
        2
    } else {
        0
    };
    for (field, kind) in &path[skip..] {
        let id = node
            .props
            .get(*field)
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if id.is_empty() {
            bail!("falta elegir el {kind} («{field}» de «{}»)", node.label());
        }
        node = cfg
            .config_node(id)
            .filter(|n| n.kind == *kind)
            .with_context(|| format!("no existe el {kind} «{id}» de «{}»", node.label()))?;
    }
    Ok(())
}
