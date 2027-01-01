//! Lee el HTML de una `ui-template`, con las directivas de Vue que solo enseñan
//! datos (`{{ }}`, `v-if`, `v-else-if`, `v-else`, `v-for`, `v-show`, `v-text` y
//! `:atributo`), y se queda con lo que está en unas listas de etiquetas y
//! atributos permitidos. Lo demás no llega a la página: queda en `problems`, con
//! lo que hay que cambiar.

use super::expr::{self, Expr};

/// Las etiquetas que se admiten. La página tiene la misma lista.
pub const TAGS: &[&str] = &[
    "a",
    "abbr",
    "address",
    "article",
    "aside",
    "b",
    "bdi",
    "bdo",
    "blockquote",
    "br",
    "caption",
    "cite",
    "code",
    "col",
    "colgroup",
    "dd",
    "del",
    "details",
    "dfn",
    "div",
    "dl",
    "dt",
    "em",
    "figcaption",
    "figure",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "i",
    "img",
    "ins",
    "kbd",
    "li",
    "main",
    "mark",
    "meter",
    "nav",
    "ol",
    "p",
    "pre",
    "progress",
    "q",
    "rp",
    "rt",
    "ruby",
    "s",
    "samp",
    "section",
    "small",
    "span",
    "strong",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "time",
    "tr",
    "u",
    "ul",
    "var",
    "wbr",
];
/// Las que no llevan nada dentro.
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr",
];
/// Las que no se leen por dentro.
const RAW: &[&str] = &["script", "style", "textarea", "title"];
/// Las que no dejan un recuadro en su sitio: no se ven.
const SILENT: &[&str] = &[
    "script", "link", "meta", "base", "title", "head", "noscript",
];
/// Los atributos de cualquier etiqueta, además de `class`, `style` y `aria-*`.
const ATTRIBUTES: &[&str] = &["title", "lang", "dir", "role", "hidden"];
/// Los de algunas.
const OWN: &[(&str, &[&str])] = &[
    ("a", &["href", "target"]),
    ("img", &["src", "alt", "width", "height"]),
    ("td", &["colspan", "rowspan"]),
    ("th", &["colspan", "rowspan", "scope"]),
    ("col", &["span"]),
    ("colgroup", &["span"]),
    ("ol", &["start", "type", "reversed"]),
    ("li", &["value"]),
    ("time", &["datetime"]),
    ("details", &["open"]),
    ("progress", &["value", "max"]),
    ("meter", &["value", "min", "max", "low", "high", "optimum"]),
];
/// Etiquetas unas dentro de otras, como mucho.
const MAX_DEPTH: usize = 50;
/// Lo que ocupa una template, como mucho.
pub const MAX_FORMAT: usize = 200_000;

/// Un trozo de un texto: tal cual o por calcular.
#[derive(Debug, PartialEq)]
pub enum Piece {
    Text(String),
    Expr(Expr),
}

#[derive(Debug)]
pub enum Node {
    Text(Vec<Piece>),
    Element(Box<Element>),
}

#[derive(Debug, Default)]
pub enum When {
    #[default]
    Always,
    If(Expr),
    ElseIf(Expr),
    Else,
}

/// `v-for="(a, b, c) in of"`.
#[derive(Debug)]
pub struct Each {
    pub names: Vec<String>,
    pub of: Expr,
}

#[derive(Debug, Default)]
pub struct Element {
    /// Vacía en un `<template>`, que no deja ninguna etiqueta.
    pub tag: String,
    pub when: When,
    pub each: Option<Each>,
    /// `v-show`.
    pub show: Option<Expr>,
    pub attributes: Vec<(String, Piece)>,
    pub children: Vec<Node>,
}

/// Una template ya leída.
#[derive(Debug, Default)]
pub struct Document {
    pub nodes: Vec<Node>,
    /// El contenido de sus `<style>`.
    pub css: String,
    /// Lo que no se ha podido usar.
    pub problems: Vec<String>,
}

/// Una etiqueta abierta y lo que va dentro.
struct Open {
    /// Como está escrita, en minúsculas.
    name: String,
    element: Element,
    /// Cuántos nombres había fuera de su `v-for`.
    names: usize,
}

struct Reader {
    stack: Vec<Open>,
    nodes: Vec<Node>,
    names: Vec<String>,
    css: String,
    problems: Vec<String>,
}

/// Lee una template. Siempre sale algo: lo que no vale se deja fuera.
pub fn read(format: &str) -> Document {
    let mut reader = Reader {
        stack: Vec::new(),
        nodes: Vec::new(),
        names: vec!["msg".into(), "value".into()],
        css: String::new(),
        problems: Vec::new(),
    };
    if format.len() > MAX_FORMAT {
        reader.problem(format!("la template pasa de {MAX_FORMAT} caracteres"));
    } else {
        reader.read(format);
    }
    while let Some(open) = reader.stack.last() {
        let name = open.name.clone();
        reader.problem(format!("falta cerrar <{name}>"));
        reader.close();
    }
    let mut nodes = reader.nodes;
    // Como en Dashboard 2, si hay un `<template>` que lo envuelve, lo de fuera
    // no se enseña.
    let wrapper = nodes.iter().position(|node| match node {
        Node::Element(e) => e.tag.is_empty() && matches!(e.when, When::Always) && e.each.is_none(),
        Node::Text(_) => false,
    });
    if let Some(at) = wrapper
        && let Node::Element(element) = nodes.swap_remove(at)
    {
        nodes = element.children;
    }
    condense(&mut nodes);
    Document {
        nodes,
        css: reader.css,
        problems: reader.problems,
    }
}

/// Quita los espacios que solo son el sangrado, como Vue.
fn condense(nodes: &mut Vec<Node>) {
    let blank = |node: &Node| match node {
        Node::Text(pieces) => match pieces.as_slice() {
            [Piece::Text(text)] => text
                .chars()
                .all(|c| c.is_ascii_whitespace())
                .then_some(text),
            _ => None,
        }
        .map(|text| text.contains('\n')),
        Node::Element(_) => None,
    };
    let is_element = |node: Option<&Node>| matches!(node, Some(Node::Element(_)));
    let kept: Vec<bool> = (0..nodes.len())
        .map(|at| match blank(&nodes[at]) {
            None => true,
            Some(lines) => {
                let before = at.checked_sub(1).and_then(|at| nodes.get(at));
                let after = nodes.get(at + 1);
                let edge = before.is_none() || after.is_none();
                !edge && !(lines && is_element(before) && is_element(after))
            }
        })
        .collect();
    let mut kept = kept.into_iter();
    nodes.retain(|_| kept.next().unwrap_or(true));
    // Tampoco cuentan los de los extremos, aunque al lado haya un `{{ }}`.
    let spaces = |piece: Option<&Piece>| matches!(piece, Some(Piece::Text(text)) if text.trim_ascii().is_empty());
    if let Some(Node::Text(pieces)) = nodes.first_mut()
        && spaces(pieces.first())
    {
        pieces.remove(0);
    }
    if let Some(Node::Text(pieces)) = nodes.last_mut()
        && spaces(pieces.last())
    {
        pieces.pop();
    }
    for node in nodes {
        match node {
            Node::Element(element) if element.tag != "pre" => condense(&mut element.children),
            Node::Element(_) => {}
            Node::Text(pieces) => {
                for piece in pieces {
                    if let Piece::Text(text) = piece {
                        *text = squeeze(text);
                    }
                }
            }
        }
    }
}

/// Cada tirada de espacios, en uno.
fn squeeze(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let c = if c.is_ascii_whitespace() { ' ' } else { c };
        if c != ' ' || !out.ends_with(' ') {
            out.push(c);
        }
    }
    out
}

/// Los caracteres escritos como `&nombre;` o `&#número;`.
fn decode(text: &str) -> String {
    const NAMED: &[(&str, char)] = &[
        ("amp", '&'),
        ("lt", '<'),
        ("gt", '>'),
        ("quot", '"'),
        ("apos", '\''),
        ("nbsp", '\u{a0}'),
        ("deg", '°'),
        ("euro", '€'),
        ("middot", '·'),
        ("bull", '•'),
        ("hellip", '…'),
        ("ndash", '–'),
        ("mdash", '—'),
        ("laquo", '«'),
        ("raquo", '»'),
        ("times", '×'),
        ("plusmn", '±'),
        ("micro", 'µ'),
        ("sup2", '²'),
        ("sup3", '³'),
        ("frac12", '½'),
        ("ordm", 'º'),
        ("ordf", 'ª'),
        ("iquest", '¿'),
        ("iexcl", '¡'),
        ("aacute", 'á'),
        ("eacute", 'é'),
        ("iacute", 'í'),
        ("oacute", 'ó'),
        ("uacute", 'ú'),
        ("Aacute", 'Á'),
        ("Eacute", 'É'),
        ("Iacute", 'Í'),
        ("Oacute", 'Ó'),
        ("Uacute", 'Ú'),
        ("ntilde", 'ñ'),
        ("Ntilde", 'Ñ'),
        ("uuml", 'ü'),
        ("Uuml", 'Ü'),
        ("ccedil", 'ç'),
        ("copy", '©'),
        ("reg", '®'),
        ("trade", '™'),
        ("larr", '←'),
        ("uarr", '↑'),
        ("rarr", '→'),
        ("darr", '↓'),
        ("check", '✓'),
    ];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.find(';').filter(|end| *end <= 10);
        let found = end.and_then(|end| {
            let name = &rest[1..end];
            let code = match name.strip_prefix('#') {
                Some(hex) if hex.starts_with(['x', 'X']) => u32::from_str_radix(&hex[1..], 16).ok(),
                Some(number) => number.parse().ok(),
                None => {
                    return NAMED
                        .iter()
                        .find(|(n, _)| *n == name)
                        .map(|(_, c)| (*c, end));
                }
            };
            let c = char::from_u32(code?).filter(|c| *c != '\0')?;
            Some((c, end))
        });
        match found {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// Dónde acaba un texto: en la siguiente etiqueta, sin mirar dentro de `{{ }}`.
fn text_end(text: &str) -> usize {
    let mut at = 0;
    while let Some(next) = text[at..].find(['<', '{']) {
        at += next;
        let rest = &text[at..];
        if rest.starts_with("{{") {
            match rest.find("}}") {
                Some(end) => at += end + 2,
                None => at += 2,
            }
        } else if rest.starts_with('<')
            && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!')
        {
            return at;
        } else {
            at += 1;
        }
    }
    text.len()
}

/// Dónde está la etiqueta que cierra `name`, sin distinguir mayúsculas.
fn raw_end(text: &str, name: &str) -> Option<usize> {
    let mut at = 0;
    while let Some(next) = text[at..].find("</") {
        at += next;
        let after = text.get(at + 2..at + 2 + name.len());
        if after.is_some_and(|after| after.eq_ignore_ascii_case(name)) {
            return Some(at);
        }
        at += 2;
    }
    None
}

/// Los atributos hasta el `>`: nombre y valor. Devuelve también si acaba en `/>`
/// y lo que ocupan.
fn attributes(text: &str) -> (Vec<(String, String)>, bool, usize) {
    let mut found = Vec::new();
    let mut at = 0;
    let skip = |at: usize| {
        let rest = &text[at..];
        at + (rest.len()
            - rest
                .trim_start_matches(|c: char| c.is_ascii_whitespace())
                .len())
    };
    loop {
        at = skip(at);
        let rest = &text[at..];
        if rest.is_empty() {
            return (found, false, at);
        }
        if rest.starts_with('>') {
            return (found, false, at + 1);
        }
        if rest.starts_with("/>") {
            return (found, true, at + 2);
        }
        // Un `=` al principio es parte del nombre.
        let first = rest.chars().next().map_or(1, char::len_utf8);
        let end = rest[first..]
            .find(|c: char| c.is_ascii_whitespace() || c == '=' || c == '>' || c == '/')
            .map_or(rest.len(), |end| end + first);
        let name = rest[..end].to_string();
        at = skip(at + end);
        if !text[at..].starts_with('=') {
            if name != "/" {
                found.push((name, String::new()));
            }
            continue;
        }
        at = skip(at + 1);
        let rest = &text[at..];
        let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'');
        let (value, used) = match quote {
            Some(quote) => match rest[1..].find(quote) {
                Some(end) => (&rest[1..=end], end + 2),
                None => (&rest[1..], rest.len()),
            },
            None => {
                let end = rest.find(|c: char| c.is_ascii_whitespace() || c == '>');
                let end = end.unwrap_or(rest.len());
                (&rest[..end], end)
            }
        };
        found.push((name, decode(value)));
        at += used;
    }
}

/// Parte un `v-for` en sus nombres y lo que recorre.
fn for_parts(text: &str) -> Option<(Vec<String>, &str)> {
    let at = [" in ", " of "]
        .iter()
        .filter_map(|by| text.find(by))
        .min()?;
    let names = text[..at].trim();
    let names = match names.strip_prefix('(') {
        Some(inside) => inside.strip_suffix(')')?,
        None => names,
    };
    let names: Vec<String> = names
        .split(',')
        .map(|name| name.trim().to_string())
        .collect();
    let plain = |name: &String| {
        name.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
            && name.starts_with(|c: char| !c.is_ascii_digit())
    };
    (names.len() <= 3 && names.iter().all(plain)).then_some((names, text[at + 4..].trim()))
}

impl Reader {
    fn problem(&mut self, text: String) {
        if self.problems.len() < 20 && !self.problems.contains(&text) {
            self.problems.push(text);
        }
    }

    fn expr(&mut self, text: &str, at: &str) -> Option<Expr> {
        match expr::parse(text, &self.names) {
            Ok(expr) => Some(expr),
            Err(reason) => {
                let text: String = text.trim().chars().take(80).collect();
                self.problem(format!("{at} «{text}»: {reason}"));
                None
            }
        }
    }

    fn push(&mut self, node: Node) {
        match self.stack.last_mut() {
            Some(open) => open.element.children.push(node),
            None => self.nodes.push(node),
        }
    }

    fn close(&mut self) {
        if let Some(open) = self.stack.pop() {
            self.names.truncate(open.names);
            self.push(Node::Element(open.element.into()));
        }
    }

    fn read(&mut self, text: &str) {
        let mut at = 0;
        while at < text.len() {
            let rest = &text[at..];
            let end = text_end(rest);
            if end > 0 {
                self.text(&rest[..end]);
                at += end;
            } else if let Some(comment) = rest.strip_prefix("<!--") {
                at += comment.find("-->").map_or(rest.len(), |end| end + 7);
            } else if rest.starts_with("<!") {
                at += rest.find('>').map_or(rest.len(), |end| end + 1);
            } else if let Some(name) = rest.strip_prefix("</") {
                let end = name.find('>').unwrap_or(name.len());
                self.end_tag(name[..end].trim());
                at += (end + 3).min(rest.len());
            } else {
                at += self.start_tag(rest);
            }
        }
    }

    fn text(&mut self, text: &str) {
        let mut pieces = Vec::new();
        let mut rest = text;
        while let Some(start) = rest.find("{{")
            && let Some(length) = rest[start..].find("}}")
        {
            if start > 0 {
                pieces.push(Piece::Text(decode(&rest[..start])));
            }
            let inside = decode(&rest[start + 2..start + length]);
            pieces.extend(self.expr(&inside, "{{ }}").map(Piece::Expr));
            rest = &rest[start + length + 2..];
        }
        if !rest.is_empty() {
            pieces.push(Piece::Text(decode(rest)));
        }
        if !pieces.is_empty() {
            self.push(Node::Text(pieces));
        }
    }

    fn end_tag(&mut self, name: &str) {
        let name = name.to_ascii_lowercase();
        let Some(at) = self.stack.iter().rposition(|open| open.name == name) else {
            // `</br>` y `</p>` sueltas las ponen muchos editores.
            if !VOID.contains(&name.as_str()) {
                self.problem(format!("sobra </{name}>"));
            }
            return;
        };
        while self.stack.len() > at + 1 {
            // En HTML estas se cierran solas.
            const OPTIONAL: &[&str] = &["li", "p", "td", "th", "tr", "tbody", "thead", "dt", "dd"];
            if let Some(open) = self.stack.last()
                && !OPTIONAL.contains(&open.name.as_str())
            {
                let inner = open.name.clone();
                self.problem(format!("falta cerrar <{inner}>"));
            }
            self.close();
        }
        self.close();
    }

    /// Lee una etiqueta que se abre; devuelve lo que ocupa.
    fn start_tag(&mut self, rest: &str) -> usize {
        let end = rest[1..]
            .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
            .map_or(rest.len(), |end| end + 1);
        let written = &rest[1..end];
        let name = written.to_ascii_lowercase();
        let (attributes, closed, used) = attributes(&rest[end..]);
        let mut used = end + used;
        let raw = (RAW.contains(&name.as_str()) && !closed).then(|| {
            let inside = &rest[used..];
            let end = raw_end(inside, &name).unwrap_or(inside.len());
            let close = inside[end..]
                .find('>')
                .map_or(inside.len(), |c| end + c + 1);
            used += close;
            &inside[..end]
        });
        if name == "style" {
            self.style(raw.unwrap_or_default());
            return used;
        }
        // Un `<li>` o un `<td>` cierra al anterior, como en HTML.
        let siblings: &[&str] = match name.as_str() {
            "li" => &["li"],
            "td" | "th" => &["td", "th"],
            "tr" => &["td", "th", "tr"],
            "dt" | "dd" => &["dt", "dd"],
            _ => &[],
        };
        while self
            .stack
            .last()
            .is_some_and(|open| siblings.contains(&open.name.as_str()))
        {
            self.close();
        }
        let names = self.names.len();
        let fragment = name == "template";
        let known = TAGS.contains(&name.as_str());
        let mut element = Element::default();
        if known {
            element.tag.clone_from(&name);
        }
        let wanted = self.element(&mut element, &name, attributes, known || fragment);
        if !known && !fragment {
            self.unknown(written, &name);
            // Lo de dentro no se lee: puede ser cualquier cosa.
            if !closed && raw.is_none() && !VOID.contains(&name.as_str()) {
                used += self.skip(&rest[used..], &name);
            }
            self.names.truncate(names);
            if wanted && !SILENT.contains(&name.as_str()) {
                element.tag = "span".into();
                let text = format!("«{written}»: no está soportado");
                element.children = vec![Node::Text(vec![Piece::Text(text)])];
                self.push(Node::Element(element.into()));
            }
            return used;
        }
        if self.stack.len() >= MAX_DEPTH {
            self.problem(format!(
                "hay más de {MAX_DEPTH} etiquetas unas dentro de otras"
            ));
            used += self.skip(&rest[used..], &name);
            self.names.truncate(names);
            return used;
        }
        let empty = closed || VOID.contains(&name.as_str());
        if wanted {
            self.stack.push(Open {
                name,
                element,
                names,
            });
            if empty {
                self.close();
            }
        } else {
            if !empty {
                used += self.skip(&rest[used..], &name);
            }
            self.names.truncate(names);
        }
        used
    }

    /// Salta lo que hay hasta la etiqueta que cierra, con las de dentro.
    fn skip(&self, text: &str, name: &str) -> usize {
        let mut open = 1;
        let mut at = 0;
        while let Some(next) = text[at..].find('<') {
            at += next;
            let rest = &text[at..];
            let closing = rest.starts_with("</");
            let from = if closing { 2 } else { 1 };
            let same = rest
                .get(from..from + name.len())
                .is_some_and(|found| found.eq_ignore_ascii_case(name))
                && !rest[from + name.len()..]
                    .starts_with(|c: char| c.is_alphanumeric() || c == '-');
            let end = if closing || !same {
                rest.find('>').map_or(rest.len(), |end| end + 1)
            } else {
                let (_, closed, used) = attributes(&rest[from + name.len()..]);
                open += usize::from(!closed);
                from + name.len() + used
            };
            at += if same || closing { end } else { 1 };
            if closing && same {
                open -= 1;
                if open == 0 {
                    return at;
                }
            }
        }
        text.len()
    }

    fn unknown(&mut self, written: &str, name: &str) {
        self.problem(match name {
            "script" => "<script> no se ejecuta: calcula los datos antes, en un function".into(),
            "button" | "input" | "select" | "textarea" | "form" | "label" => format!(
                "<{name}> no está soportado: para mandar están los botones y los demás mandos del panel"
            ),
            "canvas" | "svg" => {
                format!("<{name}> no está soportado: usa ui-chart, o recuadros de color con v-for")
            }
            "v-data-table" => "<v-data-table> no está soportado: usa ui-table".into(),
            "v-img" => "<v-img> no está soportado: usa <img>".into(),
            _ if name.starts_with("v-") => {
                format!("<{name}> es de Vuetify y no está soportado: usa HTML")
            }
            _ => format!("<{written}> no está soportado"),
        });
    }

    fn style(&mut self, css: &str) {
        if !safe_css(css) || css.to_ascii_lowercase().contains("@import") {
            self.problem("un <style> no puede pedir nada a otros sitios (url, @import) ni llevar «\\»: no se usa".into());
        } else {
            self.css.push_str(css);
            self.css.push('\n');
        }
    }

    /// Lee los atributos de una etiqueta; `false` si no se tiene que enseñar.
    fn element(
        &mut self,
        element: &mut Element,
        tag: &str,
        attributes: Vec<(String, String)>,
        warn: bool,
    ) -> bool {
        // Primero lo que dice si sale y cuántas veces. Como en Vue, el `v-if` no
        // ve las variables de su propio `v-for`.
        for (name, value) in &attributes {
            let when = match name.as_str() {
                "v-if" => self.expr(value, name).map(When::If),
                "v-else-if" => self.expr(value, name).map(When::ElseIf),
                "v-else" => Some(When::Else),
                _ => continue,
            };
            let Some(when) = when else { return false };
            if !matches!(when, When::If(_)) && !self.follows() {
                self.problem(format!("{name} tiene que ir justo detrás de un v-if"));
                return false;
            }
            element.when = when;
        }
        if let Some((_, value)) = attributes.iter().find(|(name, _)| name == "v-for") {
            let Some((names, of)) = for_parts(value) else {
                self.problem(format!(
                    "v-for «{value}»: se espera «elemento in lista» o «(valor, clave) in objeto»"
                ));
                return false;
            };
            let Some(of) = self.expr(of, "v-for") else {
                return false;
            };
            self.names.extend(names.iter().cloned());
            element.each = Some(Each { names, of });
        }
        for (name, value) in attributes {
            self.attribute(element, tag, &name, &value, warn);
        }
        true
    }

    /// Si lo último es una etiqueta con `v-if` o `v-else-if`. Quita los espacios
    /// que haya en medio.
    fn follows(&mut self) -> bool {
        let before = match self.stack.last_mut() {
            Some(open) => &mut open.element.children,
            None => &mut self.nodes,
        };
        let blank = |node: &Node| {
            matches!(node, Node::Text(pieces) if matches!(pieces.as_slice(),
                [Piece::Text(text)] if text.trim().is_empty()))
        };
        while before.last().is_some_and(blank) {
            before.pop();
        }
        matches!(before.last(), Some(Node::Element(e)) if matches!(e.when, When::If(_) | When::ElseIf(_)))
    }

    fn attribute(&mut self, element: &mut Element, tag: &str, name: &str, value: &str, warn: bool) {
        let bound = name
            .strip_prefix(':')
            .or_else(|| name.strip_prefix("v-bind:"));
        let plain = bound.unwrap_or(name).to_ascii_lowercase();
        match name {
            "v-if" | "v-else-if" | "v-else" | "v-for" => return,
            // Solo las usa Vue.
            "key" | ":key" | "v-bind:key" | "ref" | ":ref" | "v-once" | "v-cloak" => return,
            // De algo que ya se ha dicho que no está.
            _ if !warn => return,
            "v-show" => {
                element.show = self.expr(value, name);
                return;
            }
            "v-text" => {
                let piece = self.expr(value, name).map(Piece::Expr);
                element.children = vec![Node::Text(piece.into_iter().collect())];
                return;
            }
            "v-html" => {
                let text =
                    "v-html no está soportado: un mensaje podría cambiar la página; usa {{ }}";
                return self.problem(text.into());
            }
            _ => {}
        }
        if name.starts_with('@') || name.starts_with("v-on") || plain.starts_with("on") {
            return self.problem(format!(
                "{name} no está soportado: una template solo enseña datos; para mandar están los mandos del panel"
            ));
        }
        if name.starts_with("v-") && bound.is_none() || name.starts_with('#') {
            return self.problem(format!("{name} no está soportado"));
        }
        let own = OWN
            .iter()
            .find(|(of, _)| *of == tag)
            .map_or(&[][..], |(_, list)| list);
        let known = ["class", "style"].contains(&plain.as_str())
            || ATTRIBUTES.contains(&plain.as_str())
            || own.contains(&plain.as_str())
            || plain.strip_prefix("aria-").is_some_and(|rest| {
                !rest.is_empty() && rest.chars().all(|c| c.is_ascii_lowercase())
            });
        if !known {
            return self.problem(format!("el atributo {plain} de <{tag}> no está soportado"));
        }
        let piece = if bound.is_some() {
            match self.expr(value, name) {
                Some(expr) => Piece::Expr(expr),
                None => return,
            }
        } else if value.contains("{{") {
            return self.problem(format!(
                "en un atributo no valen las {{{{ }}}}: en vez de {name}=\"…\" usa :{name}=\"…\", con los textos entre comillas"
            ));
        } else {
            Piece::Text(value.to_string())
        };
        element.attributes.push((plain, piece));
    }
}

/// Si unos estilos no piden nada a otros sitios.
pub fn safe_css(css: &str) -> bool {
    // Una barra invertida puede esconder cualquier palabra.
    if css.contains('\\') {
        return false;
    }
    // Un comentario en medio de una palabra la parte: no la esconde.
    let css = css.to_ascii_lowercase();
    !["url(", "image(", "image-set(", "src("]
        .iter()
        .any(|word| css.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problems(format: &str) -> Vec<String> {
        read(format).problems
    }

    fn assert_problem(format: &str, expected: &str) {
        let found = problems(format);
        assert!(
            found.iter().any(|p| p.contains(expected)),
            "{format}: {found:?}"
        );
    }

    #[test]
    fn reads_what_people_write() {
        for format in [
            "",
            "hola {{ msg.payload }}",
            "<div class=a :class='{b: msg.on}'>1 < 2 {{ 1 < 2 && 'sí' }}</div>",
            "<template>\n  <p v-if=\"msg.a\">a</p>\n  <!-- nota -->\n <p v-else-if=\"msg.b\">b</p> <p v-else>c</p>\n</template>",
            "<ul><li>uno<li>dos</ul>",
            "<table><tr><td>1<td>2<tr><td>3</table>",
            "<br><br/><hr /><img alt='x'>",
            "<div v-for='(v, k, i) in msg.payload' :key='k'>{{ i }} {{ k }} {{ v }}</div>",
            "<p v-for=\"n of 3\">{{ n }}</p>",
            "<style>.a { color: red }</style><p class=\"a\">a</p>",
            "<details open><summary>x</summary>y</details>",
            "<DIV TITLE='x'>y</DIV>",
            "<a href='/otra'>x</a>",
        ] {
            assert_eq!(problems(format), Vec::<String>::new(), "{format}");
        }
    }

    #[test]
    fn says_what_has_to_change() {
        for (format, expected) in [
            ("<script>1</script>", "no se ejecuta"),
            (
                "<v-data-table :items='msg.x'><template #item='x'/></v-data-table>",
                "ui-table",
            ),
            ("<v-icon>mdi-x</v-icon>", "Vuetify"),
            ("<button @click='send(1)'>x</button>", "mandos"),
            ("<div @click='send(1)'>x</div>", "@click"),
            ("<div v-on:click='x'>x</div>", "v-on:click"),
            ("<div onclick='x'>x</div>", "onclick"),
            ("<div ONCLICK='x'>x</div>", "ONCLICK"),
            ("<div :onclick='msg.x'>x</div>", ":onclick"),
            ("<div v-html='msg.x'></div>", "v-html"),
            ("<div v-model='msg.x'></div>", "v-model"),
            ("<div v-bind='msg.x'></div>", "v-bind"),
            ("<img src='{{msg.payload}}'>", ":src"),
            ("<canvas></canvas>", "ui-chart"),
            ("<iframe src='x'></iframe>", "iframe"),
            ("<svg><script>1</script></svg>", "svg"),
            ("<p v-else>x</p>", "v-else"),
            ("<p v-if='msg.x'>x</p>texto<p v-else>x</p>", "v-else"),
            ("<p v-for='x'>x</p>", "v-for"),
            ("<p v-for='a.b in msg.x'>x</p>", "v-for"),
            ("<div><p>x</div>y</p>", "sobra </p>"),
            ("<div>", "falta cerrar <div>"),
            ("<div><b>x</div>", "falta cerrar <b>"),
            ("{{ x }}", "«x» no existe"),
            ("<p v-for='x in msg.a'></p>{{ x }}", "«x» no existe"),
            ("<div id='pagina'></div>", "id"),
            ("<div srcdoc='x'></div>", "srcdoc"),
            ("<p src='x'></p>", "src"),
            ("<style>@import 'x';</style>", "<style>"),
            ("<style>a { background: URL(//x) }</style>", "<style>"),
            ("<style>a { background: u\\72l(//x) }</style>", "<style>"),
            ("<base href='//x'>", "base"),
            ("<object data='x'></object>", "object"),
            ("<div formaction='x'></div>", "formaction"),
        ] {
            assert_problem(format, expected);
        }
        assert_problem(&"<div>".repeat(60), "50 etiquetas");
        assert_problem(&"x".repeat(MAX_FORMAT + 1), "caracteres");
        let many: String = (0..100).map(|n| format!("<x{n}></x{n}>")).collect();
        assert_eq!(problems(&many).len(), 20);
    }

    /// Nada de esto puede hacer que falle, ni que se quede pensando.
    #[test]
    fn broken_html_is_read_anyway() {
        for format in [
            "<",
            "</",
            "<>",
            "</>",
            "<!",
            "<!--",
            "<a",
            "<a ",
            "<a b",
            "<a b=",
            "<a b='",
            "<a b=\"x",
            "<a =",
            "<a /",
            "{{",
            "{{}}",
            "}}",
            "{{ '}}' }}",
            "<style>",
            "<script>",
            "<script",
            "<textarea>",
            "<ñ>",
            "<a ñ='é'>",
            "&",
            "&#;",
            "&#x;",
            "&#xffffffff;",
            "&amp",
            "<p v-for=''>",
            "<p v-for=' in '>",
            "<p v-if>",
            "<v-x",
            "<v-x><v-x></v-x>",
            "<v-x a='</v-x>'>",
            "</style>",
            "<li><li><li>",
            "<a/b>",
        ] {
            read(format);
            read(&format!("<div>{format}</div>"));
            read(&format.repeat(300));
        }
    }

    #[test]
    fn entities() {
        assert_eq!(
            decode("a &lt;b&gt; &amp;lt; 5&nbsp;&#8364; &#xE9;"),
            "a <b> &lt; 5\u{a0}€ é"
        );
        assert_eq!(decode("a && b & c &nada; &#0;"), "a && b & c &nada; &#0;");
    }
}
