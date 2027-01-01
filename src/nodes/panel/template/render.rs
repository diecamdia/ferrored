//! Rellena una template con un mensaje. Lo que sale es un árbol de JSON con
//! etiquetas, atributos y textos que la página crea de uno en uno: nunca HTML.

use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::super::layout::is_link;
use super::super::text::MAX_CHARS;
use super::expr::{Names, Val, eval};
use super::markup::{Document, Each, Element, Node, Piece, When, safe_css};
use crate::variant::Variant;

/// Etiquetas, textos y vueltas de un `v-for`, como mucho.
const MAX_NODES: usize = 5000;
/// Lo que ocupan los textos y los atributos, sin contar las fotos.
const MAX_SIZE: usize = 200_000;
/// Una foto más pequeña va con lo demás.
const SMALL_IMAGE: usize = 4000;
/// Lo que ocupan las fotos de una template, en caracteres.
pub const MAX_IMAGES: usize = 8_000_000;

/// Los atributos que están o no están.
const FLAGS: &[&str] = &["hidden", "open", "reversed"];

/// Una template rellena.
#[derive(Debug, Default)]
pub struct Rendered {
    /// Textos y `{"tag", "set", "style", "in", "image"}`; `image` es el sitio de su
    /// foto en `images`.
    pub tree: Vec<Value>,
    pub images: Vec<Arc<str>>,
    /// Lo que no se ha podido enseñar, de este mensaje.
    pub problems: BTreeSet<String>,
}

struct Renderer {
    out: Rendered,
    nodes: usize,
    size: usize,
    image_size: usize,
    full: bool,
}

pub fn render(document: &Document, msg: &Variant) -> Rendered {
    let mut renderer = Renderer {
        out: Rendered::default(),
        nodes: 0,
        size: 0,
        image_size: 0,
        full: false,
    };
    let value = msg.get("payload");
    let mut names: Names = vec![("msg", Val::Ref(msg)), ("value", Val::of(value))];
    let mut tree = Vec::new();
    renderer.children(&document.nodes, &mut names, &mut tree);
    if renderer.full {
        let text = "esta template enseña demasiadas cosas: se corta";
        renderer.out.problems.insert(text.into());
    }
    renderer.out.tree = tree;
    renderer.out
}

/// El nombre de una propiedad de CSS: `backgroundColor` es `background-color`.
fn property(name: &str) -> Option<String> {
    let mut out = String::new();
    for c in name.trim().chars() {
        match c {
            'A'..='Z' if !name.starts_with("--") => {
                out.push('-');
                out.push(c.to_ascii_lowercase());
            }
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => out.push(c),
            _ => return None,
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Un valor de CSS que solo es un valor: no abre otra propiedad ni pide nada.
fn is_css_value(value: &str) -> bool {
    !value.contains([';', '{', '}', '<', '>', '\n']) && !value.contains("/*") && safe_css(value)
}

/// Las propiedades de un `style="…"`.
fn declarations(text: &str) -> Vec<(&str, &str)> {
    text.split(';')
        .filter(|part| !part.trim().is_empty())
        .map(|part| part.split_once(':').unwrap_or((part, "")))
        .collect()
}

/// Las clases de un `:class`: texto, lista u objeto con las que se ponen.
fn classes(value: &Variant, out: &mut Vec<String>) {
    match value {
        Variant::String(text) => out.extend(text.split_whitespace().map(str::to_string)),
        Variant::Array(items) => items.iter().for_each(|item| classes(item, out)),
        Variant::Object(map) => {
            for (name, on) in map {
                if Val::Ref(on).truthy() {
                    out.extend(name.split_whitespace().map(str::to_string));
                }
            }
        }
        _ => {}
    }
}

impl Renderer {
    /// Cuenta una cosa más; `false` si ya no cabe.
    fn room(&mut self, size: usize) -> bool {
        self.nodes += 1;
        self.size += size;
        self.full |= self.nodes > MAX_NODES || self.size > MAX_SIZE;
        !self.full
    }

    fn problem(&mut self, text: String) {
        if self.out.problems.len() < 20 {
            self.out.problems.insert(text);
        }
    }

    fn children<'a>(&mut self, nodes: &'a [Node], names: &mut Names<'a>, out: &mut Vec<Value>) {
        // Si ya ha salido alguno de los de un `v-if`.
        let mut taken = false;
        for node in nodes {
            if self.full {
                return;
            }
            let element = match node {
                Node::Text(pieces) => {
                    let text = self.text(pieces, names);
                    if !text.is_empty() && self.room(text.len()) {
                        // Dos textos seguidos son uno solo en la página.
                        if let Some(Value::String(last)) = out.last_mut() {
                            last.push_str(&text);
                        } else {
                            out.push(text.into());
                        }
                    }
                    continue;
                }
                Node::Element(element) => element,
            };
            let wanted = match &element.when {
                When::Always => true,
                When::If(condition) => eval(condition, names).truthy(),
                When::ElseIf(condition) => !taken && eval(condition, names).truthy(),
                When::Else => !taken,
            };
            taken = match element.when {
                When::ElseIf(_) | When::Else => taken || wanted,
                _ => wanted,
            };
            if !wanted {
                continue;
            }
            match &element.each {
                Some(each) => self.repeat(element, each, names, out),
                None => self.element(element, names, out),
            }
        }
    }

    fn text(&mut self, pieces: &[Piece], names: &Names) -> String {
        let mut out = String::new();
        for piece in pieces {
            match piece {
                Piece::Text(text) => out.push_str(text),
                Piece::Expr(expr) => {
                    let mut text = eval(expr, names).shown();
                    if let Some((end, _)) = text.char_indices().nth(MAX_CHARS) {
                        text.truncate(end);
                        text.push('…');
                    }
                    out.push_str(&text);
                }
            }
        }
        out
    }

    fn repeat<'a>(
        &mut self,
        element: &'a Element,
        each: &'a Each,
        names: &mut Names<'a>,
        out: &mut Vec<Value>,
    ) {
        let of = eval(&each.of, names);
        let length = names.len();
        // Cada vuelta: el valor, la clave y el índice.
        let mut turn = |this: &mut Self, values: [Val<'a>; 3]| {
            if this.room(0) {
                let given = each.names.iter().map(String::as_str).zip(values);
                names.extend(given);
                this.element(element, names, out);
                names.truncate(length);
            }
            !this.full
        };
        let number = |n: usize| Val::Number(n as f64);
        match of {
            Val::Ref(Variant::Array(items)) => {
                for (at, item) in items.iter().enumerate() {
                    if !turn(self, [Val::Ref(item), number(at), Val::Undefined]) {
                        return;
                    }
                }
            }
            Val::Ref(Variant::Object(map)) => {
                for (at, (key, value)) in map.iter().enumerate() {
                    let key = Val::Own(key.as_str().into());
                    if !turn(self, [Val::Ref(value), key, number(at)]) {
                        return;
                    }
                }
            }
            Val::Number(_) | Val::Ref(Variant::Number(_)) | Val::Own(Variant::Number(_)) => {
                // `n in 3` es 1, 2 y 3.
                let last = of.number().clamp(0.0, 1e9) as usize;
                for at in 0..last {
                    if !turn(self, [number(at + 1), number(at), Val::Undefined]) {
                        return;
                    }
                }
            }
            other => match other.into_variant() {
                Variant::Array(items) => {
                    for (at, item) in items.into_iter().enumerate() {
                        if !turn(self, [Val::Own(item), number(at), Val::Undefined]) {
                            return;
                        }
                    }
                }
                Variant::Object(map) => {
                    for (at, (key, value)) in map.into_iter().enumerate() {
                        let key = Val::Own(key.into());
                        if !turn(self, [Val::Own(value), key, number(at)]) {
                            return;
                        }
                    }
                }
                Variant::String(text) => {
                    for (at, c) in text.chars().enumerate() {
                        let c = Val::Own(c.to_string().into());
                        if !turn(self, [c, number(at), Val::Undefined]) {
                            return;
                        }
                    }
                }
                _ => {}
            },
        }
    }

    fn element<'a>(&mut self, element: &'a Element, names: &mut Names<'a>, out: &mut Vec<Value>) {
        if element.tag.is_empty() {
            return self.children(&element.children, names, out);
        }
        if !self.room(element.tag.len()) {
            return;
        }
        let mut made = Map::new();
        made.insert("tag".into(), json!(element.tag));
        let mut set = Map::new();
        let mut style = Map::new();
        let mut class = Vec::new();
        for (name, piece) in &element.attributes {
            let value = match piece {
                Piece::Text(text) => Val::Own(text.as_str().into()),
                Piece::Expr(expr) => eval(expr, names),
            };
            match (name.as_str(), piece) {
                ("class", _) => classes(&value.into_variant(), &mut class),
                ("style", Piece::Text(text)) => {
                    for (name, value) in declarations(text) {
                        self.declare(&mut style, name, value);
                    }
                }
                ("style", _) => self.style(&mut style, &value.into_variant()),
                ("src", _) => self.image(&mut made, &mut set, &value),
                ("href", _) => {
                    let href = value.text();
                    if value.is_missing() {
                    } else if is_link(&href) && self.room(href.len()) {
                        set.insert(name.clone(), json!(href));
                    } else {
                        let short: String = href.chars().take(80).collect();
                        self.problem(format!("la dirección «{short}» no se puede abrir"));
                    }
                }
                _ => {
                    let text = match piece {
                        Piece::Text(_) => Some(value.text()),
                        Piece::Expr(_) if FLAGS.contains(&name.as_str()) => {
                            let empty = value.text().is_empty();
                            (value.truthy() || empty).then(String::new)
                        }
                        Piece::Expr(_) => (!value.is_missing()).then(|| value.text()),
                    };
                    if let Some(text) = text
                        && text.len() <= MAX_CHARS
                        && self.room(text.len())
                    {
                        set.insert(name.clone(), json!(text));
                    }
                }
            }
        }
        if !class.is_empty() {
            let class = class.join(" ");
            if self.room(class.len()) {
                set.insert("class".into(), json!(class));
            }
        }
        if let Some(show) = &element.show
            && !eval(show, names).truthy()
        {
            style.insert("display".into(), json!("none"));
        }
        let mut inside = Vec::new();
        self.children(&element.children, names, &mut inside);
        for (key, part) in [("set", set), ("style", style)] {
            if !part.is_empty() {
                made.insert(key.into(), Value::Object(part));
            }
        }
        if !inside.is_empty() {
            made.insert("in".into(), inside.into());
        }
        out.push(Value::Object(made));
    }

    fn style(&mut self, style: &mut Map<String, Value>, value: &Variant) {
        match value {
            Variant::Null => {}
            Variant::Array(items) => items.iter().for_each(|item| self.style(style, item)),
            Variant::Object(map) => {
                for (name, value) in map {
                    let value = Val::Ref(value);
                    if !value.is_missing() {
                        self.declare(style, name, &value.text());
                    }
                }
            }
            // Un dato metido en medio podría añadir otras propiedades.
            _ => self.problem(
                ":style tiene que ser un objeto, como :style=\"{ color: msg.color }\"".into(),
            ),
        }
    }

    fn declare(&mut self, style: &mut Map<String, Value>, name: &str, value: &str) {
        let value = value.trim();
        match property(name) {
            _ if value.is_empty() => {}
            Some(name) if value.len() <= 1000 && is_css_value(value) => {
                if self.room(name.len() + value.len()) {
                    style.insert(name, json!(value));
                }
            }
            _ => {
                let short: String = format!("{}: {value}", name.trim())
                    .chars()
                    .take(80)
                    .collect();
                self.problem(format!("el estilo «{short}» no se pone"));
            }
        }
    }

    /// Una foto: solo la que va entera en la dirección.
    fn image(&mut self, made: &mut Map<String, Value>, set: &mut Map<String, Value>, value: &Val) {
        if value.is_missing() {
            return;
        }
        let text = value.text();
        let text = text.trim();
        let start = text.get(..11).unwrap_or_default();
        if !start.eq_ignore_ascii_case("data:image/") || !text.is_ascii() {
            let short: String = text.chars().take(80).collect();
            return self.problem(format!(
                "la imagen «{short}» no se enseña: tiene que ir en el mensaje, como data:image/…"
            ));
        }
        if text.len() > SMALL_IMAGE {
            let known = self.out.images.iter().position(|image| **image == *text);
            let at = match known {
                Some(at) => at,
                None if self.image_size + text.len() > MAX_IMAGES => {
                    return self.problem(format!(
                        "las fotos pasan de {} MB: no se enseñan todas",
                        MAX_IMAGES / 1_000_000
                    ));
                }
                None => {
                    self.image_size += text.len();
                    self.out.images.push(text.into());
                    self.out.images.len() - 1
                }
            };
            made.insert("image".into(), json!(at));
        } else if self.room(text.len()) {
            set.insert("src".into(), json!(text));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::markup::read;
    use super::*;
    use crate::variant;

    fn run(format: &str, payload: Variant) -> Rendered {
        render(&read(format), &variant!({"payload": null}).with(payload))
    }

    trait With {
        fn with(self, payload: Variant) -> Variant;
    }

    impl With for Variant {
        fn with(mut self, payload: Variant) -> Variant {
            if let Some(map) = self.as_object_mut() {
                map.insert("payload".into(), payload);
            }
            self
        }
    }

    /// El árbol como HTML, para leerlo mejor.
    fn html(tree: &[Value]) -> String {
        let mut out = String::new();
        for node in tree {
            let Value::Object(node) = node else {
                out.push_str(&node.as_str().unwrap_or_default().replace('<', "&lt;"));
                continue;
            };
            let tag = node["tag"].as_str().unwrap();
            out.push_str(&format!("<{tag}"));
            for (name, value) in node
                .get("set")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                out.push_str(&format!(" {name}=\"{}\"", value.as_str().unwrap()));
            }
            if let Some(style) = node.get("style").and_then(Value::as_object) {
                let each = style
                    .iter()
                    .map(|(name, value)| format!("{name}:{}", value.as_str().unwrap()));
                out.push_str(&format!(
                    " style=\"{}\"",
                    each.collect::<Vec<_>>().join(";")
                ));
            }
            let inside = node.get("in").and_then(Value::as_array);
            out.push_str(&format!(
                ">{}</{tag}>",
                html(inside.map_or(&[], Vec::as_slice))
            ));
        }
        out
    }

    fn shown(format: &str, payload: Variant) -> String {
        html(&run(format, payload).tree)
    }

    /// Los resultados son los de Vue 3.5 con las mismas plantillas.
    #[test]
    fn fills_like_vue() {
        let data = variant!({"on": true, "off": false, "zero": 0, "list": [{"n": "a", "v": 1}, {"n": "b", "v": 2}],
            "map": {"x": 10, "y": null}, "text": "<b>x</b>", "cls": "c d", "color": "red", "empty": []});
        for (format, expected) in [
            ("<p>{{ msg.payload.text }}</p>", "<p>&lt;b>x&lt;/b></p>"),
            (
                "<p>{{ value.zero }}{{ msg.payload.map.y }}{{ msg.nada }}</p>",
                "<p>0</p>",
            ),
            (
                "<p>a  \n b {{ 1 }} </p>\n<i>c</i> <i>d</i>",
                "<p>a b 1</p><i>c</i> <i>d</i>",
            ),
            ("<pre>a\n  b</pre>", "<pre>a\n  b</pre>"),
            (
                "<p v-if='value.off'>1</p><p v-else-if='value.on'>2</p><p v-else>3</p>",
                "<p>2</p>",
            ),
            (
                "<p v-if='value.off'>1</p><p v-else-if='value.zero'>2</p>\n<p v-else>3</p>",
                "<p>3</p>",
            ),
            (
                "<p v-if='value.on'>1</p><p v-else>2</p><p v-if='value.off'>3</p><p v-else>4</p>",
                "<p>1</p><p>4</p>",
            ),
            (
                "<i v-for='x in value.list'>{{ x.n }}{{ x.v }}</i>",
                "<i>a1</i><i>b2</i>",
            ),
            (
                "<i v-for='(x, i) in value.list'>{{ i }}{{ x.n }}</i>",
                "<i>0a</i><i>1b</i>",
            ),
            (
                "<i v-for='(v, k, i) in value.map'>{{ i }}{{ k }}{{ v }}</i>",
                "<i>0x10</i><i>1y</i>",
            ),
            ("<i v-for='n in 3'>{{ n }}</i>", "<i>1</i><i>2</i><i>3</i>"),
            ("<i v-for='c in \"ab\"'>{{ c }}</i>", "<i>a</i><i>b</i>"),
            (
                "<i v-for='x in value.empty'>x</i><i v-for='x in value.nada'>x</i>",
                "",
            ),
            (
                "<i v-for='x in [1, 2]'><b v-for='y in [3, 4]'>{{ x * y }}</b></i>",
                "<i><b>3</b><b>4</b></i><i><b>6</b><b>8</b></i>",
            ),
            (
                "<template v-for='x in value.list'><b>{{ x.n }}</b>,</template>",
                "<b>a</b>,<b>b</b>,",
            ),
            (
                "<i v-if='value.on' v-for='x in value.list'>{{ x.n }}</i><i v-else>no</i>",
                "<i>a</i><i>b</i>",
            ),
            (
                "<i class='a' :class=\"[value.cls, {e: value.on, f: value.off}]\">x</i>",
                "<i class=\"a c d e\">x</i>",
            ),
            (
                "<i style='margin: 1px' :style=\"{backgroundColor: value.color, width: value.list[1].v + 'px', height: null}\">x</i>",
                "<i style=\"margin:1px;background-color:red;width:2px\">x</i>",
            ),
            (
                "<i :title=\"`n: ${value.zero}`\" :hidden='value.off'>x</i>",
                "<i title=\"n: 0\">x</i>",
            ),
            (
                "<details :open='value.on'>x</details>",
                "<details open=\"\">x</details>",
            ),
            (
                "<i v-show='value.off'>x</i><i v-show='value.on'>y</i>",
                "<i style=\"display:none\">x</i><i>y</i>",
            ),
            ("<i v-text='value.cls'></i>", "<i>c d</i>"),
            ("{{ value.map }}", "{\n  \"x\": 10,\n  \"y\": null\n}"),
            (
                "<a :href=\"'/x/' + value.cls.slice(0, 1)\">x</a>",
                "<a href=\"/x/c\">x</a>",
            ),
            (
                "<td :colspan='value.list.length'>x</td>",
                "<td colspan=\"2\">x</td>",
            ),
        ] {
            assert_eq!(shown(format, data.clone()), expected, "{format}");
        }
    }

    #[test]
    fn a_message_cannot_add_anything_to_the_page() {
        let bad = [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            " javascript:alert(1)",
            "java\nscript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:x",
            "\u{1}javascript:x",
        ];
        for text in bad {
            let out = run("<a :href='value'>x</a><img :src='value'>", variant!(text));
            assert_eq!(html(&out.tree), "<a>x</a><img></img>", "{text}");
            assert_eq!(out.problems.len(), 2, "{text}");
        }
        for text in [
            "https://ejemplo.invalid/x.png",
            "//ejemplo.invalid/x",
            "blob:x",
            "/x.png",
            "data:image/png;base64,ñ",
        ] {
            assert_eq!(
                shown("<img :src='value'>", variant!(text)),
                "<img></img>",
                "{text}"
            );
        }
        for text in [
            "red; position: fixed",
            "url(https://ejemplo.invalid)",
            "URL (x)url(x)",
            "u\\72l(x)",
            "red}",
            "/*",
            "image-set('x' 1x)",
        ] {
            let out = run("<i :style='{color: value}'>x</i>", variant!(text));
            assert_eq!(html(&out.tree), "<i>x</i>", "{text}");
            assert_eq!(out.problems.len(), 1, "{text}");
        }
        for format in [
            "<i :style='value'>x</i>",
            "<i :style=\"'color:' + value\">x</i>",
        ] {
            assert_eq!(shown(format, variant!("red;position:fixed")), "<i>x</i>");
        }
        // Un nombre de propiedad también puede venir de un mensaje.
        assert_eq!(
            shown(
                "<i :style='value'>x</i>",
                variant!({"color:red;x": "1", "Color": "red"})
            ),
            "<i style=\"-color:red\">x</i>"
        );
        // Ni una plantilla ni HTML, ni aunque lo parezca.
        let text = "{{ msg }}<img src=x onerror=alert(1)>";
        let out = run("<p :title='value'>{{ value }}</p>", variant!(text));
        assert_eq!(
            out.tree,
            vec![json!({"tag": "p", "set": {"title": text}, "in": [text]})]
        );
    }

    #[test]
    fn photos_go_apart() {
        let small = "data:image/png;base64,AAAA";
        assert_eq!(
            shown("<img :src='value' alt='x'>", variant!(small)),
            format!("<img src=\"{small}\" alt=\"x\"></img>")
        );
        let photo = "A".repeat(50_000);
        let format = "<img v-for='n in 2' :src=\"'data:image/jpeg;base64,' + value\">";
        let out = run(format, variant!(photo));
        assert_eq!(
            out.tree,
            vec![
                json!({"tag": "img", "image": 0}),
                json!({"tag": "img", "image": 0})
            ]
        );
        assert_eq!(out.images.len(), 1);
        let huge = run(format, variant!("A".repeat(MAX_IMAGES)));
        assert_eq!((huge.images.len(), huge.problems.len()), (0, 1));
    }

    #[test]
    fn there_is_a_limit() {
        for (format, payload) in [
            ("<i v-for='n in 1000000000'>x</i>", variant!(1)),
            ("<i v-for='n in 1000000000'></i>", variant!(1)),
            (
                "<template v-for='n in 100000'><template v-for='m in 100000'></template></template>",
                variant!(1),
            ),
            (
                "<i v-for='n in 100' :title='value'>{{ value }}</i>",
                variant!("x".repeat(9000)),
            ),
        ] {
            let out = run(format, payload);
            assert_eq!(out.problems.len(), 1, "{format}");
            assert!(Value::Array(out.tree).to_string().len() < 2 * MAX_SIZE + 60 * MAX_NODES);
        }
        let long = shown("{{ value }}", variant!("ñ".repeat(20_000)));
        assert_eq!(long.chars().count(), MAX_CHARS + 1);
    }
}
