//! `ui-control`: cambia de página y enseña, esconde, habilita o deshabilita
//! páginas, grupos y widgets. También dice qué pantallas hay y dónde están.
//!
//! Lo que se enseña y lo que está habilitado es estado, como el valor de un
//! widget: vale para las pantallas que se abran después. Ir a una página es un
//! suceso, y solo les pasa a las que están. Con `msg._client.socketId` las dos
//! cosas son solo de esa pantalla, hasta que se vaya.

use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use serde_json::{Map, Value, json};

use super::check_place;
use super::layout::{
    accepts_client, is_link, is_off, is_window, number, routes, tab_key, tabs, text,
};
use super::live::tell;
use super::screens::{Act, message, report};
use super::store::Store;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::variant::Variant;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    Page,
    Group,
    Widget,
}

/// Un nodo al que se puede nombrar.
struct Known {
    id: String,
    name: String,
    part: Part,
    parent: String,
    /// Es un grupo que se abre en una ventana.
    window: bool,
    /// Las pestañas de una página: su id y su nombre.
    tabs: Vec<(String, String)>,
}

/// Una fila de «acciones», ya comprobada.
struct Action {
    verb: String,
    target_type: String,
    target: String,
}

/// Un cambio: el nodo, `visible` o `enabled`, y si lo está.
type Change = (String, &'static str, bool);

struct Steer {
    store: Arc<Store>,
    base: String,
    scoped: bool,
    events: String,
    /// Las acciones del nodo; `None` si las dice el mensaje.
    actions: Option<Vec<Action>>,
    nodes: Vec<Known>,
    /// Lo que hay en el menú, en orden: el id de cada página, o `None` si es un
    /// enlace.
    menu: Vec<Option<String>>,
}

pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    check_place(cfg)?;
    let events = text(cfg, "events");
    if !["", "none", "all", "change", "connect"].contains(&events) {
        bail!("los sucesos «{events}» no están soportados");
    }
    let own = text(cfg, "ui");
    let mut nodes: Vec<(&NodeConfig, Known)> = cfg
        .flow_nodes()
        .filter(|node| !is_off(cfg, node))
        .filter_map(|node| {
            let (part, parent) = match node.kind.as_str() {
                "ui-page" => (Part::Page, "ui"),
                "ui-group" => (Part::Group, "page"),
                "ui-base" | "ui-theme" | "ui-link" => return None,
                kind if kind.starts_with("ui-") => (Part::Widget, "group"),
                _ => return None,
            };
            let known = Known {
                id: node.id.clone(),
                name: node.name.clone(),
                part,
                parent: text(node, parent).to_string(),
                window: part == Part::Group && is_window(node),
                tabs: tabs(node)
                    .into_iter()
                    .map(|(id, name)| (id.to_string(), name.to_string()))
                    .collect(),
            };
            Some((node, known))
        })
        .collect();
    // Si hay varios con el mismo nombre vale el primero: el orden no puede
    // cambiar de un arranque a otro.
    let order = |node: &NodeConfig| number(node, "order").unwrap_or(0.0);
    nodes.sort_by(|(a, _), (b, _)| order(a).total_cmp(&order(b)).then_with(|| a.id.cmp(&b.id)));
    let actions = (text(cfg, "inputMode") == "actions")
        .then(|| read_actions(cfg))
        .transpose()?;
    let menu = routes(cfg, own).into_iter();
    Ok(Box::new(Steer {
        store: store.clone(),
        base: own.to_string(),
        scoped: accepts_client(cfg),
        events: events.to_string(),
        actions,
        nodes: nodes.into_iter().map(|(_, known)| known).collect(),
        menu: menu
            .map(|node| (node.kind == "ui-page").then(|| node.id.clone()))
            .collect(),
    }))
}

fn read_actions(cfg: &NodeConfig) -> Result<Vec<Action>> {
    let list = cfg.props.get("actions").and_then(Value::as_array);
    list.into_iter()
        .flatten()
        .map(|row| {
            let field = |name: &str| row[name].as_str().unwrap_or_default().to_string();
            let action = Action {
                verb: field("action"),
                target_type: field("targetType"),
                target: field("target"),
            };
            match (action.verb.as_str(), action.target_type.as_str()) {
                ("navigate", "next" | "prev" | "refresh") => {}
                ("navigate", "page" | "msg")
                | ("show" | "hide", "tab")
                | ("show" | "hide" | "enable" | "disable", "page" | "group" | "widget" | "msg") => {
                }
                (verb, target) => bail!("la acción «{verb}» sobre «{target}» no está soportada"),
            }
            Ok(action)
        })
        .collect()
}

/// Parte por los dos puntos que no llevan una barra invertida delante.
fn split(name: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&':') => {
                chars.next();
                parts.last_mut().unwrap_or(&mut String::new()).push(':');
            }
            ':' => parts.push(String::new()),
            c => parts.last_mut().unwrap_or(&mut String::new()).push(c),
        }
    }
    parts
}

impl Steer {
    fn by_id(&self, id: &str, part: Part) -> Option<&Known> {
        self.nodes.iter().find(|n| n.part == part && n.id == id)
    }

    /// El nodo con ese id o ese nombre, dentro de `inside` si se dice.
    fn find(&self, part: Part, key: &str, inside: Option<&Known>) -> Result<&Known> {
        let kind = match part {
            Part::Page => "página",
            Part::Group => "grupo",
            Part::Widget => "widget",
        };
        if key.is_empty() {
            bail!("falta decir qué {kind}");
        }
        let within = |n: &&Known| inside.is_none_or(|inside| n.parent == inside.id);
        let place = inside
            .map(|inside| format!(" en «{}»", inside.name))
            .unwrap_or_default();
        self.by_id(key, part)
            .filter(within)
            .or_else(|| {
                let mut named = self.nodes.iter().filter(|n| n.part == part);
                named.find(|n| n.name == key && within(n))
            })
            .with_context(|| format!("no existe: {kind} «{key}»{place}"))
    }

    /// El nodo que dice un elemento de una lista: `"página:grupo:widget"`, con
    /// lo que haga falta, o `{page, group, widget}`.
    fn resolve(&self, part: Part, given: &Value) -> Result<&Known> {
        let depth = match part {
            Part::Page => 1,
            Part::Group => 2,
            Part::Widget => 3,
        };
        let names: Vec<Option<String>> = match given {
            Value::String(name) => {
                let parts = split(name);
                if parts.len() > depth {
                    bail!(
                        "«{name}» tiene demasiadas partes: ¿falta poner \\\\ delante de algún «:»?"
                    );
                }
                let missing = depth - parts.len();
                let parts = parts.into_iter().map(Some);
                std::iter::repeat_n(None, missing).chain(parts).collect()
            }
            Value::Object(_) => ["page", "group", "widget"][..depth]
                .iter()
                .map(|key| given[*key].as_str().map(str::to_string))
                .collect(),
            _ => bail!("cada elemento tiene que ser un texto o un objeto"),
        };
        let mut found = None;
        for (name, part) in names.iter().zip([Part::Page, Part::Group, Part::Widget]) {
            if let Some(name) = name {
                // Con la página y el widget, pero sin el grupo, no se mira más.
                let inside = found.filter(|n: &&Known| n.part as u8 + 1 == part as u8);
                found = Some(self.find(part, name, inside)?);
            }
        }
        found
            .filter(|n| n.part == part)
            .context("no dice sobre qué actúa")
    }

    /// La pestaña que dice `"pestaña"`, `"página:pestaña"` o `{page, tab}`, con su
    /// id o su nombre.
    fn tab(&self, given: &Value) -> Result<String> {
        let (page, name) = match given {
            Value::String(name) => match split(name).as_mut_slice() {
                [tab] => (None, std::mem::take(tab)),
                [page, tab] => (Some(std::mem::take(page)), std::mem::take(tab)),
                _ => bail!(
                    "«{name}» tiene demasiadas partes: ¿falta poner \\\\ delante de algún «:»?"
                ),
            },
            Value::Object(_) => (
                given["page"].as_str().map(str::to_string),
                given["tab"]
                    .as_str()
                    .context("falta decir qué pestaña")?
                    .to_string(),
            ),
            _ => bail!("cada elemento tiene que ser un texto o un objeto"),
        };
        let page = page
            .map(|page| self.find(Part::Page, &page, None))
            .transpose()?;
        let pages = self.nodes.iter().filter(|n| n.part == Part::Page);
        let pages = pages.filter(|n| page.is_none_or(|page| page.id == n.id));
        let tabs = pages.flat_map(|page| page.tabs.iter().map(move |tab| (page, tab)));
        let found = tabs
            .clone()
            .find(|(_, (id, _))| *id == name)
            .or_else(|| tabs.clone().find(|(_, (_, own))| *own == name));
        let place = page.map(|page| format!(" en «{}»", page.name));
        let (page, (id, _)) = found.with_context(|| {
            let place = place.unwrap_or_default();
            format!("no existe: pestaña «{name}»{place}")
        })?;
        Ok(tab_key(&page.id, id))
    }

    /// Los cambios de `pages`, `groups` o `widgets`; sin `part`, de `pageTabs`.
    fn section(&self, part: Option<Part>, given: &Value) -> Result<Vec<Change>> {
        let mut changes = Vec::new();
        for (verb, key, value) in [
            ("show", "visible", true),
            ("hide", "visible", false),
            ("enable", "enabled", true),
            ("disable", "enabled", false),
        ] {
            let list = given.get(verb);
            let Some(list) = list.filter(|_| part.is_some() || key == "visible") else {
                continue;
            };
            let list = list
                .as_array()
                .with_context(|| format!("«{verb}» tiene que ser un array"))?;
            for item in list {
                let id = match part {
                    Some(part) => self.resolve(part, item)?.id.clone(),
                    None => self.tab(item)?,
                };
                changes.push((id, key, value));
            }
        }
        Ok(changes)
    }

    /// A qué página ir: su id, `+1`, `-1` o nada, que es volver a cargar.
    fn page(&self, given: &Value) -> Result<Value> {
        match given {
            Value::String(name) if ["", "+1", "-1"].contains(&name.as_str()) => Ok(given.clone()),
            Value::Null => Ok(json!("")),
            Value::Number(number) => {
                let is = |n: &usize| Some(*n as f64) == number.as_f64();
                let index = (0..self.menu.len()).find(is);
                let page = index.and_then(|n| self.menu[n].as_ref());
                let page =
                    page.with_context(|| format!("no hay ninguna página número {number}"))?;
                Ok(json!(page))
            }
            Value::String(name) => {
                let mut pages = self.nodes.iter().filter(|n| n.part == Part::Page);
                let page =
                    pages.find(|n| (n.name == *name || n.id == *name) && n.parent == self.base);
                let page = page.with_context(|| format!("no hay ninguna página «{name}»"))?;
                Ok(json!(page.id))
            }
            _ => bail!("la página tiene que ser su nombre o su número"),
        }
    }

    /// El payload que equivale a las acciones del nodo, y a qué página van.
    fn read_payload(&self, actions: &[Action], msg: &Msg) -> Result<Map<String, Value>> {
        let mut payload = Map::new();
        let mut add = |part: Option<Part>, verb: &str, target: Value| {
            let section = match part {
                Some(Part::Page) => "pages",
                Some(Part::Group) => "groups",
                Some(Part::Widget) => "widgets",
                None => "pageTabs",
            };
            let section = payload.entry(section).or_insert_with(|| json!({}));
            match section[verb].as_array_mut() {
                Some(list) => list.push(target),
                None => section[verb] = json!([target]),
            }
        };
        let mut go = None;
        for action in actions {
            let value = || {
                let value = msg.get(&action.target).filter(|value| !value.is_null());
                let value =
                    value.with_context(|| format!("msg.{} no tiene nada", action.target))?;
                anyhow::Ok(value.to_json())
            };
            match (action.verb.as_str(), action.target_type.as_str()) {
                (_, "next") => go = Some(json!("+1")),
                (_, "prev") => go = Some(json!("-1")),
                (_, "refresh") => go = Some(json!("")),
                ("navigate", from) => {
                    let value = match from {
                        "msg" => value()?,
                        _ => json!(action.target),
                    };
                    let page = value.as_str().and_then(|id| self.by_id(id, Part::Page));
                    if from == "page" && page.is_none() {
                        bail!("no existe la página «{}»", action.target);
                    }
                    go = Some(value);
                }
                (verb, "msg") => {
                    let targets = match value()? {
                        Value::Array(targets) => targets,
                        target => vec![target],
                    };
                    for target in targets {
                        let name = target.as_str().map_or(target.to_string(), str::to_string);
                        add(Some(self.guess(&name)?), verb, json!(name));
                    }
                }
                (verb, target) => {
                    let part = match target {
                        "page" => Some(Part::Page),
                        "group" => Some(Part::Group),
                        "tab" => None,
                        _ => Some(Part::Widget),
                    };
                    add(part, verb, json!(action.target));
                }
            }
        }
        if let Some(go) = go {
            payload.insert("page".into(), go);
        }
        Ok(payload)
    }

    /// De qué tipo es lo que nombra un mensaje.
    fn guess(&self, name: &str) -> Result<Part> {
        if let Some(node) = self.nodes.iter().find(|n| n.id == name) {
            return Ok(node.part);
        }
        match split(name).as_slice() {
            [first, _] => Ok(if self.find(Part::Page, first, None).is_ok() {
                Part::Group
            } else {
                Part::Widget
            }),
            [_, _, _] => Ok(Part::Widget),
            _ => {
                let mut parts = [Part::Page, Part::Group, Part::Widget]
                    .into_iter()
                    .filter(|part| self.nodes.iter().any(|n| n.part == *part && n.name == name));
                match (parts.next(), parts.next()) {
                    (Some(part), None) => Ok(part),
                    (Some(_), Some(_)) => {
                        bail!("hay más de una cosa que se llama «{name}»: usa su id")
                    }
                    _ => bail!("no hay ninguna página, grupo ni widget «{name}»"),
                }
            }
        }
    }

    /// Hace lo que dice `payload`. Si algo no vale se queda lo de antes, como en
    /// Dashboard 2, y se devuelve el error.
    async fn act(
        &self,
        mut payload: Map<String, Value>,
        screen: Option<String>,
        ctx: &NodeContext,
    ) -> Result<()> {
        let mut failed: Option<anyhow::Error> = None;
        let mut body = Map::new();
        if payload.contains_key("page") || payload.contains_key("tab") {
            let given = payload.get("page").filter(|page| !page.is_null());
            let given = given.or(payload.get("tab")).unwrap_or(&Value::Null);
            match self.page(given) {
                Ok(page) => {
                    body.insert("page".into(), page);
                    if let Some(query) = payload.remove("query").filter(Value::is_object) {
                        body.insert("query".into(), query);
                    }
                }
                // Lo demás del mensaje se hace igual.
                Err(reason) => failed = Some(reason),
            }
        }
        let mut changes = Vec::new();
        let mut answers = 0;
        let mut stopped = false;
        for (names, part) in [
            (["pages", "tabs"], Some(Part::Page)),
            (["pageTabs", "pageTabs"], None),
            (["groups", "group"], Some(Part::Group)),
            (["widgets", "widget"], Some(Part::Widget)),
        ] {
            let Some(given) = names.iter().find_map(|name| payload.get(*name)) else {
                continue;
            };
            match self.section(part, given) {
                Ok(found) => {
                    changes.extend(found);
                    answers += usize::from(matches!(part, Some(Part::Group | Part::Widget)));
                }
                Err(reason) => {
                    failed = Some(reason);
                    stopped = true;
                    break;
                }
            }
        }
        // Una ventana se abre o se cierra ahora, en las pantallas que hay.
        let mut windows = Map::new();
        changes.retain(|(id, key, value)| {
            let window = self.by_id(id, Part::Group).is_some_and(|n| n.window);
            let moved = window && *key == "visible";
            if moved {
                windows.insert(id.clone(), json!(value));
            }
            !moved
        });
        if !windows.is_empty() {
            body.insert("windows".into(), Value::Object(windows));
        }
        if let Some(url) = payload.get("url").filter(|_| !stopped) {
            match url.as_str().filter(|url| is_link(url)) {
                Some(url) => {
                    body.insert("url".into(), json!(url));
                    if let Some(target) = payload.get("target").and_then(Value::as_str) {
                        body.insert("target".into(), json!(target));
                    }
                }
                None => failed = Some(anyhow!("la dirección {url} no se puede abrir")),
            }
        }
        if screen.is_none() {
            for (id, key, value) in &changes {
                self.store.set(id, key, json!(value));
            }
        }
        if !changes.is_empty() || !body.is_empty() {
            self.store
                .steer(ctx.id(), screen, Value::Object(body), changes);
        }
        for _ in 0..answers {
            ctx.send(message(json!({"payload": "input"}))).await;
        }
        failed.map_or(Ok(()), Err)
    }
}

#[async_trait]
impl Node for Steer {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        let all = self.events == "all";
        let connects = all || self.events == "connect";
        let changes = all || self.events == "change";
        if connects || changes {
            report(&self.base, ctx, move |act| {
                let fields = match act {
                    Act::Connect if connects => json!({"payload": "connect"}),
                    Act::Lost if connects => json!({"payload": "lost"}),
                    Act::Page { to, .. } if changes => {
                        json!({"payload": "change", "tab": to.index, "name": to.name})
                    }
                    Act::Tab { of, tab } if changes => {
                        let name = of.tabs.get(&tab.id);
                        json!({"payload": "tab", "tab": tab.index, "id": tab.id, "name": name, "page": of.name})
                    }
                    _ => return Vec::new(),
                };
                vec![message(fields)]
            });
        }
        Ok(())
    }

    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        let client = |name: &str| {
            let id = msg.get(&format!("_client.{name}"));
            id.filter(|id| self.scoped && !id.is_null())
        };
        let screen = client("socketId").and_then(Variant::as_str);
        if screen.is_none() && client("clientId").is_some() {
            tell(ctx, "msg._client.clientId no está soportado: usa socketId");
            return Ok(());
        }
        let payload = match &self.actions {
            Some(actions) => self.read_payload(actions, &msg)?,
            None => match msg.get("payload").map(Variant::to_json) {
                Some(Value::Object(payload)) => payload,
                Some(Value::Null) => bail!("msg.payload es nulo"),
                Some(Value::Array(_)) => bail!("msg.payload es un array: tiene que ser un objeto"),
                // Sin payload, Dashboard 2 vuelve a cargar la página.
                page => Map::from_iter([("page".to_string(), page.unwrap_or_default())]),
            },
        };
        self.act(payload, screen.map(str::to_string), ctx).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_split_by_colons() {
        assert_eq!(split("a"), ["a"]);
        assert_eq!(split("a:b"), ["a", "b"]);
        assert_eq!(split("a\\:b:c\\d"), ["a:b", "c\\d"]);
        assert_eq!(split(":"), ["", ""]);
    }
}
