//! Los ficheros del editor de Node-RED, sacados de una instalación local de
//! Node-RED (`npm install node-red`): la página, sus scripts, los nodos del
//! núcleo y los de terceros instalados al lado, con sus textos e iconos.
//!
//! ferrored no incluye ni copia nada de Node-RED: lo sirve tal cual desde la
//! carpeta que se le indica.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use anyhow::{Result, bail};
use regex::Regex;
use serde_json::{Map, Value, json};
use tracing::{debug, info};

/// Idioma de reserva de los textos, el de Node-RED.
pub const FALLBACK_LANG: &str = "en-US";

/// Un grupo de nodos que se carga junto (un `.html` de Node-RED).
#[derive(Debug, Clone)]
struct NodeSet {
    module: String,
    name: String,
    version: String,
    /// La definición del nodo para el editor.
    html: PathBuf,
    /// Carpeta `locales` y ruta, sin extensión, de la ayuda y los textos
    /// dentro de cada idioma.
    locales: Option<(PathBuf, PathBuf)>,
    types: Vec<String>,
}

/// Una instalación de Node-RED de la que se sirve el editor.
#[derive(Debug)]
pub struct Install {
    /// `@node-red/editor-client`.
    client: PathBuf,
    /// `@node-red/nodes`.
    core: PathBuf,
    version: String,
    sets: Vec<NodeSet>,
    /// Carpetas de iconos de cada módulo.
    icons: BTreeMap<String, Vec<PathBuf>>,
    /// Carpeta `resources` de cada módulo de terceros.
    resources: BTreeMap<String, PathBuf>,
}

impl Install {
    /// Busca el editor en `dir`: la carpeta donde se hizo `npm install
    /// node-red`, la de `node_modules` o la del paquete `node-red`.
    pub fn find(dir: &Path) -> Result<Install> {
        let candidates = [
            dir.join("node_modules/@node-red"),
            dir.join("node_modules/node-red/node_modules/@node-red"),
            dir.join("@node-red"),
            dir.join("node-red/node_modules/@node-red"),
            dir.join("../@node-red"),
            dir.join("lib/node_modules/node-red/node_modules/@node-red"),
        ];
        let Some(scope) = candidates
            .iter()
            .find(|c| c.join("editor-client/public/red").is_dir() && c.join("nodes/core").is_dir())
        else {
            bail!(
                "no se encuentra el editor de Node-RED en {}: tiene que ser una carpeta donde se haya hecho «npm install node-red»",
                dir.display()
            );
        };
        let client = scope.join("editor-client");
        let core = scope.join("nodes");
        let node_red = scope.join("../node-red/package.json");
        let version = read_json(&node_red)
            .or_else(|| read_json(&core.join("package.json")))
            .and_then(|p| p.get("version")?.as_str().map(str::to_string))
            .unwrap_or_else(|| "0.0.0".into());

        let mut install = Install {
            client,
            core: core.clone(),
            version: version.clone(),
            sets: Vec::new(),
            icons: BTreeMap::new(),
            resources: BTreeMap::new(),
        };
        install.add_core_sets(&core, &version);
        install
            .icons
            .entry("node-red".into())
            .or_default()
            .push(core.join("icons"));

        // Los nodos de terceros instalados en el mismo `node_modules`.
        let mut roots = vec![dir.join("node_modules")];
        if let Some(parent) = scope.parent() {
            roots.push(parent.to_path_buf());
        }
        roots.sort();
        roots.dedup();
        for root in roots
            .iter()
            .filter_map(|r| r.canonicalize().ok())
            .collect::<std::collections::BTreeSet<_>>()
        {
            install.add_modules(&root);
        }
        info!(
            "editor de Node-RED {} en {}: {} grupos de nodos",
            install.version,
            scope.display(),
            install.sets.len()
        );
        Ok(install)
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    /// Los nodos del núcleo: `core/<categoría>/NN-nombre.html`.
    fn add_core_sets(&mut self, core: &Path, version: &str) {
        let mut files: Vec<PathBuf> = list_dir(&core.join("core"))
            .into_iter()
            .filter(|d| d.is_dir())
            .flat_map(|d| list_dir(&d))
            .filter(|f| f.extension().is_some_and(|e| e == "html"))
            .collect();
        files.sort();
        for html in files {
            let Some(stem) = html.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let name = stem
                .trim_start_matches(|c: char| c.is_ascii_digit())
                .trim_start_matches('-');
            let Some(category) = html.parent().and_then(|p| p.file_name()) else {
                continue;
            };
            let types = registered_types(&html);
            self.sets.push(NodeSet {
                module: "node-red".into(),
                name: name.to_string(),
                version: version.to_string(),
                locales: Some((core.join("locales"), Path::new(category).join(stem))),
                html,
                types,
            });
        }
    }

    /// Los módulos de `root` (y de sus `@ámbitos`) que declaran nodos en su
    /// `package.json` (`"node-red": {"nodes": {...}}`).
    fn add_modules(&mut self, root: &Path) {
        let mut dirs = Vec::new();
        for entry in list_dir(root) {
            let name = entry
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if name == "@node-red" || name == "node-red" || name.starts_with('.') {
                continue;
            }
            if name.starts_with('@') {
                dirs.extend(list_dir(&entry));
            } else {
                dirs.push(entry);
            }
        }
        dirs.sort();
        for dir in dirs {
            let Some(package) = read_json(&dir.join("package.json")) else {
                continue;
            };
            let Some(nodes) = package
                .pointer("/node-red/nodes")
                .and_then(Value::as_object)
            else {
                continue;
            };
            let module = package
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let version = package
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            for (name, js) in nodes {
                let Some(js) = js.as_str() else { continue };
                let js = dir.join(js);
                let html = js.with_extension("html");
                if !html.is_file() {
                    debug!("{module}/{name}: no tiene {}", html.display());
                    continue;
                }
                let base = js.parent().unwrap_or(&dir).to_path_buf();
                let stem = PathBuf::from(js.file_stem().unwrap_or_default());
                self.icons
                    .entry(module.clone())
                    .or_default()
                    .push(base.join("icons"));
                let types = registered_types(&html);
                self.sets.push(NodeSet {
                    module: module.clone(),
                    name: name.clone(),
                    version: version.clone(),
                    html,
                    locales: Some((base.join("locales"), stem)),
                    types,
                });
            }
            self.icons
                .entry(module.clone())
                .or_default()
                .push(dir.join("icons"));
            self.resources.insert(module, dir.join("resources"));
        }
    }

    /// `GET /nodes` en JSON: los grupos de nodos.
    pub fn node_list(&self) -> Value {
        Value::Array(
            self.sets
                .iter()
                .map(|set| {
                    json!({
                        "id": format!("{}/{}", set.module, set.name),
                        "name": set.name,
                        "types": set.types,
                        "enabled": true,
                        "local": false,
                        "user": false,
                        "module": set.module,
                        "version": set.version,
                    })
                })
                .collect(),
        )
    }

    /// `GET /nodes` en HTML: las definiciones de todos los nodos, cada una
    /// con su ayuda en el idioma pedido.
    pub fn node_html(&self, lang: &str) -> String {
        let mut out = String::new();
        for set in &self.sets {
            out.push_str(&format!(
                "<!-- --- [red-module:{}/{}] --- -->\n",
                set.module, set.name
            ));
            out.push_str(&std::fs::read_to_string(&set.html).unwrap_or_default());
            out.push('\n');
            if let Some((locales, rel)) = &set.locales {
                let help = [lang, FALLBACK_LANG].iter().find_map(|l| {
                    std::fs::read_to_string(locales.join(l).join(rel).with_extension("html")).ok()
                });
                if let Some(help) = help {
                    out.push_str(&help);
                    out.push('\n');
                }
            }
        }
        out
    }

    /// `GET /nodes/messages`: los textos de los módulos de terceros, por
    /// módulo. Los del núcleo van aparte, en `/locales/node-red`.
    pub fn node_messages(&self, lang: &str) -> Value {
        let mut out = Map::new();
        for set in self.sets.iter().filter(|s| s.module != "node-red") {
            let Some((locales, rel)) = &set.locales else {
                continue;
            };
            let Some(Value::Object(messages)) =
                read_json(&locales.join(lang).join(rel).with_extension("json"))
            else {
                continue;
            };
            let entry = out.entry(set.module.clone()).or_insert_with(|| json!({}));
            if let Some(entry) = entry.as_object_mut() {
                entry.extend(messages);
            }
        }
        Value::Object(out)
    }

    /// `GET /locales/<ns>`: los textos del editor (`editor`, `jsonata`,
    /// `infotips`), los de los nodos del núcleo (`node-red`) o los de un
    /// módulo. Si no los hay en ese idioma, un objeto vacío, como Node-RED.
    pub fn locale(&self, namespace: &str, lang: &str) -> Value {
        if !valid_name(lang) {
            return json!({});
        }
        let file = match namespace {
            "editor" | "jsonata" | "infotips" => self
                .client
                .join("locales")
                .join(lang)
                .join(format!("{namespace}.json")),
            "node-red" => self.core.join("locales").join(lang).join("messages.json"),
            module => {
                return self
                    .node_messages(lang)
                    .get(module)
                    .cloned()
                    .unwrap_or_else(|| json!({}));
            }
        };
        read_json(&file).unwrap_or_else(|| json!({}))
    }

    /// Idiomas en los que está traducido el editor.
    pub fn languages(&self) -> Vec<String> {
        let mut langs: Vec<String> = list_dir(&self.client.join("locales"))
            .into_iter()
            .filter(|d| d.is_dir())
            .filter_map(|d| d.file_name()?.to_str().map(str::to_string))
            .collect();
        langs.sort();
        langs
    }

    /// El idioma de la petición si el editor lo tiene; si no, el de reserva.
    pub fn pick_lang(&self, wanted: Option<&str>, accept_language: Option<&str>) -> String {
        let langs = self.languages();
        let candidates = wanted.into_iter().chain(
            accept_language
                .unwrap_or_default()
                .split(',')
                .map(|l| l.split(';').next().unwrap_or_default().trim()),
        );
        for candidate in candidates.filter(|c| !c.is_empty()) {
            if let Some(found) = langs.iter().find(|l| l.eq_ignore_ascii_case(candidate)) {
                return found.clone();
            }
            let prefix = candidate.split('-').next().unwrap_or_default();
            if let Some(found) = langs.iter().find(|l| {
                l.split('-')
                    .next()
                    .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
            }) {
                return found.clone();
            }
        }
        FALLBACK_LANG.to_string()
    }

    /// `GET /icons`: los iconos de cada módulo.
    pub fn icon_list(&self) -> Value {
        let mut out = Map::new();
        for (module, dirs) in &self.icons {
            let mut names: Vec<String> = dirs
                .iter()
                .flat_map(|d| list_dir(d))
                .filter(|f| f.is_file())
                .filter_map(|f| f.file_name()?.to_str().map(str::to_string))
                .collect();
            names.sort();
            names.dedup();
            if !names.is_empty() {
                out.insert(module.clone(), json!(names));
            }
        }
        Value::Object(out)
    }

    /// El fichero de un icono, o el icono por defecto si no existe.
    pub fn icon(&self, module: &str, icon: &str) -> Option<PathBuf> {
        let found = self
            .icons
            .get(module)
            .into_iter()
            .flatten()
            .find_map(|dir| safe_join(dir, icon).filter(|f| f.is_file()));
        found.or_else(|| safe_join(&self.core.join("icons"), "arrow-in.svg"))
    }

    /// Un fichero de `resources` de un módulo de terceros.
    pub fn resource(&self, module: &str, path: &str) -> Option<PathBuf> {
        safe_join(self.resources.get(module)?, path).filter(|f| f.is_file())
    }

    /// Los ficheros de la vista de depuración (`/debug/view/*`).
    pub fn debug_view(&self, path: &str) -> Option<PathBuf> {
        safe_join(&self.core.join("core/common/lib/debug"), path).filter(|f| f.is_file())
    }

    /// Un fichero estático del editor (`red/…`, `vendor/…`, `favicon.ico`).
    pub fn public(&self, path: &str) -> Option<PathBuf> {
        safe_join(&self.client.join("public"), path).filter(|f| f.is_file())
    }

    /// El tema: títulos, iconos y los scripts principales.
    pub fn theme(&self) -> Value {
        let mut asset =
            json!({"red": "red/red.min.js", "main": "red/main.min.js", "vendorAce": ""});
        if self.public("vendor/monaco/monaco-bootstrap.js").is_some() {
            asset["vendorMonaco"] = json!("vendor/monaco/monaco-bootstrap.js");
        }
        json!({
            "page": {
                "title": "ferrored",
                "favicon": "favicon.ico",
                "tabicon": {"icon": "red/images/node-red-icon-black.svg", "colour": "#8f0000"},
            },
            "header": {"title": "ferrored", "image": "red/images/node-red-icon.svg"},
            "asset": asset,
            "themes": [],
        })
    }

    /// La página del editor, de la plantilla `index.mst` de Node-RED.
    pub fn index(&self) -> Result<String> {
        let template = std::fs::read_to_string(self.client.join("templates/index.mst"))?;
        let mut context = self.theme();
        context["cacheBuster"] = json!(self.version);
        Ok(render(&template, &context))
    }
}

/// Los tipos que registra un nodo (`RED.nodes.registerType`) en su `.html`
/// o en su `.js` (algunos, como `junction`, solo en el `.js`).
fn registered_types(html: &Path) -> Vec<String> {
    let text: String = [html.to_path_buf(), html.with_extension("js")]
        .iter()
        .filter_map(|f| std::fs::read_to_string(f).ok())
        .collect();
    let Ok(re) = Regex::new(r#"RED\.nodes\.registerType\(\s*['"]([^'"]+)['"]"#) else {
        return Vec::new();
    };
    let mut types: Vec<String> = Vec::new();
    for found in re.captures_iter(&text) {
        if !types.iter().any(|t| *t == found[1]) {
            types.push(found[1].to_string());
        }
    }
    types
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn list_dir(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|entries| entries.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default()
}

/// Nombre de idioma o de fichero sin trucos (`es-ES`, `zh-TW`).
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `dir/rel` si `rel` no sale de `dir` (nada de `..`, rutas absolutas ni
/// ficheros ocultos).
pub fn safe_join(dir: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel);
    let ok = rel.components().all(|c| match c {
        Component::Normal(part) => !part.to_string_lossy().starts_with('.'),
        _ => false,
    });
    (ok && !rel.as_os_str().is_empty()).then(|| dir.join(rel))
}

/// El tipo MIME de un fichero por su extensión.
pub fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "gif" => "image/gif",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "eot" => "application/vnd.ms-fontobject",
        "txt" | "md" => "text/plain; charset=utf-8",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// Lo justo de Mustache para la plantilla del editor: `{{ a.b }}` (escapado),
/// `{{{ a.b }}}` y secciones `{{#a}}…{{/a}}` sobre valores y listas, con
/// `{{.}}` para el elemento.
fn render(template: &str, context: &Value) -> String {
    render_with(template, context, None)
}

fn render_with(template: &str, context: &Value, current: Option<&Value>) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let (raw, tag_len) = if after.starts_with("{{{") {
            (true, 3)
        } else {
            (false, 2)
        };
        let close = if raw { "}}}" } else { "}}" };
        let Some(end) = after[tag_len..].find(close) else {
            out.push_str(after);
            return out;
        };
        let tag = after[tag_len..tag_len + end].trim();
        rest = &after[tag_len + end + close.len()..];
        if let Some(name) = tag.strip_prefix('#').map(str::trim) {
            let closing = format!("/{name}");
            // Busca el cierre, admitiendo espacios dentro de las llaves.
            let mut search = 0;
            let mut section_end = None;
            while let Some(pos) = rest[search..].find("{{") {
                let at = search + pos;
                if let Some(len) = rest[at + 2..].find("}}")
                    && rest[at + 2..at + 2 + len].trim().replace(' ', "")
                        == closing.replace(' ', "")
                {
                    section_end = Some((at, at + 2 + len + 2));
                    break;
                }
                search = at + 2;
            }
            let Some((inner_end, skip)) = section_end else {
                return out;
            };
            let inner = &rest[..inner_end];
            match lookup(context, current, name) {
                Some(Value::Array(items)) => {
                    for item in items {
                        out.push_str(&render_with(inner, context, Some(item)));
                    }
                }
                Some(value) if truthy(value) => {
                    out.push_str(&render_with(inner, context, Some(value)))
                }
                _ => {}
            }
            rest = &rest[skip..];
            continue;
        }
        let value = lookup(context, current, tag).map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        });
        let value = value.unwrap_or_default();
        out.push_str(&if raw { value } else { escape_html(&value) });
    }
    out.push_str(rest);
    out
}

fn lookup<'a>(context: &'a Value, current: Option<&'a Value>, name: &str) -> Option<&'a Value> {
    if name == "." {
        return current;
    }
    name.split('.')
        .try_fold(context, |value, key| value.get(key))
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        _ => true,
    }
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mustache_subset() {
        let ctx = json!({"page": {"title": "a<b", "css": ["x.css", "y.css"]}, "asset": {"m": "m.js", "n": ""}, "v": "1"});
        let t = "<t>{{ page.title }}</t>{{#page.css}}[{{.}}]{{/page.css}}{{#asset.m}}<s src=\"{{{ asset.m }}}?v={{ v }}\">{{/asset.m}}{{#asset.n}}NO{{/asset.n}}{{# page.scripts }}NO{{/ page.scripts }}";
        assert_eq!(
            render(t, &ctx),
            "<t>a&lt;b</t>[x.css][y.css]<s src=\"m.js?v=1\">"
        );
    }

    #[test]
    fn paths_stay_inside() {
        let dir = Path::new("/srv");
        assert_eq!(
            safe_join(dir, "red/red.js"),
            Some(PathBuf::from("/srv/red/red.js"))
        );
        assert_eq!(safe_join(dir, "../etc/passwd"), None);
        assert_eq!(safe_join(dir, "/etc/passwd"), None);
        assert_eq!(safe_join(dir, "red/.secret"), None);
        assert_eq!(safe_join(dir, ""), None);
    }
}
