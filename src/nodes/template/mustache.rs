//! Un motor Mustache pequeño, con el comportamiento de mustache.js (la
//! librería que usa el nodo `template` de Node-RED): variables con y sin
//! escape HTML, secciones, secciones invertidas, comentarios, cambio de
//! delimitadores y rutas con puntos. Los parciales (`{{> nombre}}`) se
//! aceptan pero no pintan nada, como en Node-RED, que no define ninguno.

use std::borrow::Cow;

use anyhow::{Result, bail};

use crate::value::to_js_string;
use crate::variant::Variant;

/// Una plantilla ya analizada, lista para pintarse muchas veces.
#[derive(Debug, Clone, PartialEq)]
pub struct Template {
    tokens: Vec<Token>,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Text(String),
    /// `{{nombre}}` (con escape HTML) o `{{{nombre}}}`/`{{& nombre}}` (sin él).
    Var {
        name: String,
        escape: bool,
    },
    /// `{{#nombre}}…{{/nombre}}` o, invertida, `{{^nombre}}…{{/nombre}}`.
    Section {
        name: String,
        inverted: bool,
        children: Vec<Token>,
    },
}

/// Pieza del primer paso del análisis: un carácter de texto o una etiqueta.
enum Flat {
    Char(char),
    Tag { kind: char, name: String },
}

/// Busca en un contexto lo que no está en el mensaje (`flow.x`, `env.X`…).
pub type Fallback<'f> = &'f dyn Fn(&str) -> Result<Option<Variant>>;

/// Un nivel de la pila de contextos: el mensaje y, encima, lo que abre
/// cada sección.
struct Ctx<'a> {
    view: &'a Variant,
    parent: Option<&'a Ctx<'a>>,
}

impl Template {
    /// Analiza el texto de una plantilla. Falla con etiquetas o secciones sin
    /// cerrar, como mustache.js.
    pub fn parse(source: &str) -> Result<Self> {
        let flat = scan(source)?;
        let mut stack: Vec<(String, bool, Vec<Token>)> = Vec::new();
        let mut current: Vec<Token> = Vec::new();
        for piece in flat.into_iter().flatten() {
            match piece {
                Flat::Char(c) => match current.last_mut() {
                    Some(Token::Text(text)) => text.push(c),
                    _ => current.push(Token::Text(c.to_string())),
                },
                Flat::Tag {
                    kind: kind @ ('#' | '^'),
                    name,
                } => {
                    stack.push((name, kind == '^', std::mem::take(&mut current)));
                }
                Flat::Tag { kind: '/', .. } => {
                    // `scan` ya ha comprobado que las secciones casan.
                    if let Some((name, inverted, outer)) = stack.pop() {
                        let children = std::mem::replace(&mut current, outer);
                        current.push(Token::Section {
                            name,
                            inverted,
                            children,
                        });
                    }
                }
                Flat::Tag { kind: 'n', name } => current.push(Token::Var { name, escape: true }),
                Flat::Tag { kind: '&', name } => current.push(Token::Var {
                    name,
                    escape: false,
                }),
                // Comentarios, parciales y cambios de delimitador no pintan nada.
                Flat::Tag { .. } => {}
            }
        }
        Ok(Template { tokens: current })
    }

    /// Pinta la plantilla con `root` como contexto raíz. Lo que no se
    /// encuentra en él se pide a `fallback`. Con `json_escape`, las cadenas
    /// que se leen del contexto raíz fuera de las secciones se escapan para
    /// poder ir dentro de un literal JSON, como hace Node-RED con la salida
    /// «JSON».
    pub fn render(&self, root: &Variant, json_escape: bool, fallback: Fallback) -> Result<String> {
        let renderer = Renderer {
            json_escape,
            fallback,
        };
        let mut out = String::new();
        renderer.render(
            &self.tokens,
            &Ctx {
                view: root,
                parent: None,
            },
            &mut out,
        )?;
        Ok(out)
    }
}

/// Primer paso: trocea el texto en caracteres y etiquetas y quita los
/// espacios de las líneas que solo tienen una etiqueta de sección,
/// comentario, parcial o delimitador (las líneas «standalone»).
fn scan(source: &str) -> Result<Vec<Option<Flat>>> {
    let mut open = "{{".to_string();
    let mut close = "}}".to_string();
    let mut tokens: Vec<Option<Flat>> = Vec::new();
    let mut sections: Vec<String> = Vec::new();
    let mut spaces: Vec<usize> = Vec::new();
    let mut has_tag = false;
    let mut non_space = false;

    let strip_space = |tokens: &mut Vec<Option<Flat>>,
                       spaces: &mut Vec<usize>,
                       has_tag: &mut bool,
                       non_space: &mut bool| {
        if *has_tag && !*non_space {
            for i in spaces.drain(..) {
                tokens[i] = None;
            }
        } else {
            spaces.clear();
        }
        *has_tag = false;
        *non_space = false;
    };

    let mut pos = 0;
    while pos < source.len() {
        let rest = &source[pos..];
        let (text, found) = match rest.find(open.as_str()) {
            Some(i) => (&rest[..i], true),
            None => (rest, false),
        };
        for c in text.chars() {
            if c.is_whitespace() {
                spaces.push(tokens.len());
            } else {
                non_space = true;
            }
            tokens.push(Some(Flat::Char(c)));
            if c == '\n' {
                strip_space(&mut tokens, &mut spaces, &mut has_tag, &mut non_space);
            }
        }
        pos += text.len();
        if !found {
            break;
        }

        let start = pos;
        pos += open.len();
        pos += leading_space(&source[pos..]);
        has_tag = true;
        let mut kind = match source[pos..].chars().next() {
            Some(c @ ('#' | '^' | '/' | '>' | '{' | '&' | '=' | '!')) => {
                pos += 1;
                c
            }
            _ => 'n',
        };
        pos += leading_space(&source[pos..]);
        let rest = &source[pos..];
        let unclosed =
            || anyhow::anyhow!("etiqueta sin cerrar en la posición {start} de la plantilla");
        let name = match kind {
            '=' => {
                let eq = rest.find('=').ok_or_else(unclosed)?;
                let end = rest[eq..].find(close.as_str()).ok_or_else(unclosed)? + eq;
                pos += end + close.len();
                rest[..eq].trim_end().to_string()
            }
            '{' => {
                kind = '&';
                let end = rest.find(&format!("}}{close}")).ok_or_else(unclosed)?;
                pos += end + 1 + close.len();
                rest[..end].trim_end().to_string()
            }
            _ => {
                let end = rest.find(close.as_str()).ok_or_else(unclosed)?;
                pos += end + close.len();
                rest[..end].trim_end().to_string()
            }
        };

        match kind {
            '#' | '^' => sections.push(name.clone()),
            '/' => match sections.pop() {
                None => bail!("la sección «{name}» se cierra sin abrirse (posición {start})"),
                Some(opened) if opened != name => {
                    bail!("la sección «{opened}» no está cerrada (posición {start})")
                }
                Some(_) => {}
            },
            'n' | '&' => non_space = true,
            '=' => {
                let mut parts = name.split_whitespace();
                match (parts.next(), parts.next()) {
                    (Some(o), Some(c)) => {
                        open = o.to_string();
                        close = c.to_string();
                    }
                    _ => bail!("delimitadores no válidos: «{name}»"),
                }
            }
            _ => {}
        }
        tokens.push(Some(Flat::Tag { kind, name }));
    }
    strip_space(&mut tokens, &mut spaces, &mut has_tag, &mut non_space);
    if let Some(opened) = sections.pop() {
        bail!("la sección «{opened}» no está cerrada");
    }
    Ok(tokens)
}

/// Bytes de espacio en blanco al principio de `text`.
fn leading_space(text: &str) -> usize {
    text.len() - text.trim_start().len()
}

struct Renderer<'f> {
    json_escape: bool,
    fallback: Fallback<'f>,
}

impl Renderer<'_> {
    fn render(&self, tokens: &[Token], ctx: &Ctx<'_>, out: &mut String) -> Result<()> {
        for token in tokens {
            match token {
                Token::Text(text) => out.push_str(text),
                Token::Var { name, escape } => {
                    let Some(value) = self.lookup(name, ctx)? else {
                        continue;
                    };
                    match &*value {
                        Variant::Null => {}
                        // mustache.js no escapa los números.
                        Variant::Number(_) => out.push_str(&js_string(&value)),
                        other if *escape => out.push_str(&escape_html(&js_string(other))),
                        other => out.push_str(&js_string(other)),
                    }
                }
                Token::Section {
                    name,
                    inverted: false,
                    children,
                } => {
                    let Some(value) = self.lookup(name, ctx)? else {
                        continue;
                    };
                    if !is_truthy(&value) {
                        continue;
                    }
                    match &*value {
                        Variant::Array(items) => {
                            for item in items {
                                self.render(
                                    children,
                                    &Ctx {
                                        view: item,
                                        parent: Some(ctx),
                                    },
                                    out,
                                )?;
                            }
                        }
                        // `true` pinta la sección con el mismo contexto.
                        Variant::Bool(_) => self.render(children, ctx, out)?,
                        view => self.render(
                            children,
                            &Ctx {
                                view,
                                parent: Some(ctx),
                            },
                            out,
                        )?,
                    }
                }
                Token::Section {
                    name,
                    inverted: true,
                    children,
                } => {
                    let value = self.lookup(name, ctx)?;
                    let empty = match value.as_deref() {
                        None => true,
                        Some(Variant::Array(items)) => items.is_empty(),
                        Some(v) => !is_truthy(v),
                    };
                    if empty {
                        self.render(children, ctx, out)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Busca un nombre de la pila de contextos hacia abajo y, si no está,
    /// en `fallback`.
    fn lookup<'a>(&self, name: &str, ctx: &Ctx<'a>) -> Result<Option<Cow<'a, Variant>>> {
        if name == "." {
            return Ok(Some(self.escaped(Cow::Borrowed(ctx.view), ctx)));
        }
        let mut level = Some(ctx);
        while let Some(current) = level {
            if let Some(value) = lookup_in(current.view, name) {
                return Ok(Some(self.escaped(value, ctx)));
            }
            level = current.parent;
        }
        Ok((self.fallback)(name)?.map(Cow::Owned))
    }

    /// En modo JSON, Node-RED escapa las cadenas que lee del mensaje, pero
    /// solo fuera de las secciones (en el contexto raíz).
    fn escaped<'a>(&self, value: Cow<'a, Variant>, ctx: &Ctx<'_>) -> Cow<'a, Variant> {
        match &*value {
            Variant::String(s) if self.json_escape && ctx.parent.is_none() => {
                Cow::Owned(Variant::String(escape_json(s)))
            }
            _ => value,
        }
    }
}

/// Busca `name` en un solo nivel de contexto. Con puntos (`a.b.c`) baja por
/// los objetos; el último paso puede ser también `length` de una cadena.
fn lookup_in<'a>(view: &'a Variant, name: &str) -> Option<Cow<'a, Variant>> {
    if !name.find('.').is_some_and(|i| i > 0) {
        return property(view, name, false);
    }
    let segments: Vec<&str> = name.split('.').collect();
    let mut current = view;
    for (i, segment) in segments.iter().enumerate() {
        if current.is_null() {
            return None;
        }
        let next = property(current, segment, true);
        if i == segments.len() - 1 {
            return next;
        }
        match next? {
            Cow::Borrowed(v) => current = v,
            // Solo `length` da valores nuevos, y un número no tiene propiedades.
            Cow::Owned(_) => return None,
        }
    }
    None
}

/// La propiedad `key` de un valor, si la tiene (el `in` de JavaScript).
fn property<'a>(value: &'a Variant, key: &str, dotted: bool) -> Option<Cow<'a, Variant>> {
    let index = || key.parse::<usize>().ok().filter(|i| i.to_string() == key);
    match value {
        Variant::Object(map) => map.get(key).map(Cow::Borrowed),
        Variant::Array(items) if key == "length" => Some(Cow::Owned(Variant::from(items.len()))),
        Variant::Array(items) => items.get(index()?).map(Cow::Borrowed),
        Variant::Bytes(bytes) if key == "length" => Some(Cow::Owned(Variant::from(bytes.len()))),
        Variant::Bytes(bytes) => bytes.get(index()?).map(|b| Cow::Owned(Variant::from(*b))),
        Variant::String(s) if dotted && key == "length" => {
            Some(Cow::Owned(Variant::from(s.encode_utf16().count())))
        }
        _ => None,
    }
}

/// Si un valor cuenta como verdadero en JavaScript.
pub fn is_truthy(value: &Variant) -> bool {
    match value {
        Variant::Null => false,
        Variant::Bool(b) => *b,
        Variant::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Variant::String(s) => !s.is_empty(),
        Variant::Bytes(_) | Variant::Array(_) | Variant::Object(_) => true,
    }
}

/// `String(valor)` de JavaScript: los arrays se unen con comas y los
/// objetos salen como `[object Object]`.
pub fn js_string(value: &Variant) -> String {
    match value {
        Variant::Null => String::new(),
        Variant::Object(_) => "[object Object]".to_string(),
        Variant::Array(items) => items.iter().map(js_string).collect::<Vec<_>>().join(","),
        other => to_js_string(other),
    }
}

/// El escape HTML de mustache.js.
fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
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
            other => out.push(other),
        }
    }
    out
}

/// El escape que aplica Node-RED a las cadenas con la salida «JSON».
fn escape_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\u{c}' => out.push_str("\\f"),
            '\u{8}' => out.push_str("\\b"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant;

    fn render(template: &str, view: Variant) -> String {
        Template::parse(template)
            .unwrap()
            .render(&view, false, &|_| Ok(None))
            .unwrap()
    }

    #[test]
    fn variables_and_escaping() {
        let view = variant!({"a": "<b>&\"'/`=</b>", "n": 2.5, "t": true, "nada": null,
            "o": {"p": {"q": "hondo"}}, "l": [1, [2, 3], {"x": 1}, null]});
        assert_eq!(
            render("{{a}}", view.clone()),
            "&lt;b&gt;&amp;&quot;&#39;&#x2F;&#x60;&#x3D;&lt;&#x2F;b&gt;"
        );
        assert_eq!(
            render("{{{a}}}|{{& a}}", view.clone()),
            "<b>&\"'/`=</b>|<b>&\"'/`=</b>"
        );
        assert_eq!(
            render("{{ n }} {{t}} [{{nada}}] [{{falta}}]", view.clone()),
            "2.5 true [] []"
        );
        assert_eq!(
            render("{{o.p.q}} {{o.p.falta}} {{o}}", view.clone()),
            "hondo  [object Object]"
        );
        assert_eq!(
            render("{{l}} {{l.length}} {{l.1}} {{a.length}}", view),
            "1,2,3,[object Object], 4 2,3 13"
        );
    }

    #[test]
    fn sections() {
        let view = variant!({"items": [{"n": "a"}, {"n": "b"}], "vacio": [], "si": true, "no": false,
            "cero": 0, "obj": {"n": "dentro"}, "n": "fuera", "nums": [1, 2]});
        assert_eq!(
            render("{{#items}}<{{n}}>{{/items}}", view.clone()),
            "<a><b>"
        );
        assert_eq!(
            render(
                "{{#vacio}}x{{/vacio}}{{^vacio}}vacío{{/vacio}}",
                view.clone()
            ),
            "vacío"
        );
        assert_eq!(
            render(
                "{{#si}}{{n}}{{/si}}{{#no}}x{{/no}}{{^no}}no{{/no}}",
                view.clone()
            ),
            "fuerano"
        );
        assert_eq!(
            render("{{#cero}}x{{/cero}}{{^falta}}sin{{/falta}}", view.clone()),
            "sin"
        );
        assert_eq!(
            render(
                "{{#obj}}{{n}}{{/obj}} {{#nums}}{{.}};{{/nums}}",
                view.clone()
            ),
            "dentro 1;2;"
        );
        // Dentro de una sección se sigue viendo lo de fuera.
        assert_eq!(
            render("{{#items}}{{n}}{{#si}}+{{/si}}{{/items}}", view),
            "a+b+"
        );
    }

    #[test]
    fn standalone_lines_and_comments() {
        let view = variant!({"items": ["a", "b"]});
        assert_eq!(
            render("Lista:\n{{#items}}\n- {{.}}\n{{/items}}\nfin", view.clone()),
            "Lista:\n- a\n- b\nfin"
        );
        assert_eq!(
            render("  {{! comentario }}  \nhola {{! otro}}!", view.clone()),
            "hola !"
        );
        assert_eq!(
            render("{{=<% %>=}}\n<% items.length %> {{x}}", view.clone()),
            "2 {{x}}"
        );
        assert_eq!(render("[{{> parcial}}]", view), "[]");
    }

    #[test]
    fn parse_errors() {
        for bad in [
            "{{a",
            "{{#a}}x",
            "{{/a}}",
            "{{#a}}{{/b}}",
            "{{{a}}",
            "{{=x=}}",
        ] {
            assert!(Template::parse(bad).is_err(), "debería fallar: {bad:?}");
        }
    }

    #[test]
    fn json_escape_only_at_the_root() {
        let view = variant!({"s": "a\"b\n\\", "l": [{"s": "x\ny"}]});
        let t = Template::parse("{{{s}}} {{#l}}{{{s}}}{{/l}}").unwrap();
        assert_eq!(
            t.render(&view, true, &|_| Ok(None)).unwrap(),
            "a\"b\\n\\\\ x\ny"
        );
    }

    #[test]
    fn fallback_after_the_view() {
        let t = Template::parse("{{flow.x}} {{payload}}").unwrap();
        let fallback = |name: &str| Ok((name == "flow.x").then(|| variant!(7)));
        assert_eq!(
            t.render(&variant!({"payload": "p"}), false, &fallback)
                .unwrap(),
            "7 p"
        );
    }
}
