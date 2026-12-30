//! El mensaje que viaja por los cables: un objeto, como el `msg` de Node-RED.

use std::fmt::{self, Display};

use anyhow::{Result, anyhow, bail};

use crate::variant::{Object, Variant, write_object};

#[derive(Debug, Clone, PartialEq)]
pub struct Msg(Object);

impl Default for Msg {
    fn default() -> Self {
        Self::new()
    }
}

impl Msg {
    /// Mensaje vacío con un `_msgid` nuevo.
    pub fn new() -> Self {
        Self::from_object(Object::new())
    }

    pub fn with_payload(payload: impl Into<Variant>) -> Self {
        let mut msg = Self::new();
        msg.0.insert("payload".into(), payload.into());
        msg
    }

    /// Mensaje a partir de un objeto ya construido; si no trae `_msgid`, se le asigna uno.
    pub fn from_object(mut map: Object) -> Self {
        if !map.contains_key("_msgid") {
            let id = format!("{:016x}", fastrand::u64(..));
            map.insert("_msgid".into(), Variant::String(id));
        }
        Msg(map)
    }

    pub fn as_object(&self) -> &Object {
        &self.0
    }

    pub fn into_object(self) -> Object {
        self.0
    }

    /// Lee una propiedad por ruta (`payload`, `payload.a.b`, `payload.items[0]`).
    /// Como en Node-RED, un `msg.` inicial sobra: `msg.payload` es `payload`.
    pub fn get(&self, path: &str) -> Option<&Variant> {
        get_path(&self.0, without_msg(path))
    }

    /// Escribe una propiedad, creando los objetos y arrays intermedios que falten.
    pub fn set(&mut self, path: &str, value: impl Into<Variant>) -> Result<()> {
        set_path(&mut self.0, without_msg(path), value.into())
    }

    /// Borra una propiedad y devuelve su valor, si existía.
    pub fn remove(&mut self, path: &str) -> Option<Variant> {
        remove_path(&mut self.0, without_msg(path))
    }
}

impl Display for Msg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_object(f, &self.0)
    }
}

/// Quita un solo `msg.` del principio, como `getMessageProperty` y
/// `setMessageProperty` de Node-RED.
fn without_msg(path: &str) -> &str {
    path.strip_prefix("msg.").unwrap_or(path)
}

// Las mismas rutas sirven para los mensajes y para los almacenes de contexto.

pub(crate) fn get_path<'a>(map: &'a Object, path: &str) -> Option<&'a Variant> {
    let (root, rest) = parse_path(path).ok()?;
    let mut cur = map.get(&root)?;
    for seg in &rest {
        cur = match seg {
            Seg::Key(k) => cur.as_object()?.get(k)?,
            Seg::Index(i) => cur.as_array()?.get(*i)?,
        };
    }
    Some(cur)
}

pub(crate) fn set_path(map: &mut Object, path: &str, value: Variant) -> Result<()> {
    let (root, rest) = parse_path(path)?;
    let mut cur = map.entry(root).or_insert(Variant::Null);
    for seg in &rest {
        if cur.is_null() {
            *cur = match seg {
                Seg::Key(_) => Variant::Object(Object::new()),
                Seg::Index(_) => Variant::Array(Vec::new()),
            };
        }
        cur = match seg {
            Seg::Key(k) => cur
                .as_object_mut()
                .ok_or_else(|| anyhow!("no se puede escribir «{path}»: «{k}» cuelga de algo que no es un objeto"))?
                .entry(k.clone())
                .or_insert(Variant::Null),
            Seg::Index(i) => {
                let arr = cur
                    .as_array_mut()
                    .ok_or_else(|| anyhow!("no se puede escribir «{path}»: [{i}] cuelga de algo que no es un array"))?;
                if arr.len() <= *i {
                    arr.resize(*i + 1, Variant::Null);
                }
                &mut arr[*i]
            }
        };
    }
    *cur = value;
    Ok(())
}

pub(crate) fn remove_path(map: &mut Object, path: &str) -> Option<Variant> {
    let (root, mut rest) = parse_path(path).ok()?;
    let Some(last) = rest.pop() else {
        return map.shift_remove(&root);
    };
    let mut cur = map.get_mut(&root)?;
    for seg in &rest {
        cur = match seg {
            Seg::Key(k) => cur.as_object_mut()?.get_mut(k)?,
            Seg::Index(i) => cur.as_array_mut()?.get_mut(*i)?,
        };
    }
    match last {
        Seg::Key(k) => cur.as_object_mut()?.shift_remove(&k),
        Seg::Index(i) => {
            let arr = cur.as_array_mut()?;
            (i < arr.len()).then(|| arr.remove(i))
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Seg {
    Key(String),
    Index(usize),
}

/// Trocea una ruta en su clave raíz y el resto de segmentos.
///
/// Admite `a.b`, `a[0]` y `a["clave con espacios"]`. No admite todavía las
/// referencias cruzadas de Node-RED (`a[msg.b]`).
pub fn parse_path(path: &str) -> Result<(String, Vec<Seg>)> {
    let mut segs = Vec::new();
    let mut rest = path;
    let mut want_key = true;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('.') {
            if want_key {
                bail!("ruta de propiedad no válida «{path}»: punto inesperado");
            }
            want_key = true;
            rest = after;
        } else if let Some(after) = rest.strip_prefix('[') {
            if want_key {
                bail!("ruta de propiedad no válida «{path}»: corchete inesperado");
            }
            let end = after
                .find(']')
                .ok_or_else(|| anyhow!("ruta de propiedad no válida «{path}»: falta «]»"))?;
            let inner = &after[..end];
            segs.push(match unquote(inner) {
                Some(key) => Seg::Key(key.to_string()),
                None => Seg::Index(inner.trim().parse().map_err(|_| {
                    anyhow!("ruta de propiedad no válida «{path}»: índice «{inner}»")
                })?),
            });
            rest = &after[end + 1..];
        } else {
            if !want_key {
                bail!("ruta de propiedad no válida «{path}»: falta un punto tras «]»");
            }
            let end = rest.find(['.', '[']).unwrap_or(rest.len());
            segs.push(Seg::Key(rest[..end].to_string()));
            rest = &rest[end..];
            want_key = false;
        }
    }
    if want_key {
        bail!("ruta de propiedad no válida «{path}»: vacía o incompleta");
    }
    let mut segs = segs.into_iter();
    let Some(Seg::Key(root)) = segs.next() else {
        bail!("ruta de propiedad no válida «{path}»");
    };
    Ok((root, segs.collect()))
}

fn unquote(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    let quoted = b.len() >= 2 && (b[0] == b'"' || b[0] == b'\'') && b[b.len() - 1] == b[0];
    quoted.then(|| &s[1..s.len() - 1])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant;

    #[test]
    fn ignores_a_leading_msg() {
        let mut msg = Msg::with_payload(1);
        msg.set("msg.error.text", "a").unwrap();
        assert_eq!(msg.get("error.text"), Some(&variant!("a")));
        assert_eq!(msg.get("msg.payload"), Some(&variant!(1)));
        assert_eq!(msg.remove("msg.payload"), Some(variant!(1)));
        assert_eq!(msg.get("payload"), None);
        // Solo el primero, y solo con el punto.
        msg.set("msg", variant!({"n": 2})).unwrap();
        assert_eq!(msg.get("msg.msg.n"), Some(&variant!(2)));
        assert_eq!(msg.get("msg"), Some(&variant!({"n": 2})));
    }

    #[test]
    fn parses_paths() {
        assert_eq!(parse_path("payload").unwrap(), ("payload".into(), vec![]));
        assert_eq!(
            parse_path("a.b[2]['c d'].e").unwrap(),
            (
                "a".into(),
                vec![
                    Seg::Key("b".into()),
                    Seg::Index(2),
                    Seg::Key("c d".into()),
                    Seg::Key("e".into())
                ]
            )
        );
        for bad in ["", ".a", "a.", "a..b", "[0]", "a.[0]", "a[0]b", "a[x]", "a[0"] {
            assert!(parse_path(bad).is_err(), "debería fallar: {bad:?}");
        }
    }

    #[test]
    fn get_set_remove() {
        let mut msg = Msg::with_payload(variant!({"a": {"b": [10, 20]}}));
        assert_eq!(msg.get("payload.a.b[1]"), Some(&variant!(20)));
        assert_eq!(msg.get("payload.a.x"), None);

        msg.set("payload.a.c.d", variant!("nuevo")).unwrap();
        msg.set("lista[2]", variant!(true)).unwrap();
        assert_eq!(msg.get("payload.a.c"), Some(&variant!({"d": "nuevo"})));
        assert_eq!(msg.get("lista"), Some(&variant!([null, null, true])));

        // No se pisa un valor primitivo para colgarle hijos.
        msg.set("topic", variant!("t")).unwrap();
        assert!(msg.set("topic.sub", variant!(1)).is_err());

        assert_eq!(msg.remove("payload.a.b[0]"), Some(variant!(10)));
        assert_eq!(msg.get("payload.a.b"), Some(&variant!([20])));
        assert_eq!(msg.remove("topic"), Some(variant!("t")));
        assert_eq!(msg.remove("topic"), None);
    }
}
