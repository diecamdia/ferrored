//! De texto XML a objeto. El texto lo recorre `quick-xml`, evento a evento;
//! aquí se comprueba lo que él deja pasar (nombres, atributos repetidos,
//! texto fuera de la raíz…) y se monta el objeto como lo hace `xml2js`.
//!
//! No se resuelven más entidades que las de HTML: las que declare el
//! documento (`<!ENTITY …>`) son un error, así que no hay expansión que
//! pueda llenar la memoria ni ficheros externos que leer.

use std::sync::OnceLock;

use anyhow::{Result, anyhow, bail};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use regex::Regex;

use super::MAX_DEPTH;
use super::entities::resolve;
use super::options::Options;
use crate::variant::{Object, Variant};

/// Un elemento abierto.
struct Open {
    name: String,
    /// Lo construido hasta ahora: el texto, los atributos y los hijos.
    object: Object,
    /// Tiene una sección CDATA: su texto cuenta aunque esté en blanco.
    cdata: bool,
}

/// Convierte un documento XML. Un texto en blanco da `null`.
pub(super) fn parse(text: &str, options: &Options) -> Result<Variant> {
    if text.trim().is_empty() {
        return Ok(Variant::Null);
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut reader = Reader::from_str(text);
    let config = reader.config_mut();
    config.check_comments = true;
    config.expand_empty_elements = true;
    let mut document = Document {
        options,
        open: Vec::new(),
        text: String::new(),
        doctype: false,
        started: false,
    };
    loop {
        let event = reader.read_event();
        let place = |e: anyhow::Error| {
            anyhow!("XML no válido: {e} (posición {})", reader.buffer_position())
        };
        let event = event.map_err(|e| place(e.into()))?;
        // Como xml2js, se termina al cerrar la raíz.
        if let Some(result) = document.event(event).map_err(place)? {
            return Ok(result);
        }
    }
}

/// El documento a medio leer.
struct Document<'a> {
    options: &'a Options,
    open: Vec<Open>,
    /// El texto seguido que todavía no se ha añadido a su elemento.
    text: String,
    /// Ya ha aparecido un `<!DOCTYPE …>`.
    doctype: bool,
    /// Ya se ha leído algo.
    started: bool,
}

impl Document<'_> {
    /// Devuelve el resultado cuando se cierra la raíz.
    fn event(&mut self, event: Event) -> Result<Option<Variant>> {
        let first = !std::mem::replace(&mut self.started, true);
        match event {
            Event::Text(text) => {
                let text = text.into_inner();
                if self.open.is_empty() && !text.chars().all(is_space) {
                    bail!("hay texto fuera del elemento raíz");
                }
                self.text.push_str(&line_ends(&text));
            }
            Event::GeneralRef(name) => {
                if self.open.is_empty() {
                    bail!("hay texto fuera del elemento raíz");
                }
                let value = entity(&name.into_inner())?;
                self.text.push_str(&value);
            }
            Event::CData(text) => {
                self.flush_text();
                if self.open.is_empty() {
                    bail!("hay una sección CDATA fuera del elemento raíz");
                }
                let text = line_ends(&text.into_inner());
                if !text.is_empty() {
                    self.add_text(&text);
                    if let Some(open) = self.open.last_mut() {
                        open.cdata = true;
                    }
                }
            }
            Event::Start(tag) => {
                self.flush_text();
                self.start(&tag)?;
            }
            Event::End(_) => {
                self.flush_text();
                return self.end();
            }
            Event::DocType(_) => {
                if self.doctype || !self.open.is_empty() {
                    bail!("la declaración DOCTYPE está fuera de sitio");
                }
                self.doctype = true;
            }
            Event::Comment(text) => {
                if !text.into_inner().is_empty() {
                    self.flush_text();
                }
            }
            Event::PI(instruction) => {
                if instruction.target().is_empty() {
                    bail!("hay una instrucción <? … ?> sin nombre");
                }
                self.flush_text();
            }
            Event::Decl(declaration) => {
                if !first {
                    bail!("la declaración <?xml …?> está fuera de sitio");
                }
                if !valid_declaration(&declaration) {
                    bail!("la declaración <?xml …?> no es válida");
                }
            }
            Event::Eof if self.open.is_empty() => bail!("no hay ningún elemento"),
            Event::Eof => bail!("faltan etiquetas de cierre"),
            // `expand_empty_elements` lo convierte en `Start` y `End`.
            Event::Empty(_) => bail!("elemento vacío inesperado"),
        }
        Ok(None)
    }

    fn start(&mut self, tag: &BytesStart) -> Result<()> {
        if self.open.len() >= MAX_DEPTH {
            bail!("hay más de {MAX_DEPTH} elementos anidados");
        }
        let options = self.options;
        let name = tag.name();
        let name = name.as_ref();
        check_name(name)?;
        let mut object = Object::new();
        object.insert(options.char_key.clone(), Variant::from(""));
        if !spaced_attributes(tag.attributes_raw()) {
            bail!("falta un espacio entre dos atributos");
        }
        let mut attributes = Object::new();
        // `quick-xml` busca los repetidos uno a uno; aquí basta con el mapa.
        let mut list = tag.attributes();
        for attribute in list.with_checks(false) {
            let attribute = attribute.map_err(|e| anyhow!("atributo no válido: {e}"))?;
            let name = attribute.key.as_ref();
            check_name(name)?;
            let value = attribute_value(&attribute.value)?;
            let repeated = attributes.insert(name.to_string(), Variant::String(value));
            if repeated.is_some() {
                bail!("el atributo «{name}» está repetido");
            }
        }
        if !options.ignore_attrs && !attributes.is_empty() {
            if options.merge_attrs {
                for (name, value) in attributes {
                    self.check_key(&name)?;
                    assign(&mut object, name, value, options.explicit_array);
                }
            } else {
                object.insert(options.attr_key.clone(), Variant::Object(attributes));
            }
        }
        let name = if options.normalize_tags {
            name.to_lowercase()
        } else {
            name.to_string()
        };
        self.open.push(Open {
            name,
            object,
            cdata: false,
        });
        Ok(())
    }

    fn end(&mut self) -> Result<Option<Variant>> {
        let options = self.options;
        let Some(Open {
            name,
            mut object,
            cdata,
        }) = self.open.pop()
        else {
            bail!("sobra una etiqueta de cierre");
        };
        let ordered = options.explicit_children && options.preserve_children_order;
        if ordered {
            object.insert("#name".into(), Variant::from(name.as_str()));
        }
        let mut empty = String::new();
        let mut value = None;
        if let Some(Variant::String(text)) = object.get_mut(&options.char_key) {
            if !cdata && text.trim().is_empty() {
                empty = std::mem::take(text);
                object.shift_remove(&options.char_key);
            } else {
                if options.trim {
                    *text = text.trim().to_string();
                }
                if options.normalize {
                    *text = normalized(text);
                }
                if object.len() == 1 && !options.explicit_charkey {
                    value = object.shift_remove(&options.char_key);
                }
            }
        }
        let mut value = match value {
            Some(text) => text,
            None if object.is_empty() => options.empty_tag.clone().unwrap_or(empty.into()),
            None => Variant::Object(object),
        };
        if options.explicit_children
            && !options.merge_attrs
            && let Variant::Object(object) = &mut value
        {
            if !ordered {
                let children = std::mem::take(object);
                *object = self.explicit_children(children);
            } else if let Some(parent) = self.open.last_mut() {
                push_child(&mut parent.object, &options.child_key, object.clone());
                object.shift_remove("#name");
                if object.len() == 1
                    && !options.explicit_charkey
                    && let Some(text) = object.shift_remove(&options.char_key)
                {
                    value = text;
                }
            }
        }
        if self.open.is_empty() {
            return Ok(Some(if options.explicit_root {
                Variant::Object(Object::from_iter([(name, value)]))
            } else {
                value
            }));
        }
        self.check_key(&name)?;
        if let Some(parent) = self.open.last_mut() {
            assign(&mut parent.object, name, value, options.explicit_array);
        }
        Ok(None)
    }

    /// Los hijos aparte, en su propia clave.
    fn explicit_children(&self, mut children: Object) -> Object {
        let options = self.options;
        let mut object = Object::new();
        if let Some(attributes) = children.shift_remove(&options.attr_key) {
            object.insert(options.attr_key.clone(), attributes);
        }
        if !options.chars_as_children
            && let Some(text) = children.shift_remove(&options.char_key)
        {
            object.insert(options.char_key.clone(), text);
        }
        if !children.is_empty() {
            object.insert(options.child_key.clone(), Variant::Object(children));
        }
        object
    }

    /// Un elemento con el nombre de la clave del texto lo pisaría.
    fn check_key(&self, name: &str) -> Result<()> {
        if name == self.options.char_key {
            bail!("«{name}» es la clave del texto: no puede ser también un elemento o un atributo");
        }
        Ok(())
    }

    fn flush_text(&mut self) {
        if !self.text.is_empty() {
            let text = std::mem::take(&mut self.text);
            self.add_text(&text);
        }
    }

    fn add_text(&mut self, text: &str) {
        let options = self.options;
        let Some(open) = self.open.last_mut() else {
            return;
        };
        if let Some(Variant::String(all)) = open.object.get_mut(&options.char_key) {
            all.push_str(text);
        }
        let as_child = options.explicit_children
            && options.preserve_children_order
            && options.chars_as_children
            && (options.include_white_chars || !text.trim().is_empty());
        if as_child {
            let text = if options.normalize {
                normalized(text)
            } else {
                text.to_string()
            };
            let child = Object::from_iter([
                ("#name".to_string(), Variant::from("__text__")),
                (options.char_key.clone(), Variant::String(text)),
            ]);
            push_child(&mut open.object, &options.child_key, child);
        }
    }
}

/// Si el contenido de `<?xml …?>` cumple la norma.
fn valid_declaration(content: &str) -> bool {
    static SHAPE: OnceLock<Option<Regex>> = OnceLock::new();
    let shape = SHAPE.get_or_init(|| {
        Regex::new(concat!(
            r#"(?-u)^xml\s+version\s*=\s*("1\.[0-9]+"|'1\.[0-9]+')"#,
            r#"(\s+encoding\s*=\s*("[A-Za-z][A-Za-z0-9._-]*"|'[A-Za-z][A-Za-z0-9._-]*'))?"#,
            r#"(\s+standalone\s*=\s*("(yes|no)"|'(yes|no)'))?\s*$"#,
        ))
        .ok()
    });
    shape.as_ref().is_some_and(|shape| shape.is_match(content))
}

/// Si detrás del valor de cada atributo hay un espacio o nada más.
fn spaced_attributes(raw: &str) -> bool {
    let mut quote = None;
    let mut closed = false;
    for c in raw.chars() {
        if closed && !is_space(c) {
            return false;
        }
        closed = quote == Some(c);
        if closed {
            quote = None;
        } else if quote.is_none() && matches!(c, '"' | '\'') {
            quote = Some(c);
        }
    }
    true
}

/// Añade un hijo o un atributo: los repetidos van en un array.
fn assign(object: &mut Object, name: String, value: Variant, explicit_array: bool) {
    match object.get_mut(&name) {
        None if explicit_array => {
            object.insert(name, Variant::Array(vec![value]));
        }
        None => {
            object.insert(name, value);
        }
        Some(Variant::Array(items)) => items.push(value),
        Some(other) => {
            let first = std::mem::take(other);
            *other = Variant::Array(vec![first, value]);
        }
    }
}

fn push_child(parent: &mut Object, key: &str, child: Object) {
    let children = parent
        .entry(key.to_string())
        .or_insert_with(|| Variant::Array(Vec::new()));
    if let Variant::Array(items) = children {
        items.push(Variant::Object(child));
    }
}

/// El texto con cada serie de espacios en uno solo, sin los de los extremos.
fn normalized(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.trim().chars().peekable();
    while let Some(c) = chars.next() {
        // Un espacio suelto se queda como está, aunque sea un salto de línea.
        if c.is_whitespace() && chars.peek().is_some_and(|n| n.is_whitespace()) {
            while chars.next_if(|n| n.is_whitespace()).is_some() {}
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

/// Los finales de línea, siempre como `\n` (lo pide la norma de XML).
fn line_ends(text: &str) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.to_string()
    }
}

/// El valor de un atributo: los espacios, normalizados, y las entidades,
/// resueltas.
fn attribute_value(raw: &str) -> Result<String> {
    let raw = line_ends(raw).replace(['\n', '\t'], " ");
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw.as_str();
    while let Some((before, after)) = rest.split_once('&') {
        let Some((name, after)) = after.split_once(';') else {
            bail!("hay un «&» que no es el principio de una entidad");
        };
        out.push_str(before);
        out.push_str(&entity(name)?);
        rest = after;
    }
    out.push_str(rest);
    Ok(out)
}

/// El valor de `&nombre;`: un carácter por su número o una entidad de HTML,
/// como en `sax`, el lector de `xml2js`.
fn entity(name: &str) -> Result<String> {
    if let Some(number) = name.strip_prefix('#') {
        let (digits, radix) = match number.strip_prefix(['x', 'X']) {
            Some(digits) => (digits, 16),
            None => (number, 10),
        };
        let valid = !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix));
        return u32::from_str_radix(digits, radix)
            .ok()
            .filter(|_| valid)
            .and_then(char::from_u32)
            .filter(|c| is_xml_char(*c))
            .map(String::from)
            .ok_or_else(|| anyhow!("la entidad «&{name};» no es un carácter válido"));
    }
    resolve(name)
        .or_else(|| resolve(&name.to_lowercase()))
        .map(String::from)
        .ok_or_else(|| anyhow!("la entidad «&{name};» no se conoce"))
}

/// Los espacios de XML.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

/// Los caracteres que admite XML 1.0.
pub(super) fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | ' '..='\u{fffd}' | '\u{10000}'..)
}

/// Falla si un nombre de elemento o de atributo no vale en XML.
pub(super) fn check_name(name: &str) -> Result<()> {
    let start = |c: char| {
        matches!(c, ':' | '_' | 'A'..='Z' | 'a'..='z' | '\u{c0}'..='\u{d6}' | '\u{d8}'..='\u{f6}'
            | '\u{f8}'..='\u{2ff}' | '\u{370}'..='\u{37d}' | '\u{37f}'..='\u{1fff}'
            | '\u{200c}'..='\u{200d}' | '\u{2070}'..='\u{218f}' | '\u{2c00}'..='\u{2fef}'
            | '\u{3001}'..='\u{d7ff}' | '\u{f900}'..='\u{fdcf}' | '\u{fdf0}'..='\u{fffd}'
            | '\u{10000}'..='\u{effff}')
    };
    let body = |c: char| {
        start(c)
            || matches!(c, '-' | '.' | '0'..='9' | '\u{b7}' | '\u{300}'..='\u{36f}'
                | '\u{203f}'..='\u{2040}')
    };
    let mut chars = name.chars();
    if chars.next().is_some_and(start) && chars.all(body) {
        Ok(())
    } else {
        bail!("«{name}» no es un nombre válido en XML")
    }
}
