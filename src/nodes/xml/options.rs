//! Las opciones de `xml2js` que pueden llegar en `msg.options`.

use anyhow::{Result, bail};

use crate::msg::Msg;
use crate::variant::{Object, Variant};

/// Las opciones de los dos sentidos, con los valores por defecto de xml2js.
pub(super) struct Options {
    pub(super) attr_key: String,
    pub(super) char_key: String,
    pub(super) child_key: String,
    pub(super) explicit_charkey: bool,
    pub(super) trim: bool,
    pub(super) normalize: bool,
    pub(super) normalize_tags: bool,
    pub(super) explicit_array: bool,
    pub(super) ignore_attrs: bool,
    pub(super) merge_attrs: bool,
    pub(super) explicit_root: bool,
    pub(super) explicit_children: bool,
    pub(super) preserve_children_order: bool,
    pub(super) chars_as_children: bool,
    pub(super) include_white_chars: bool,
    /// Lo que vale un elemento vacío, si no es su texto.
    pub(super) empty_tag: Option<Variant>,
    pub(super) root_name: String,
    pub(super) declaration: Declaration,
    pub(super) headless: bool,
    pub(super) cdata: bool,
    pub(super) output: Output,
}

/// La línea `<?xml … ?>`.
pub(super) struct Declaration {
    pub(super) version: String,
    pub(super) encoding: Option<String>,
    pub(super) standalone: Option<bool>,
}

/// Cómo se escribe el XML (`renderOpts`).
pub(super) struct Output {
    pub(super) pretty: bool,
    pub(super) indent: String,
    pub(super) newline: String,
    /// `<a></a>` en vez de `<a/>`.
    pub(super) allow_empty: bool,
}

impl Output {
    /// Todo seguido: lo que hace Node-RED si no hay `msg.options`.
    pub(super) fn compact() -> Self {
        Output {
            pretty: false,
            indent: "  ".to_string(),
            newline: "\n".to_string(),
            allow_empty: false,
        }
    }
}

impl Default for Options {
    fn default() -> Self {
        Options {
            attr_key: "$".to_string(),
            char_key: "_".to_string(),
            child_key: "$$".to_string(),
            explicit_charkey: false,
            trim: false,
            normalize: false,
            normalize_tags: false,
            explicit_array: true,
            ignore_attrs: false,
            merge_attrs: false,
            explicit_root: true,
            explicit_children: false,
            preserve_children_order: false,
            chars_as_children: false,
            include_white_chars: false,
            empty_tag: None,
            root_name: "root".to_string(),
            declaration: Declaration {
                version: "1.0".to_string(),
                encoding: Some("UTF-8".to_string()),
                standalone: Some(true),
            },
            headless: false,
            cdata: false,
            output: Output {
                pretty: true,
                ..Output::compact()
            },
        }
    }
}

fn boolean(name: &str, value: &Variant) -> Result<bool> {
    match value {
        Variant::Bool(b) => Ok(*b),
        Variant::Null => Ok(false),
        _ => bail!("msg.options.{name} tiene que ser un booleano"),
    }
}

fn text(name: &str, value: &Variant) -> Result<String> {
    match value {
        Variant::String(s) => Ok(s.clone()),
        _ => bail!("msg.options.{name} tiene que ser un texto"),
    }
}

fn object<'a>(name: &str, value: &'a Variant) -> Result<&'a Object> {
    match value {
        Variant::Object(map) => Ok(map),
        _ => bail!("msg.options.{name} tiene que ser un objeto"),
    }
}

impl Options {
    /// Las de `msg.options`, si es un objeto. Las que no existen o no están
    /// soportadas son un error.
    pub(super) fn from_msg(msg: &Msg) -> Result<Self> {
        let mut options = Options::default();
        let Some(Variant::Object(given)) = msg.get("options") else {
            return Ok(options);
        };
        for (name, value) in given {
            match name.as_str() {
                "attrkey" => options.attr_key = text(name, value)?,
                "charkey" => options.char_key = text(name, value)?,
                "childkey" => options.child_key = text(name, value)?,
                "explicitCharkey" => options.explicit_charkey = boolean(name, value)?,
                "trim" => options.trim = boolean(name, value)?,
                "normalize" => options.normalize = boolean(name, value)?,
                "normalizeTags" => options.normalize_tags = boolean(name, value)?,
                "explicitArray" => options.explicit_array = boolean(name, value)?,
                "ignoreAttrs" => options.ignore_attrs = boolean(name, value)?,
                "mergeAttrs" => options.merge_attrs = boolean(name, value)?,
                "explicitRoot" => options.explicit_root = boolean(name, value)?,
                "explicitChildren" => options.explicit_children = boolean(name, value)?,
                "preserveChildrenOrder" => {
                    options.preserve_children_order = boolean(name, value)?;
                }
                "charsAsChildren" => options.chars_as_children = boolean(name, value)?,
                "includeWhiteChars" => options.include_white_chars = boolean(name, value)?,
                "emptyTag" => {
                    options.empty_tag = Some(value.clone()).filter(|v| v.as_str() != Some(""));
                }
                "rootName" => options.root_name = text(name, value)?,
                "xmldec" => options.declaration = declaration(value)?,
                "headless" => options.headless = boolean(name, value)?,
                "cdata" => options.cdata = boolean(name, value)?,
                "renderOpts" => options.output = output(value)?,
                // No cambian el resultado.
                "async" | "chunkSize" | "allowSurrogateChars" => {}
                "strict" if boolean(name, value)? => {}
                // Funciones de JavaScript, que no caben en un mensaje, y lo
                // que no está hecho: solo con su valor por defecto.
                "validator"
                | "attrNameProcessors"
                | "attrValueProcessors"
                | "tagNameProcessors"
                | "valueProcessors"
                | "doctype"
                | "xmlns"
                    if matches!(value, Variant::Null | Variant::Bool(false)) => {}
                _ => bail!("msg.options.{name} no está soportado todavía"),
            }
        }
        Ok(options)
    }
}

fn declaration(value: &Variant) -> Result<Declaration> {
    let mut declaration = Declaration {
        version: "1.0".to_string(),
        encoding: None,
        standalone: None,
    };
    for (name, value) in object("xmldec", value)? {
        match name.as_str() {
            "version" => declaration.version = text("xmldec.version", value)?,
            "encoding" if value.is_null() => {}
            "encoding" => declaration.encoding = Some(text("xmldec.encoding", value)?),
            "standalone" if value.is_null() => {}
            "standalone" => declaration.standalone = Some(boolean("xmldec.standalone", value)?),
            _ => bail!("msg.options.xmldec.{name} no está soportado todavía"),
        }
    }
    let digits = declaration.version.strip_prefix("1.").unwrap_or_default();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        bail!("versión de XML no válida: «{}»", declaration.version);
    }
    if let Some(encoding) = &declaration.encoding {
        let valid = encoding.starts_with(|c: char| c.is_ascii_alphabetic())
            && encoding
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
        if !valid {
            bail!("codificación de XML no válida: «{encoding}»");
        }
    }
    Ok(declaration)
}

fn output(value: &Variant) -> Result<Output> {
    let mut output = Output::compact();
    for (name, value) in object("renderOpts", value)? {
        match name.as_str() {
            "pretty" => output.pretty = boolean("renderOpts.pretty", value)?,
            "indent" => output.indent = text("renderOpts.indent", value)?,
            "newline" => output.newline = text("renderOpts.newline", value)?,
            "allowEmpty" => output.allow_empty = boolean("renderOpts.allowEmpty", value)?,
            _ => bail!("msg.options.renderOpts.{name} no está soportado todavía"),
        }
    }
    Ok(output)
}
