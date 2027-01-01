//! `ui-template`: HTML con datos del último mensaje.
//!
//! Es la parte de la de Dashboard 2 que solo enseña, con su misma sintaxis, la
//! de Vue. ferrored no ejecuta código del flujo en la página: lee la template al
//! desplegar (`markup`), calcula sus expresiones con cada mensaje (`expr`) y manda a
//! los navegadores un árbol con las etiquetas, los atributos y los textos que han
//! salido (`render`), que la página crea de uno en uno.

mod expr;
mod markup;
mod render;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use async_trait::async_trait;
use serde_json::{Value, json};

use super::layout::{flag, text};
use super::live::{Live, Widget, receive, tell};
use super::store::Store;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::variant::{Object, Variant};
use markup::Document;

/// Lo que ocupa un mensaje que se enseña, como mucho.
const MAX_MESSAGE: usize = 10_000_000;

struct Template {
    document: Document,
    /// De lo que ya se ha avisado al rellenarla.
    told: Mutex<BTreeSet<String>>,
}

impl Template {
    /// La rellena con un mensaje. Devuelve los problemas nuevos.
    fn show(&self, msg: &Variant, store: &Store, id: &str) -> Vec<String> {
        let out = render::render(&self.document, msg);
        store.show(id, out.tree, out.images);
        let mut told = self.told.lock().unwrap_or_else(|e| e.into_inner());
        let mut problems = out.problems;
        // Muchos distintos serían un aviso por mensaje.
        problems.retain(|problem| told.len() < 50 && told.insert(problem.clone()));
        problems.into_iter().collect()
    }
}

impl Widget for Template {
    fn updates(_kind: &str) -> &'static [&'static str] {
        // Tampoco `format`: quien mande un mensaje podría cambiar la página.
        &[]
    }

    fn read(cfg: &NodeConfig, _store: &Arc<Store>) -> Result<Self> {
        Ok(Template {
            document: markup::read(text(cfg, "format")),
            told: Mutex::default(),
        })
    }

    fn props(cfg: &NodeConfig) -> Value {
        props(cfg)
    }

    fn settle(&self, store: &Store, id: &str) {
        let last = store.kept(id);
        let msg = last.unwrap_or_else(|| Variant::Object(Object::new()));
        self.show(&msg, store, id);
    }
}

/// Si es un widget de un grupo. Las demás, que son de una página, del panel
/// entero o solo estilos, no están soportadas.
pub fn is_local(cfg: &NodeConfig) -> bool {
    matches!(text(cfg, "templateScope"), "" | "local")
}

/// Solo sus estilos: lo demás va con los valores.
pub fn props(cfg: &NodeConfig) -> Value {
    json!({"css": markup::read(text(cfg, "format")).css})
}

pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    let passthru = flag(cfg, "passthru", true);
    if !is_local(cfg) {
        return Ok(Box::new(Elsewhere {
            scope: text(cfg, "templateScope").to_string(),
            store: store.clone(),
            passthru,
        }));
    }
    Ok(Box::new(TemplateNode {
        live: Live::build(cfg, store)?,
        passthru,
    }))
}

struct TemplateNode {
    live: Arc<Live<Template>>,
    passthru: bool,
}

/// Lo que ocupa un valor, más o menos.
fn size(value: &Variant) -> usize {
    8 + match value {
        Variant::String(text) => text.len(),
        Variant::Bytes(bytes) => bytes.len(),
        Variant::Array(items) => items.iter().map(size).sum(),
        Variant::Object(map) => map.iter().map(|(key, value)| key.len() + size(value)).sum(),
        _ => 0,
    }
}

#[async_trait]
impl Node for TemplateNode {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        self.live.start(ctx);
        for problem in &self.live.now().document.problems {
            tell(ctx, problem);
        }
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        self.live.receive(&mut msg, ctx);
        // Un mensaje que solo cambia esto deja lo que se estaba enseñando.
        let own = ["_msgid", "ui_update", "class", "visible", "enabled"];
        if msg
            .as_object()
            .keys()
            .any(|key| !own.contains(&key.as_str()))
        {
            let shown = Variant::Object(msg.as_object().clone());
            if size(&shown) > MAX_MESSAGE {
                let limit = MAX_MESSAGE / 1_000_000;
                tell(ctx, &format!("el mensaje pasa de {limit} MB: no se enseña"));
            } else {
                let store = &self.live.store;
                for problem in self.live.now().show(&shown, store, ctx.id()) {
                    tell(ctx, &problem);
                }
                store.keep(ctx.id(), shown);
            }
        }
        if self.passthru {
            ctx.send(msg).await;
        }
        Ok(())
    }
}

/// Una template que no está en un grupo: solo deja pasar los mensajes.
struct Elsewhere {
    scope: String,
    store: Arc<Store>,
    passthru: bool,
}

#[async_trait]
impl Node for Elsewhere {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        let scope = &self.scope;
        tell(
            ctx,
            &format!(
                "una ui-template de tipo «{scope}» no está soportada, solo las de un grupo: no se enseña"
            ),
        );
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        receive(&mut msg, &self.store, ctx);
        if self.passthru {
            ctx.send(msg).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// La página tiene su propia lista, por si algo se colara aquí.
    #[test]
    fn the_page_knows_the_same_tags() {
        let page = include_str!("../../../../panel/js/template.js");
        let list = page.split("TAGS = new Set('").nth(1).unwrap();
        let list: Vec<&str> = list.split('\'').next().unwrap().split(' ').collect();
        assert_eq!(list, markup::TAGS);
    }

    #[test]
    fn the_templates_of_the_docs_work() {
        let readme = include_str!("../../../../README.md");
        let blocks = readme.split("```html\n").skip(1);
        let blocks = blocks.filter_map(|block| block.split("```").next());
        let new: Vec<&str> = blocks.filter(|b| b.starts_with("<template>")).collect();
        assert_eq!(new.len(), 2);
        let node: Value = serde_json::from_str(include_str!("template.json")).unwrap();
        let first = node["defaults"]["format"].as_str().unwrap();
        for format in new.into_iter().chain([first]) {
            assert_eq!(markup::read(format).problems, Vec::<String>::new());
        }
    }
}
