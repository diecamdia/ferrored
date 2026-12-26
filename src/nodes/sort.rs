//! `sort`: ordena un array guardado en una propiedad del mensaje o los
//! mensajes de una secuencia (con `msg.parts`), como el nodo del núcleo de
//! Node-RED. La clave de orden es el propio elemento, una propiedad de cada
//! mensaje o una expresión JSONata, y se compara como texto o como número.

use std::cmp::Ordering;
use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::Deserialize;

use crate::context::Scopes;
use crate::flow::NodeConfig;
use crate::jsonata::Expr;
use crate::lenient;
use crate::msg::{Msg, parse_path};
use crate::runtime::{Node, NodeContext};
use crate::value::{to_js_string, to_number};
use crate::variant::Variant;

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    order: String,
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    as_num: Option<bool>,
    #[serde(default)]
    target: String,
    #[serde(default, rename = "targetType")]
    target_type: String,
    #[serde(default, rename = "msgKey")]
    msg_key: String,
    #[serde(default, rename = "msgKeyType")]
    msg_key_type: String,
    #[serde(default, rename = "seqKey")]
    seq_key: String,
    #[serde(default, rename = "seqKeyType")]
    seq_key_type: String,
}

/// Qué se ordena y por qué clave.
enum Target {
    /// Un array del mensaje: por sus elementos o por una expresión que se
    /// evalúa con cada uno.
    Property { path: String, key: Option<Expr> },
    /// Una secuencia de mensajes.
    Sequence(SequenceKey),
}

/// La clave de orden de los mensajes de una secuencia.
enum SequenceKey {
    Property(String),
    Jsonata(Expr),
}

struct Sort {
    target: Target,
    descending: bool,
    as_num: bool,
    /// Los mensajes de las secuencias incompletas, por `msg.parts.id`.
    pending: HashMap<String, Group>,
}

/// Una secuencia que todavía no está completa.
#[derive(Default)]
struct Group {
    /// El último `msg.parts.count` recibido.
    count: Option<Variant>,
    msgs: Vec<Msg>,
}

/// Construye el nodo `sort` a partir de su configuración de flows.json.
pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let descending = match c.order.as_str() {
        "" | "ascending" => false,
        "descending" => true,
        other => bail!("orden no soportado todavía: «{other}»"),
    };
    let target = match c.target_type.as_str() {
        "msg" => {
            let path = or_payload(c.target);
            parse_path(&path).context("propiedad que se ordena")?;
            let key = match c.msg_key_type.as_str() {
                "" | "elem" => None,
                "jsonata" => Some(Expr::compile(&c.msg_key).context("clave de orden")?),
                other => bail!("tipo de clave no soportado todavía: «{other}»"),
            };
            Target::Property { path, key }
        }
        // Sin tipo, Node-RED ordena secuencias.
        "" | "seq" => Target::Sequence(match c.seq_key_type.as_str() {
            "" | "msg" => {
                let path = or_payload(c.seq_key);
                parse_path(&path).context("propiedad con la clave de orden")?;
                SequenceKey::Property(path)
            }
            "jsonata" => SequenceKey::Jsonata(Expr::compile(&c.seq_key).context("clave de orden")?),
            other => bail!("tipo de clave no soportado todavía: «{other}»"),
        }),
        other => bail!("no se puede ordenar «{other}»: tipo no soportado todavía"),
    };
    Ok(Box::new(Sort {
        target,
        descending,
        as_num: c.as_num.unwrap_or(false),
        pending: HashMap::new(),
    }))
}

fn or_payload(path: String) -> String {
    if path.is_empty() {
        "payload".to_string()
    } else {
        path
    }
}

/// Una clave de orden, preparada para compararla como `<` y `>` en JavaScript.
struct Key {
    /// El texto, si la clave no es un número, un booleano ni nula.
    text: Option<String>,
    /// La clave como número (NaN si no lo es).
    number: f64,
}

impl Key {
    /// `None` es `undefined`: no se puede comparar con nada.
    fn new(value: Option<&Variant>, as_num: bool) -> Self {
        let plain = |number| Key { text: None, number };
        let text = match value {
            None => return plain(f64::NAN),
            // Al revés que en `to_number`, aquí el nulo es un valor de verdad.
            Some(Variant::Null) => return plain(0.0),
            Some(value @ (Variant::Bool(_) | Variant::Number(_))) => {
                return plain(to_number(value));
            }
            Some(value) => js_string(value),
        };
        let number = to_number(&Variant::String(text.clone()));
        Key {
            text: (!as_num).then_some(text),
            number,
        }
    }

    /// Dos textos se comparan por sus unidades UTF-16; lo demás, como números.
    /// Lo que no se puede comparar cuenta como igual.
    fn compare(&self, other: &Key) -> Ordering {
        match (&self.text, &other.text) {
            (Some(a), Some(b)) => a.encode_utf16().cmp(b.encode_utf16()),
            _ => self
                .number
                .partial_cmp(&other.number)
                .unwrap_or(Ordering::Equal),
        }
    }
}

/// `String(x)` de JavaScript.
fn js_string(value: &Variant) -> String {
    match value {
        Variant::Null => String::new(),
        Variant::Object(_) => "[object Object]".to_string(),
        Variant::Array(items) => items.iter().map(js_string).collect::<Vec<_>>().join(","),
        other => to_js_string(other),
    }
}

/// Ordena por mezcla, sin mover los elementos con la misma clave; la usan
/// `sort` y el modo «reduce» de `join`. No sirve `slice::sort_by`: comparar
/// como JavaScript no da siempre un orden total («b» no es ni mayor ni menor
/// que 1, por ejemplo) y entonces puede provocar un `panic`.
pub(super) fn sorted<K, T>(
    items: Vec<(K, T)>,
    descending: bool,
    compare: impl Fn(&K, &K) -> Ordering,
) -> Vec<T> {
    let after = |a: &K, b: &K| {
        compare(a, b)
            == if descending {
                Ordering::Less
            } else {
                Ordering::Greater
            }
    };
    let mut runs: Vec<Vec<(K, T)>> = items.into_iter().map(|item| vec![item]).collect();
    while runs.len() > 1 {
        let mut merged = Vec::with_capacity(runs.len().div_ceil(2));
        let mut pairs = runs.into_iter();
        while let Some(left) = pairs.next() {
            let Some(right) = pairs.next() else {
                merged.push(left);
                break;
            };
            let mut out = Vec::with_capacity(left.len() + right.len());
            let mut left = left.into_iter().peekable();
            let mut right = right.into_iter().peekable();
            while let (Some(a), Some(b)) = (left.peek(), right.peek()) {
                let next = if after(&a.0, &b.0) {
                    right.next()
                } else {
                    left.next()
                };
                out.extend(next);
            }
            out.extend(left);
            out.extend(right);
            merged.push(out);
        }
        runs = merged;
    }
    runs.into_iter().flatten().map(|(_, value)| value).collect()
}

impl Sort {
    /// Ordena el array de la propiedad. `None` si no hay ningún array: el
    /// mensaje se descarta, como en Node-RED.
    fn sort_property(
        &self,
        mut msg: Msg,
        path: &str,
        key: Option<&Expr>,
        scopes: &Scopes,
    ) -> Result<Option<Msg>> {
        let Some(items) = msg.get(path).and_then(Variant::as_array) else {
            return Ok(None);
        };
        let items = items
            .iter()
            .map(|item| {
                let key = match key {
                    None => Key::new(Some(item), self.as_num),
                    Some(expr) => self.evaluated(expr, item, scopes)?,
                };
                Ok((key, item.clone()))
            })
            .collect::<Result<Vec<_>>>()?;
        msg.set(path, sorted(items, self.descending, Key::compare))?;
        Ok(Some(msg))
    }

    fn evaluated(&self, expr: &Expr, input: &Variant, scopes: &Scopes) -> Result<Key> {
        let value = expr.eval(&input.to_json(), &[], scopes)?;
        Ok(Key::new(value.map(Variant::from).as_ref(), self.as_num))
    }

    /// Guarda un mensaje de una secuencia; con el último, los devuelve todos
    /// en orden. Los que no son parte de una secuencia se descartan.
    fn sort_sequence(&mut self, msg: Msg, scopes: &Scopes) -> Result<Vec<Msg>> {
        let Some(Variant::Object(parts)) = msg.get("parts") else {
            return Ok(Vec::new());
        };
        let (Some(id), true) = (parts.get("id"), parts.contains_key("index")) else {
            return Ok(Vec::new());
        };
        let id = js_string(id);
        let count = parts.get("count").cloned();
        let group = self.pending.entry(id.clone()).or_default();
        if count.is_some() {
            group.count = count;
        }
        group.msgs.push(msg);
        let expected = group.count.as_ref().and_then(Variant::as_f64);
        if expected != Some(group.msgs.len() as f64) {
            return Ok(Vec::new());
        }
        let msgs = self.pending.remove(&id).unwrap_or_default().msgs;
        let Target::Sequence(key) = &self.target else {
            return Ok(Vec::new());
        };
        let items = msgs
            .into_iter()
            .map(|msg| {
                let key = match key {
                    SequenceKey::Property(path) => Key::new(msg.get(path), self.as_num),
                    SequenceKey::Jsonata(expr) => {
                        self.evaluated(expr, &Variant::Object(msg.as_object().clone()), scopes)?
                    }
                };
                Ok((key, msg))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut msgs = sorted(items, self.descending, Key::compare);
        for (i, msg) in msgs.iter_mut().enumerate() {
            msg.set("parts.index", i)?;
        }
        Ok(msgs)
    }
}

#[async_trait]
impl Node for Sort {
    async fn on_msg(&mut self, msg: Msg, ctx: &NodeContext) -> Result<()> {
        let out = match &self.target {
            Target::Property { path, key } => self
                .sort_property(msg, path, key.as_ref(), ctx.scopes())?
                .into_iter()
                .collect(),
            Target::Sequence(_) => self.sort_sequence(msg, ctx.scopes())?,
        };
        for msg in out {
            ctx.send(msg).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant;

    fn order(items: Variant, as_num: bool) -> Variant {
        let items = items.as_array().unwrap();
        let keyed = items
            .iter()
            .map(|item| (Key::new(Some(item), as_num), item.clone()))
            .collect();
        Variant::Array(sorted(keyed, false, Key::compare))
    }

    #[test]
    fn compares_like_javascript() {
        assert_eq!(
            order(variant!(["10", "9", "a", "B"]), false),
            variant!(["10", "9", "B", "a"])
        );
        assert_eq!(order(variant!(["10", "9"]), true), variant!(["9", "10"]));
        assert_eq!(
            order(variant!([10, "9", null, true]), false),
            variant!([null, true, "9", 10])
        );
        assert_eq!(
            order(variant!([[2, 1], [10]]), false),
            variant!([[10], [2, 1]])
        );
        // En UTF-16 un emoji va antes que U+FF5E.
        assert_eq!(order(variant!(["～", "😀"]), false), variant!(["😀", "～"]));
    }

    #[test]
    fn inconsistent_keys_do_not_panic() {
        // «b» no es comparable con los números, así que el orden no es total.
        let items: Vec<Variant> = (0..5000)
            .map(|_| match fastrand::u32(0..4) {
                0 => Variant::from("b"),
                1 => Variant::from(fastrand::u32(..).to_string()),
                2 => Variant::Null,
                _ => Variant::from(fastrand::u32(..)),
            })
            .collect();
        let out = order(Variant::Array(items), false);
        assert_eq!(out.as_array().unwrap().len(), 5000);
    }
}
