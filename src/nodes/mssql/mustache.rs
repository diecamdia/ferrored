//! Las plantillas `{{…}}` que node-red-contrib-mssql-plus aplica a la
//! consulta antes de enviarla: solo las variables (`{{payload.id}}`,
//! `{{{texto}}}`, `{{flow.x}}`, `{{global[file].y}}`, `{{env.HOST}}`), que es
//! lo que tiene sentido dentro de una sentencia SQL.
//!
//! Como en mustache.js, `{{x}}` escapa el texto para HTML y `{{{x}}}` o
//! `{{& x}}` lo dejan tal cual. Para pasar valores a SQL son mejores los
//! parámetros: la plantilla no protege de la inyección de SQL.

use anyhow::{Result, bail};

use crate::context::{ContextKey, Scope, Scopes};
use crate::msg::Msg;
use crate::value::to_js_string;
use crate::variant::Variant;

/// Si el texto tiene alguna etiqueta que sustituir.
pub fn has_tags(template: &str) -> bool {
    template.contains("{{")
}

pub fn render(template: &str, msg: &Msg, scopes: &Scopes) -> Result<String> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let (inner, raw, len) = if let Some(triple) = after.strip_prefix('{') {
            let Some(end) = triple.find("}}}") else {
                bail!("falta el cierre «}}}}}}» en la consulta")
            };
            (&triple[..end], true, end + 4)
        } else {
            let Some(end) = after.find("}}") else {
                bail!("falta el cierre «}}}}» en la consulta")
            };
            (&after[..end], false, end + 2)
        };
        let tag = inner.trim();
        let (name, raw) = match tag.chars().next() {
            Some('&') => (tag[1..].trim(), true),
            Some('!') => ("", raw),
            Some(c @ ('#' | '^' | '/' | '>' | '=')) => {
                bail!("las etiquetas «{{{{{c}…}}}}» de mustache no están soportadas en la consulta")
            }
            _ => (tag, raw),
        };
        if !(tag.starts_with('!') || name.is_empty()) {
            let text = stringify(&lookup(name, msg, scopes)?);
            if raw {
                out.push_str(&text)
            } else {
                escape_html(&text, &mut out)
            }
        }
        rest = &after[len..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Primero el mensaje; si no tiene la propiedad, `env.`, `flow.` y `global.`.
fn lookup(name: &str, msg: &Msg, scopes: &Scopes) -> Result<Variant> {
    if let Some(v) = msg.get(name) {
        return Ok(v.clone());
    }
    if let Some(var) = name.strip_prefix("env.") {
        return Ok(std::env::var(var).map_or(Variant::Null, Variant::String));
    }
    for (prefix, scope) in [("flow", Scope::Flow), ("global", Scope::Global)] {
        let Some(rest) = name.strip_prefix(prefix) else {
            continue;
        };
        let (store, path) = if let Some(path) = rest.strip_prefix('.') {
            (None, path)
        } else if let Some((store, path)) = rest.strip_prefix('[').and_then(|r| r.split_once("]."))
        {
            (Some(store.to_string()).filter(|s| !s.is_empty()), path)
        } else {
            continue;
        };
        let key = ContextKey {
            store,
            path: path.to_string(),
        };
        return Ok(key
            .context(scopes, scope)?
            .get(&key.path)
            .unwrap_or(Variant::Null));
    }
    Ok(Variant::Null)
}

/// Como `String(x)` en JavaScript, que es lo que hace mustache.js.
fn stringify(v: &Variant) -> String {
    match v {
        Variant::Null => String::new(),
        Variant::Object(_) => "[object Object]".into(),
        Variant::Array(items) => items
            .iter()
            .map(|i| {
                if i.is_null() {
                    String::new()
                } else {
                    stringify(i)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        other => to_js_string(other),
    }
}

fn escape_html(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '/' => out.push_str("&#x2F;"),
            '`' => out.push_str("&#x60;"),
            '=' => out.push_str("&#x3D;"),
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::context::ContextStores;
    use crate::variant;

    #[test]
    fn renders_like_mustache_js() {
        let stores = Arc::new(ContextStores::default());
        let scopes = Scopes::new(&stores, "n", "f");
        scopes.flow.set("tabla", "medidas").unwrap();
        let mut msg = Msg::with_payload(variant!({"id": 7, "nombre": "O'Brien", "lista": [1, 2]}));
        msg.set("topic", "a/b").unwrap();
        let render = |t: &str| render(t, &msg, &scopes).unwrap();
        assert_eq!(
            render("SELECT * FROM {{flow.tabla}} WHERE id = {{payload.id}}"),
            "SELECT * FROM medidas WHERE id = 7"
        );
        assert_eq!(
            render("'{{payload.nombre}}' '{{{payload.nombre}}}' '{{& payload.nombre}}'"),
            "'O&#39;Brien' 'O'Brien' 'O'Brien'"
        );
        assert_eq!(
            render("{{topic}}|{{payload.lista}}|{{payload}}|{{falta}}|{{! nada }}"),
            "a&#x2F;b|1,2|[object Object]||"
        );
        assert_eq!(render("sin etiquetas"), "sin etiquetas");
        assert!(super::render("{{#payload}}x{{/payload}}", &msg, &scopes).is_err());
        assert!(super::render("{{payload", &msg, &scopes).is_err());
    }
}
