//! De objeto a texto XML, como el `Builder` de `xml2js`: los atributos salen
//! de `$`, el texto de `_`, cada clave es un elemento y cada elemento de un
//! array se repite con el nombre de su clave.

use anyhow::{Result, bail};

use super::MAX_DEPTH;
use super::options::{Options, Output};
use super::parser::{check_name, is_xml_char};
use crate::value::to_js_string;
use crate::variant::{Object, Variant};

/// Un elemento que hay que escribir, con el texto ya escapado.
struct Element {
    name: String,
    attributes: Vec<(String, String)>,
    children: Vec<Child>,
}

enum Child {
    Text(String),
    Element(Element),
}

/// Escribe un objeto (o un array) como documento XML.
pub(super) fn build(value: &Variant, options: &Options) -> Result<String> {
    let builder = Builder { options };
    if matches!(value, Variant::Array(items) if items.len() == 1) && options.root_name == "root" {
        // xml2js tomaría su índice, el 0, como nombre de la raíz.
        bail!("un array de un solo elemento no tiene nombre para la raíz");
    }
    // Con una sola clave, esa es la raíz, salvo que se elija otro nombre.
    let single = value
        .as_object()
        .filter(|map| map.len() == 1 && options.root_name == "root")
        .and_then(Object::first);
    let (name, value) = match single {
        Some((name, value)) => (name.as_str(), value),
        None => (options.root_name.as_str(), value),
    };
    let mut root = builder.element(name)?;
    builder.fill(&mut root, value, 1)?;

    let mut out = String::new();
    if !options.headless {
        let declaration = &options.declaration;
        out += &format!("<?xml version=\"{}\"", declaration.version);
        if let Some(encoding) = &declaration.encoding {
            out += &format!(" encoding=\"{encoding}\"");
        }
        if let Some(standalone) = declaration.standalone {
            let standalone = if standalone { "yes" } else { "no" };
            out += &format!(" standalone=\"{standalone}\"");
        }
        out += "?>";
        if options.output.pretty {
            out += &options.output.newline;
        }
    }
    write(&root, &options.output, 0, &mut out);
    Ok(out)
}

struct Builder<'a> {
    options: &'a Options,
}

impl Builder<'_> {
    fn element(&self, name: &str) -> Result<Element> {
        check_name(name)?;
        Ok(Element {
            name: name.to_string(),
            attributes: Vec::new(),
            children: Vec::new(),
        })
    }

    /// Añade a un elemento lo que hay en un valor.
    fn fill(&self, element: &mut Element, value: &Variant, depth: usize) -> Result<()> {
        if depth > MAX_DEPTH {
            bail!("hay más de {MAX_DEPTH} elementos anidados");
        }
        match value {
            Variant::Null => {}
            Variant::Array(items) => {
                // Un array suelto: cada clave de sus objetos es un elemento.
                for item in items {
                    match item {
                        Variant::Object(map) => {
                            for (name, value) in map {
                                self.child(element, name, value, depth)?;
                            }
                        }
                        Variant::Null | Variant::Bool(_) | Variant::Number(_) => {}
                        Variant::String(text) if text.is_empty() => {}
                        Variant::Array(items) if items.is_empty() => {}
                        _ => bail!("un array sin clave solo puede tener objetos"),
                    }
                }
            }
            Variant::Object(map) => {
                for (name, value) in map {
                    if *name == self.options.attr_key {
                        self.attributes(element, value)?;
                    } else if *name == self.options.char_key {
                        element.children.push(Child::Text(self.text(value)?));
                    } else if let Variant::Array(items) = value {
                        for item in items {
                            self.child(element, name, item, depth)?;
                        }
                    } else {
                        self.child(element, name, value, depth)?;
                    }
                }
            }
            text => element.children.push(Child::Text(self.text(text)?)),
        }
        Ok(())
    }

    fn child(
        &self,
        element: &mut Element,
        name: &str,
        value: &Variant,
        depth: usize,
    ) -> Result<()> {
        let mut child = self.element(name)?;
        self.fill(&mut child, value, depth + 1)?;
        element.children.push(Child::Element(child));
        Ok(())
    }

    fn attributes(&self, element: &mut Element, value: &Variant) -> Result<()> {
        match value {
            Variant::Object(attributes) => {
                for (name, value) in attributes {
                    if value.is_null() {
                        continue;
                    }
                    check_name(name)?;
                    let value = escape_attribute(&scalar(value)?);
                    element
                        .attributes
                        .push((name.clone(), self.checked(value)?));
                }
            }
            Variant::Array(items) if !items.is_empty() => {
                bail!("los atributos tienen que ir en un objeto");
            }
            // Como en xml2js, si no es un objeto no hay atributos.
            _ => {}
        }
        Ok(())
    }

    fn text(&self, value: &Variant) -> Result<String> {
        let text = scalar(value)?;
        if self.options.cdata && value.is_string() && text.contains(['&', '<', '>']) {
            let text = text.replace("]]>", "]]]]><![CDATA[>");
            return self.checked(format!("<![CDATA[{text}]]>"));
        }
        self.checked(
            text.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('\r', "&#xD;"),
        )
    }

    /// Falla si hay algún carácter que XML no admite.
    fn checked(&self, text: String) -> Result<String> {
        // XML 1.1 también admite casi todos los de control.
        let any = self.options.declaration.version != "1.0";
        let valid =
            |c: char| is_xml_char(c) || (any && !matches!(c, '\0' | '\u{fffe}'..='\u{ffff}'));
        match text.chars().find(|c| !valid(*c)) {
            Some(c) => bail!("el carácter {c:?} no se puede escribir en XML"),
            None => Ok(text),
        }
    }
}

/// Un valor suelto como texto.
fn scalar(value: &Variant) -> Result<String> {
    match value {
        Variant::Null | Variant::Array(_) | Variant::Object(_) => {
            bail!("un texto o un atributo de XML no puede ser un objeto, un array ni nulo")
        }
        value => Ok(to_js_string(value)),
    }
}

fn escape_attribute(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
        .replace('\t', "&#x9;")
        .replace('\n', "&#xA;")
        .replace('\r', "&#xD;")
}

/// Escribe un elemento. Con `pretty`, cada hijo va en su línea, salvo un
/// texto que sea el único.
fn write(element: &Element, output: &Output, level: usize, out: &mut String) {
    let indent = |out: &mut String, level: usize| {
        if output.pretty {
            out.extend(std::iter::repeat_n(output.indent.as_str(), level));
        }
    };
    let end_line = |out: &mut String| {
        if output.pretty {
            *out += &output.newline;
        }
    };
    indent(out, level);
    *out += &format!("<{}", element.name);
    for (name, value) in &element.attributes {
        *out += &format!(" {name}=\"{value}\"");
    }
    let empty = |child: &Child| matches!(child, Child::Text(text) if text.is_empty());
    if element.children.iter().all(empty) {
        if output.allow_empty {
            *out += &format!("></{}>", element.name);
        } else {
            *out += "/>";
        }
    } else if let [Child::Text(text)] = element.children.as_slice() {
        *out += &format!(">{text}</{}>", element.name);
    } else {
        out.push('>');
        end_line(out);
        for child in &element.children {
            match child {
                Child::Text(text) => {
                    indent(out, level + 1);
                    *out += text;
                    end_line(out);
                }
                Child::Element(child) => write(child, output, level + 1, out),
            }
        }
        indent(out, level);
        *out += &format!("</{}>", element.name);
    }
    if level > 0 {
        end_line(out);
    }
}
