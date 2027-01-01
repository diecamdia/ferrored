//! Los flujos tal como los guarda y los lee el editor: revisión, credenciales
//! y fichero.
//!
//! Node-RED guarda las credenciales aparte (`flows_cred.json`, cifrado) y no
//! las devuelve nunca al editor. ferrored las lee dentro de cada nodo de
//! flows.json (`"credentials": {...}`), así que aquí se quitan al enviar los
//! flujos al editor y se vuelven a poner al recibirlos.
//!
//! En una pestaña o un grupo, `credentials` tiene los valores de sus variables
//! de tipo `cred`, con el nombre que les haya puesto el usuario: ahí todo es
//! secreto, y lo que ya no corresponde a ninguna variable se borra.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::{Context as _, Result};
use serde_json::{Map, Value};

/// Lo que el editor manda en lugar de una contraseña que no ha cambiado.
const UNCHANGED_PASSWORD: &str = "__PWRD__";

/// Un resumen de los flujos que cambia con cualquier cambio en ellos: la
/// «revisión» con la que el editor detecta que otro ha desplegado antes.
pub fn revision(flows: &[Value]) -> String {
    // FNV-1a de 64 bits sobre el JSON; no hace falta nada criptográfico.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in Value::Array(flows.to_vec()).to_string().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Los flujos sin credenciales, para enviarlos al editor.
pub fn without_credentials(flows: &[Value]) -> Vec<Value> {
    let mut flows = flows.to_vec();
    for map in flows.iter_mut().filter_map(Value::as_object_mut) {
        map.remove("credentials");
        take_inline_credentials(map);
    }
    flows
}

/// Si las credenciales de un nodo son los valores de sus variables `cred`.
fn holds_variables(node: &Map<String, Value>) -> bool {
    let kind = node.get("type").and_then(Value::as_str).unwrap_or_default();
    matches!(kind, "tab" | "group" | "subflow" | "global-config") || kind.starts_with("subflow:")
}

/// Las variables `cred` que declara un nodo.
fn credential_variables(node: &mut Map<String, Value>) -> impl Iterator<Item = &mut Map<String, Value>> {
    let list = match holds_variables(node) {
        true => node.get_mut("env").and_then(Value::as_array_mut),
        false => None,
    };
    list.into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
        .filter(|var| var.get("type").and_then(Value::as_str) == Some("cred"))
}

/// Quita, y devuelve, los valores de variables `cred` escritos a mano en `env`
/// en vez de en `credentials`: tampoco pueden salir de aquí.
fn take_inline_credentials(node: &mut Map<String, Value>) -> Map<String, Value> {
    let mut found = Map::new();
    for var in credential_variables(node) {
        let value = var.remove("value").filter(|v| !is_blank(v));
        if let Some((name, value)) = var.get("name").and_then(Value::as_str).zip(value) {
            found.insert(name.to_string(), value);
        }
    }
    found
}

fn is_blank(value: &Value) -> bool {
    value.is_null() || value.as_str().is_some_and(|text| text.trim().is_empty())
}

/// Pone en los flujos que llegan del editor las credenciales que ya había:
/// el editor solo manda las que han cambiado, y en lugar de una contraseña
/// sin cambios manda `__PWRD__`.
pub fn merge_credentials(new: &mut [Value], old: &[Value]) {
    let mut old: HashMap<String, Map<String, Value>> = old
        .iter()
        .filter_map(|node| Some((node.get("id")?.as_str()?.to_string(), saved_credentials(node))))
        .collect();
    for node in new.iter_mut() {
        let Some(map) = node.as_object_mut() else {
            continue;
        };
        let previous = map.get("id").and_then(Value::as_str).and_then(|id| old.remove(id));
        let mut merged = previous.unwrap_or_default();
        let sent = map.remove("credentials");
        merged.extend(take_inline_credentials(map));
        if let Some(Value::Object(sent)) = sent {
            for (key, value) in sent {
                if key.starts_with("has_") || value.as_str() == Some(UNCHANGED_PASSWORD) {
                    continue;
                }
                merged.insert(key, value);
            }
        }
        if matches!(map.get("type").and_then(Value::as_str), Some("tab" | "group")) {
            let names: HashSet<String> = credential_variables(map)
                .filter_map(|var| Some(var.get("name")?.as_str()?.to_string()))
                .collect();
            merged.retain(|name, value| names.contains(name) && !is_blank(value));
        }
        if !merged.is_empty() {
            map.insert("credentials".to_string(), Value::Object(merged));
        }
    }
}

/// Todas las credenciales de un nodo tal como está guardado.
fn saved_credentials(node: &Value) -> Map<String, Value> {
    let Some(mut node) = node.as_object().cloned() else {
        return Map::new();
    };
    let mut all = take_inline_credentials(&mut node);
    if let Some(Value::Object(saved)) = node.remove("credentials") {
        all.extend(saved);
    }
    all
}

/// Las credenciales de un nodo como las ve el editor: `has_<campo>` dice si
/// hay valor y los campos secretos no se envían. `shown` dice de qué otros
/// campos se envía el valor. De una variable `cred`, nunca.
pub fn safe_credentials(flows: &[Value], id: &str, shown: impl Fn(&str) -> bool) -> Value {
    let node = flows
        .iter()
        .find(|node| node.get("id").and_then(Value::as_str) == Some(id));
    let all_secret = node.and_then(Value::as_object).is_some_and(holds_variables);
    let mut safe = Map::new();
    for (key, value) in node.map(saved_credentials).unwrap_or_default() {
        safe.insert(format!("has_{key}"), Value::Bool(!is_blank(&value)));
        if !all_secret && !is_secret(&key) && shown(&key) {
            safe.insert(key, value);
        }
    }
    Value::Object(safe)
}

/// Sin las definiciones de los nodos no se sabe qué campos son de tipo
/// contraseña: se toman por secretos los que lo parecen por el nombre.
fn is_secret(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    ["pass", "pwd", "secret", "token", "key"]
        .iter()
        .any(|w| key.contains(w))
}

/// Lee los flujos de un fichero; si no existe, no hay flujos.
pub fn load(path: &Path) -> Result<Vec<Value>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("no se pudo leer {}", path.display())),
    };
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(&text)
        .with_context(|| format!("{} debe ser un array JSON de nodos", path.display()))
}

/// Guarda los flujos con formato legible, sin dejar el fichero a medias si
/// algo falla: se escribe al lado y se renombra.
pub fn save(path: &Path, flows: &[Value]) -> Result<()> {
    let text = serde_json::to_string_pretty(flows)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    write_private(Path::new(&tmp), text.as_bytes(), path, has_credentials(flows))
        .with_context(|| format!("no se pudo escribir {}", Path::new(&tmp).display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("no se pudo guardar {}", path.display()))
}

/// Algún nodo lleva credenciales (que aquí van en claro).
fn has_credentials(flows: &[Value]) -> bool {
    flows.iter().any(|node| node.get("credentials").is_some())
}

/// Escribe `tmp` con los permisos que ya tuviera `path`; si `path` no existe y
/// hay credenciales, solo legible por su dueño (0600): las contraseñas van en
/// claro en el fichero y no deben quedar a la vista de otros usuarios.
fn write_private(tmp: &Path, data: &[u8], path: &Path, secret: bool) -> std::io::Result<()> {
    use std::io::Write as _;
    let _ = std::fs::remove_file(tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        let mode = match std::fs::metadata(path) {
            Ok(meta) => meta.permissions().mode() & 0o777,
            Err(_) if secret => 0o600,
            Err(_) => 0o644,
        };
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = (path, secret);
    let mut file = options.open(tmp)?;
    file.write_all(data)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn credentials_survive_the_editor() {
        let old = vec![
            json!({"id": "b", "type": "mqtt-broker", "credentials": {"user": "u", "password": "p"}}),
        ];
        let sent = without_credentials(&old);
        assert_eq!(sent, vec![json!({"id": "b", "type": "mqtt-broker"})]);

        // Sin tocar las credenciales, el editor no manda nada.
        let mut back = sent.clone();
        merge_credentials(&mut back, &old);
        assert_eq!(back, old);

        // Cambia el usuario y deja la contraseña.
        let mut back = vec![json!({"id": "b", "type": "mqtt-broker",
            "credentials": {"user": "v", "password": "__PWRD__", "has_password": true}})];
        merge_credentials(&mut back, &old);
        assert_eq!(
            back[0]["credentials"],
            json!({"user": "v", "password": "p"})
        );

        assert_eq!(
            safe_credentials(&old, "b", |_| true),
            json!({"has_user": true, "user": "u", "has_password": true})
        );
        assert_eq!(
            safe_credentials(&old, "b", |_| false),
            json!({"has_user": true, "has_password": true})
        );
        assert_eq!(safe_credentials(&old, "x", |_| true), json!({}));
    }

    #[cfg(unix)]
    #[test]
    fn new_file_with_credentials_is_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("ferrored-flows-perm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("flows.json");
        let _ = std::fs::remove_file(&path);
        let flows = vec![json!({"id": "b", "type": "mqtt-broker", "credentials": {"password": "p"}})];
        save(&path, &flows).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn revision_follows_changes() {
        let a = vec![json!({"id": "a"})];
        let b = vec![json!({"id": "b"})];
        assert_eq!(revision(&a), revision(&a.clone()));
        assert_ne!(revision(&a), revision(&b));
    }
}
