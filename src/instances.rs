//! El fichero de `--instancias`: qué instancias hay y con qué opciones. Se
//! revisa entero antes de arrancar nada y se dan todos los errores juntos.
//!
//! Las opciones son las de la línea de órdenes, con sus nombres, y las lee el
//! mismo código: aquí solo se pasan a argumentos.

use std::collections::{BTreeMap, HashSet};
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value};

use crate::{Args, parse_args_from};

/// Qué valor lleva una opción de la línea de órdenes.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Flag,
    Number,
    /// Una dirección o solo el puerto.
    Listen,
    /// Un texto o una lista: la opción se repite.
    List,
    /// Una ruta que parte de la carpeta del fichero de instancias.
    Path,
    /// Lo mismo, y tiene que existir.
    Existing,
}

const OPTIONS: &[(&str, Kind)] = &[
    ("contexto", Kind::Path),
    ("http", Kind::Listen),
    ("admin", Kind::Listen),
    ("admin-host", Kind::List),
    ("admin-usuarios", Kind::Existing),
    ("editor", Kind::Existing),
    ("disenador", Kind::Flag),
    ("hilos", Kind::Number),
    ("tcp-limite", Kind::Number),
    ("memoria-function", Kind::Number),
    ("function-fs", Kind::Existing),
    ("panel-usuarios", Kind::Existing),
];
/// Lo que no es una opción de la línea de órdenes.
const OWN: &[&str] = &["nombre", "activa", "flujos", "carpeta", "entorno"];
/// Lo que no puede ser común a todas.
const NOT_COMMON: &[&str] = &["nombre", "flujos", "contexto"];
/// Nodos que atiende el servidor HTTP, que solo se abre si hay alguno.
const SERVED: &[&str] = &["http in", "websocket-listener", "ui-base"];

/// Una instancia lista para arrancar.
pub struct Instance {
    pub name: String,
    pub args: Vec<String>,
    /// Puede tener contraseñas: no se escribe en ningún sitio.
    pub env: BTreeMap<String, String>,
    pub folder: PathBuf,
    pub flows: PathBuf,
    /// Dónde atiende, para la tabla del arranque.
    pub address: String,
}

/// Una instancia y lo que hace falta para compararla con las demás.
struct Checked {
    instance: Instance,
    listens: Vec<SocketAddr>,
    context: Option<PathBuf>,
    fs: Option<PathBuf>,
}

/// Las instancias activas y los avisos, o todos los errores.
pub fn load(file: &Path) -> Result<(Vec<Instance>, Vec<String>), Vec<String>> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| vec![format!("no se pudo leer {}: {e}", file.display())])?;
    let base = file.parent().unwrap_or(Path::new(""));
    let base = std::path::absolute(base.join("."))
        .map_err(|e| vec![format!("carpeta de {}: {e}", file.display())])?;
    // El error de serde_json dice la línea, no el contenido.
    let json = serde_json::from_str(&text)
        .map_err(|e| vec![format!("{} no es JSON válido: {e}", file.display())])?;
    check(&json, &normal(&base))
}

fn check(json: &Value, base: &Path) -> Result<(Vec<Instance>, Vec<String>), Vec<String>> {
    let mut errors = Vec::new();
    let Some(root) = json.as_object() else {
        return Err(vec![
            "tiene que ser un objeto con la lista «instancias»".into(),
        ]);
    };
    for key in root
        .keys()
        .filter(|key| !["comunes", "instancias"].contains(&key.as_str()))
    {
        errors.push(format!(
            "no se conoce «{key}»: solo hay «comunes» e «instancias»"
        ));
    }
    let empty = Map::new();
    let common = match root.get("comunes") {
        None => &empty,
        Some(Value::Object(common)) => common,
        Some(_) => {
            errors.push("«comunes» tiene que ser un objeto".into());
            &empty
        }
    };
    for key in common.keys() {
        if NOT_COMMON.contains(&key.as_str()) {
            errors.push(format!(
                "comunes: «{key}» tiene que ser distinto en cada instancia"
            ));
        } else if !is_known(key) {
            errors.push(format!("comunes: opción desconocida «{key}»"));
        }
    }
    let list = match root.get("instancias").and_then(Value::as_array) {
        Some(list) if !list.is_empty() => list.as_slice(),
        _ => {
            errors.push("falta «instancias», una lista con al menos una".into());
            &[]
        }
    };
    let mut names = HashSet::new();
    let mut active = Vec::new();
    for (i, item) in list.iter().enumerate() {
        let Some(own) = item.as_object() else {
            errors.push(format!("la instancia {} tiene que ser un objeto", i + 1));
            continue;
        };
        let name = own
            .get("nombre")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let who = match name {
            "" => format!("instancia {}", i + 1),
            name => format!("«{}»", name.escape_debug()),
        };
        if name.is_empty() || name.chars().any(char::is_control) {
            errors.push(format!("{who}: falta «nombre», o no vale"));
        } else if !names.insert(name) {
            errors.push(format!("{who}: hay otra instancia con ese nombre"));
        }
        let mut problems = Vec::new();
        let checked = read(name, own, common, base, &mut problems);
        errors.extend(
            problems
                .into_iter()
                .map(|problem| format!("{who}: {problem}")),
        );
        active.extend(checked);
    }
    let warnings = compare(&active, &mut errors);
    if errors.is_empty() && active.is_empty() {
        errors.push("no hay ninguna instancia activa".into());
    }
    match errors.is_empty() {
        true => Ok((
            active.into_iter().map(|checked| checked.instance).collect(),
            warnings,
        )),
        false => Err(errors),
    }
}

fn is_known(key: &str) -> bool {
    OWN.contains(&key) || OPTIONS.iter().any(|(name, _)| *name == key)
}

/// Lee una instancia. `None` si está desactivada o tiene errores.
fn read(
    name: &str,
    own: &Map<String, Value>,
    common: &Map<String, Value>,
    base: &Path,
    errors: &mut Vec<String>,
) -> Option<Checked> {
    let before = errors.len();
    for key in own.keys().filter(|key| !is_known(key)) {
        errors.push(format!("opción desconocida «{key}»"));
    }
    // Con `null` se quita un valor común.
    let get = |key: &str| {
        own.get(key)
            .or_else(|| common.get(key))
            .filter(|value| !value.is_null())
    };
    let enabled = match get("activa") {
        None => true,
        Some(Value::Bool(enabled)) => *enabled,
        Some(_) => {
            errors.push("«activa» tiene que ser true o false".into());
            true
        }
    };
    let path = |text: &str| normal(&base.join(text));
    let mut args = vec!["--parar-con-entrada".to_string()];
    for (option, kind) in OPTIONS {
        let Some(value) = get(option) else { continue };
        let values = match (kind, value) {
            (Kind::Flag, Value::Bool(on)) => {
                if *on {
                    args.push(format!("--{option}"));
                }
                continue;
            }
            (Kind::List, Value::Array(list)) => list
                .iter()
                .map(|item| item.as_str().map(str::to_string))
                .collect(),
            (Kind::Number | Kind::Listen, Value::Number(number)) => Some(vec![number.to_string()]),
            (Kind::Flag, _) => None,
            (Kind::Path | Kind::Existing, Value::String(text)) if text.is_empty() => None,
            (Kind::Path | Kind::Existing, Value::String(text)) => {
                let path = path(text);
                if *kind == Kind::Existing && !path.exists() {
                    errors.push(format!("«{option}»: no existe {}", path.display()));
                    continue;
                }
                path.to_str().map(|path| vec![path.to_string()])
            }
            (_, Value::String(text)) => Some(vec![text.clone()]),
            _ => None,
        };
        let Some(values) = values else {
            let expected = match kind {
                Kind::Flag => "true o false",
                Kind::Number => "un número",
                Kind::Listen => "un puerto o una dirección",
                Kind::List => "un texto o una lista de textos",
                Kind::Path | Kind::Existing => "una ruta",
            };
            errors.push(format!("«{option}» tiene que ser {expected}"));
            continue;
        };
        args.extend(
            values
                .into_iter()
                .flat_map(|value| [format!("--{option}"), value]),
        );
    }
    let folder = match get("carpeta") {
        None => base.to_path_buf(),
        Some(Value::String(text)) if path(text).is_dir() => path(text),
        Some(_) => {
            errors.push("«carpeta» tiene que ser una carpeta que exista".into());
            base.to_path_buf()
        }
    };
    let flows = match get("flujos") {
        Some(Value::String(text)) if !text.is_empty() => path(text),
        _ => {
            errors.push("falta «flujos», la ruta de su flows.json".into());
            return None;
        }
    };
    args.push(flows.to_string_lossy().into_owned());
    let mut env = BTreeMap::new();
    for source in [common, own] {
        read_env(source.get("entorno"), &mut env, errors);
    }
    // De una desactivada basta con que esté bien escrita.
    if !enabled || errors.len() > before {
        return None;
    }
    let parsed = match parse_args_from(args.iter().cloned()) {
        Ok(parsed) => parsed,
        Err(e) => {
            errors.push(format!("{e:#}"));
            return None;
        }
    };
    missing_features(&parsed, errors);
    if parsed.admin_listen.is_none() && !flows.is_file() {
        errors.push(format!("no existe {}", flows.display()));
    }
    if errors.len() > before {
        return None;
    }
    let (listens, address) = addresses(&parsed, &flows);
    let context = parsed.context_file.map(PathBuf::from);
    let fs = get("function-fs").and_then(Value::as_str).map(path);
    let instance = Instance {
        name: name.to_string(),
        args,
        env,
        folder,
        flows,
        address,
    };
    Some(Checked {
        instance,
        listens,
        context,
        fs,
    })
}

/// Las variables de entorno. Los errores no dicen el valor: puede ser secreto.
fn read_env(source: Option<&Value>, env: &mut BTreeMap<String, String>, errors: &mut Vec<String>) {
    let vars = match source {
        None | Some(Value::Null) => return,
        Some(Value::Object(vars)) => vars,
        Some(_) => {
            return errors.push("«entorno» tiene que ser un objeto con las variables".into());
        }
    };
    for (key, value) in vars {
        let text = match value {
            Value::String(text) if !text.contains('\0') => text.clone(),
            Value::Number(_) | Value::Bool(_) => value.to_string(),
            Value::Null => {
                env.remove(key);
                continue;
            }
            _ => {
                errors.push(format!("la variable «{key}» de «entorno» tiene que ser un texto, un número o un booleano"));
                continue;
            }
        };
        if key.is_empty() || key.contains(['=', '\0']) {
            errors.push(format!(
                "«{}» no vale como nombre de variable",
                key.escape_debug()
            ));
            continue;
        }
        env.insert(key.clone(), text);
    }
}

/// Mejor aquí que cuando la instancia no arranque.
fn missing_features(args: &Args, errors: &mut Vec<String>) {
    let needs = [
        (
            "http",
            args.admin_listen.is_some() || args.http_listen.is_some(),
            cfg!(feature = "http"),
        ),
        ("disenador", args.designer, cfg!(feature = "disenador")),
        ("panel", args.panel_users.is_some(), cfg!(feature = "panel")),
    ];
    for (feature, needed, compiled) in needs {
        if needed && !compiled {
            errors.push(format!(
                "necesita ferrored compilado con la feature «{feature}»"
            ));
        }
    }
}

/// Dónde escucha y cómo se cuenta en la tabla. Los puertos que abren los propios
/// nodos (`tcp in`…) no se miran.
fn addresses(args: &Args, flows: &Path) -> (Vec<SocketAddr>, String) {
    let mut listens = Vec::new();
    let mut texts = Vec::new();
    if let Some(admin) = args.admin_listen {
        let what = if args.editor.is_some() {
            "editor"
        } else if args.designer {
            "diseñador"
        } else {
            "API"
        };
        listens.push(admin);
        texts.push(format!("{what} http://{admin}/"));
    }
    let http = match args.http_listen {
        None if args.admin_listen.is_none() && uses_server(flows) => {
            Some(SocketAddr::from(([0, 0, 0, 0], 1880)))
        }
        listen => listen.filter(|listen| Some(*listen) != args.admin_listen),
    };
    if let Some(http) = http {
        listens.push(http);
        texts.push(format!("http://{http}/"));
    }
    if texts.is_empty() {
        texts.push("—".into());
    }
    (listens, texts.join(", "))
}

/// Si los flujos tienen algún nodo que abra el servidor HTTP.
fn uses_server(flows: &Path) -> bool {
    let nodes = std::fs::read(flows)
        .ok()
        .and_then(|text| serde_json::from_slice::<Value>(&text).ok());
    nodes
        .as_ref()
        .and_then(Value::as_array)
        .is_some_and(|nodes| {
            nodes.iter().any(|node| {
                node.get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| SERVED.contains(&kind))
            })
        })
}

/// Lo que no pueden compartir dos instancias. Devuelve los avisos.
fn compare(all: &[Checked], errors: &mut Vec<String>) -> Vec<String> {
    let mut warnings = Vec::new();
    for (i, one) in all.iter().enumerate() {
        if let [admin, http] = one.listens[..]
            && overlap(admin, http)
        {
            errors.push(format!(
                "«{}»: «admin» y «http» usan el mismo puerto, {}",
                one.instance.name,
                http.port()
            ));
        }
        if one.context.as_deref().map(real) == Some(real(&one.instance.flows)) {
            errors.push(format!(
                "«{}»: «contexto» y «flujos» son el mismo fichero",
                one.instance.name
            ));
        }
        for other in &all[i + 1..] {
            let pair = format!("«{}» y «{}»", one.instance.name, other.instance.name);
            for a in &one.listens {
                if other.listens.iter().any(|b| overlap(*a, *b)) {
                    errors.push(format!("{pair} usan el mismo puerto, {}", a.port()));
                }
            }
            let files = |checked: &Checked| -> HashSet<PathBuf> {
                [Some(&checked.instance.flows), checked.context.as_ref()]
                    .into_iter()
                    .flatten()
                    .map(|file| real(file))
                    .collect()
            };
            for shared in files(one).intersection(&files(other)) {
                errors.push(format!(
                    "{pair} usan el mismo fichero, {}, y se pisarían",
                    shared.display()
                ));
            }
            if let (Some(a), Some(b)) = (&one.fs, &other.fs) {
                let (a, b) = (real(a), real(b));
                if a.starts_with(&b) || b.starts_with(&a) {
                    warnings.push(format!(
                        "{pair} comparten la carpeta de «function-fs»: {} y {}",
                        a.display(),
                        b.display()
                    ));
                }
            }
        }
    }
    warnings
}

/// Si dos direcciones no pueden estar abiertas a la vez. El puerto 0 es uno
/// cualquiera que esté libre.
fn overlap(a: SocketAddr, b: SocketAddr) -> bool {
    let covers = |any: SocketAddr, other: SocketAddr| {
        any.ip().is_unspecified() && (any.is_ipv6() || other.is_ipv4())
    };
    a.port() == b.port() && a.port() != 0 && (a.ip() == b.ip() || covers(a, b) || covers(b, a))
}

/// La ruta sin `.` ni `..`, que puede no existir todavía.
fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if out.file_name().is_some() => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// La ruta de verdad, sin enlaces; de un fichero que aún no existe, la de su
/// carpeta.
fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| {
        match (path.parent().map(Path::canonicalize), path.file_name()) {
            (Some(Ok(folder)), Some(name)) => folder.join(name),
            _ => path.to_path_buf(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Una carpeta con unos flujos vacíos, `a.json` y `b.json`, y otros con un `http in`.
    fn folder(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ferrored-instancias-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(dir.join("cola/a")).unwrap();
        for name in ["a.json", "b.json"] {
            std::fs::write(dir.join(name), "[]").unwrap();
        }
        for name in ["web1.json", "web2.json"] {
            std::fs::write(dir.join(name), r#"[{"id":"h","type":"http in"}]"#).unwrap();
        }
        dir.canonicalize().unwrap()
    }

    fn errors(json: Value, dir: &Path) -> String {
        check(&json, dir)
            .err()
            .expect("tenía que fallar")
            .join("\n")
    }

    #[test]
    fn options_become_arguments_with_absolute_paths() {
        let dir = folder("argumentos");
        let json = json!({
            "comunes": {"hilos": 2, "memoria-function": "64", "entorno": {"ZONA": "norte", "CLAVE": "comun"}},
            "instancias": [
                {"nombre": "uno", "flujos": "a.json", "contexto": "./cola/../uno.ctx", "carpeta": "cola", "hilos": null,
                 "entorno": {"CLAVE": "s3creta", "N": 3}},
                {"nombre": "no", "flujos": "a.json", "activa": false}
            ]
        });
        let (all, warnings) = check(&json, &dir).unwrap();
        assert!(warnings.is_empty());
        let [one] = &all[..] else {
            panic!("solo una activa")
        };
        let at = |name: &str| dir.join(name).to_str().unwrap().to_string();
        assert_eq!(
            one.args,
            [
                "--parar-con-entrada",
                "--contexto",
                &at("uno.ctx"),
                "--memoria-function",
                "64",
                &at("a.json")
            ]
        );
        assert_eq!(one.folder, dir.join("cola"));
        let env: Vec<_> = one
            .env
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(env, [("CLAVE", "s3creta"), ("N", "3"), ("ZONA", "norte")]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn all_the_errors_come_together_and_without_secrets() {
        let dir = folder("errores");
        let found = errors(
            json!({
                "otra": 1,
                "comunes": {"contexto": "c.ctx", "hlios": 2},
                "instancias": [
                    {"nombre": "a", "flujos": "a.json", "contexto": "x.ctx", "colores": true},
                    {"nombre": "a", "flujos": "b.json", "hilos": 0},
                    {"flujos": "b.json"},
                    {"nombre": "c"},
                    {"nombre": "d", "flujos": "b.json", "entorno": {"CLAVE": ["s3creta"], "A=B": "s3creta"}},
                    {"nombre": "e", "flujos": "no.json"},
                    {"nombre": "f", "flujos": "a.json", "function-fs": "no", "carpeta": "a.json", "hilos": true},
                    7
                ]
            }),
            &dir,
        );
        for expected in [
            "no se conoce «otra»",
            "comunes: «contexto» tiene que ser distinto",
            "comunes: opción desconocida «hlios»",
            "«a»: opción desconocida «colores»",
            "«a»: hay otra instancia con ese nombre",
            "«a»: número de hilos no válido para --hilos: «0»",
            "instancia 3: falta «nombre»",
            "«c»: falta «flujos»",
            "«d»: la variable «CLAVE»",
            "«d»: «A=B» no vale",
            "«e»: no existe",
            "«f»: «function-fs»: no existe",
            "«f»: «carpeta»",
            "«f»: «hilos» tiene que ser un número",
            "la instancia 8 tiene que ser un objeto",
        ] {
            assert!(found.contains(expected), "falta {expected:?} en:\n{found}");
        }
        assert!(!found.contains("s3creta"));
        assert!(errors(json!({"instancias": []}), &dir).contains("falta «instancias»"));
        assert!(
            errors(
                json!({"instancias": [{"nombre": "a", "flujos": "a.json", "activa": false}]}),
                &dir
            )
            .contains("ninguna instancia activa")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn two_instances_cannot_share_files() {
        let dir = folder("ficheros");
        let pair = |a: Value, b: Value| json!({"instancias": [a, b]});
        let found = errors(
            pair(
                json!({"nombre": "a", "flujos": "a.json"}),
                json!({"nombre": "b", "flujos": "./cola/../a.json"}),
            ),
            &dir,
        );
        assert!(found.contains("«a» y «b» usan el mismo fichero"), "{found}");
        // También un contexto que aún no existe.
        let found = errors(
            pair(
                json!({"nombre": "a", "flujos": "a.json", "contexto": "c"}),
                json!({"nombre": "b", "flujos": "b.json", "contexto": "c"}),
            ),
            &dir,
        );
        assert!(found.contains("mismo fichero"), "{found}");
        #[cfg(unix)]
        {
            let (_, warnings) = check(
                &pair(
                    json!({"nombre": "a", "flujos": "a.json", "function-fs": "cola"}),
                    json!({"nombre": "b", "flujos": "b.json", "function-fs": "cola/a"}),
                ),
                &dir,
            )
            .unwrap();
            assert!(
                warnings[0].contains("«a» y «b» comparten la carpeta"),
                "{warnings:?}"
            );
            std::os::unix::fs::symlink(dir.join("a.json"), dir.join("enlace.json")).unwrap();
            let found = errors(
                pair(
                    json!({"nombre": "a", "flujos": "a.json"}),
                    json!({"nombre": "b", "flujos": "enlace.json"}),
                ),
                &dir,
            );
            assert!(found.contains("mismo fichero"), "{found}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn overlapping_addresses() {
        let overlap = |a: &str, b: &str| super::overlap(a.parse().unwrap(), b.parse().unwrap());
        for (a, b) in [
            ("0.0.0.0:80", "127.0.0.1:80"),
            ("127.0.0.1:80", "127.0.0.1:80"),
            ("[::]:80", "127.0.0.1:80"),
            ("[::1]:80", "[::]:80"),
        ] {
            assert!(overlap(a, b) && overlap(b, a), "{a} {b}");
        }
        for (a, b) in [
            ("0.0.0.0:80", "0.0.0.0:81"),
            ("127.0.0.1:80", "127.0.0.2:80"),
            ("0.0.0.0:80", "[::1]:80"),
            ("0.0.0.0:0", "0.0.0.0:0"),
        ] {
            assert!(!overlap(a, b) && !overlap(b, a), "{a} {b}");
        }
    }

    #[test]
    #[cfg(feature = "disenador")]
    fn repeated_ports_also_by_default() {
        let dir = folder("puertos");
        let run = |a: Value, b: Value| {
            check(&json!({"instancias": [a, b]}), &dir)
                .map(|_| ())
                .map_err(|e| e.join("\n"))
        };
        let one = |name: &str, flows: &str, extra: Value| {
            let mut item = json!({"nombre": name, "flujos": flows});
            item.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            item
        };
        for (a, b) in [
            (
                one("a", "a.json", json!({"disenador": true})),
                one("b", "b.json", json!({"admin": 1880})),
            ),
            (
                one("a", "web1.json", json!({})),
                one("b", "web2.json", json!({})),
            ),
            (
                one(
                    "a",
                    "a.json",
                    json!({"http": "127.0.0.1:1900", "admin": "127.0.0.1:1901"}),
                ),
                one("b", "b.json", json!({"http": "0.0.0.0:1900"})),
            ),
        ] {
            let error = run(a, b).unwrap_err();
            assert!(error.contains("«a» y «b» usan el mismo puerto"), "{error}");
        }
        let error = run(
            one(
                "a",
                "a.json",
                json!({"admin": "127.0.0.1:1900", "http": 1900}),
            ),
            one("b", "b.json", json!({})),
        )
        .unwrap_err();
        assert!(error.contains("«a»: «admin» y «http»"), "{error}");
        // Sin nodos que lo usen, el puerto por defecto no se abre.
        run(
            one("a", "web1.json", json!({})),
            one("b", "b.json", json!({})),
        )
        .unwrap();
        run(
            one("a", "a.json", json!({"admin": 1881, "http": 1881})),
            one("b", "b.json", json!({"admin": 1882})),
        )
        .unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
