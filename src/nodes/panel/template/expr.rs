//! Las expresiones de una `ui-template`, como `msg.payload.temp > 30 ? 'alta' :
//! 'normal'`: la parte de JavaScript que solo calcula un valor. Las evalúa
//! ferrored, sin ningún motor de JavaScript: no pueden asignar, ni llamar a otra
//! cosa que [`METHODS`] y [`GLOBALS`], ni ver nada que no sea el mensaje.
//!
//! Lo que falta vale `undefined`, también dentro de algo que falta: en Vue sería
//! un error.

use std::cmp::Ordering;

use anyhow::{Result, bail};
use serde_json::Value as Json;

use crate::value::{loose_eq, to_js_string};
use crate::variant::{Object, Variant};

/// Lo que se puede llamar en un texto, un número o un array.
const METHODS: &[&str] = &[
    "toFixed",
    "toString",
    "toUpperCase",
    "toLowerCase",
    "trim",
    "slice",
    "includes",
    "startsWith",
    "endsWith",
    "indexOf",
    "split",
    "join",
    "replace",
    "padStart",
    "padEnd",
];
/// Las funciones sueltas.
const GLOBALS: &[&str] = &[
    "Number",
    "String",
    "Boolean",
    "Math.round",
    "Math.floor",
    "Math.ceil",
    "Math.trunc",
    "Math.abs",
    "Math.min",
    "Math.max",
    "Object.keys",
    "Object.values",
    "JSON.stringify",
];
/// Paréntesis unos dentro de otros, como mucho.
const MAX_DEPTH: usize = 40;
/// Lo que pueden rellenar `padStart` y `padEnd`.
const MAX_PAD: usize = 1000;

/// Una expresión ya leída.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Const(Option<Variant>),
    Name(String),
    Member(Box<Expr>, Box<Expr>),
    /// Un método, con aquello de lo que es y sus argumentos.
    Method(Box<Expr>, String, Vec<Expr>),
    Global(String, Vec<Expr>),
    Unary(&'static str, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Choose(Box<Expr>, Box<Expr>, Box<Expr>),
    Array(Vec<Expr>),
    Object(Vec<(Expr, Expr)>),
    /// Un texto entre acentos graves, con sus `${…}`.
    Text(Vec<Expr>),
}

/// Un valor: `undefined`, un número que puede ser NaN o cualquier otro.
#[derive(Debug, Clone)]
pub enum Val<'a> {
    Undefined,
    Number(f64),
    Ref(&'a Variant),
    Own(Variant),
}

/// Los nombres que ve una expresión.
pub type Names<'a> = Vec<(&'a str, Val<'a>)>;

const SYMBOLS: &[&str] = &[
    "===", "!==", "&&", "||", "??", "?.", "==", "!=", "<=", ">=", "(", ")", "[", "]", "{", "}",
    "?", ":", ",", ".", "+", "-", "*", "/", "%", "<", ">", "!",
];

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Text(String),
    Name(String),
    Symbol(&'static str),
    /// Trozos de texto y de expresión, alternos.
    Template(Vec<Expr>),
}

struct Parser<'a> {
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
    names: &'a [String],
}

/// Lee una expresión que puede usar estos nombres.
pub fn parse(text: &str, names: &[String]) -> Result<Expr> {
    parse_at(text, names, 0)
}

fn parse_at(text: &str, names: &[String], depth: usize) -> Result<Expr> {
    let mut parser = Parser {
        tokens: tokens(text, names, depth)?,
        at: 0,
        depth,
        names,
    };
    let expr = parser.expression()?;
    match parser.tokens.get(parser.at) {
        None => Ok(expr),
        Some(Token::Symbol(symbol)) => bail!("sobra «{symbol}»"),
        Some(Token::Name(name)) => bail!("sobra «{name}»"),
        Some(_) => bail!("sobra algo al final"),
    }
}

fn tokens(text: &str, names: &[String], depth: usize) -> Result<Vec<Token>> {
    let mut found = Vec::new();
    let mut rest = text.trim_start();
    while let Some(first) = rest.chars().next() {
        let next;
        if first.is_ascii_digit()
            || first == '.' && rest[1..].starts_with(|c: char| c.is_ascii_digit())
        {
            let end = number_end(rest);
            let Ok(number) = rest[..end].parse() else {
                bail!("«{}» no es un número", &rest[..end]);
            };
            found.push(Token::Number(number));
            next = end;
        } else if first == '"' || first == '\'' {
            let (text, used) = quoted(&rest[1..], first)?;
            found.push(Token::Text(text));
            next = used + 1;
        } else if first == '`' {
            let (parts, used) = template(&rest[1..], names, depth)?;
            found.push(Token::Template(parts));
            next = used + 1;
        } else if first.is_alphabetic() || first == '_' || first == '$' {
            let end = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
                .unwrap_or(rest.len());
            found.push(Token::Name(rest[..end].to_string()));
            next = end;
        } else if let Some(symbol) = SYMBOLS.iter().find(|s| rest.starts_with(**s)) {
            // `a ?.5 : b` es un condicional.
            let number = *symbol == "?." && rest[2..].starts_with(|c: char| c.is_ascii_digit());
            let symbol = if number { "?" } else { symbol };
            found.push(Token::Symbol(symbol));
            next = symbol.len();
        } else {
            bail!("«{first}» no está soportado");
        }
        rest = rest[next..].trim_start();
    }
    Ok(found)
}

/// Dónde acaba un número como `1`, `.5` o `1.5e3`.
fn number_end(text: &str) -> usize {
    let digits = |from: usize| {
        let rest = &text[from..];
        from + (rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len())
    };
    let mut end = digits(0);
    if text[end..].starts_with('.') {
        end = digits(end + 1);
    }
    if text[end..].starts_with(['e', 'E']) {
        let sign = usize::from(text[end + 1..].starts_with(['+', '-']));
        let after = digits(end + 1 + sign);
        if after > end + 1 + sign {
            end = after;
        }
    }
    end
}

/// Lo que dice una barra invertida; y cuántos bytes ocupa lo que va detrás.
fn escaped(rest: &str) -> Result<(Option<char>, usize)> {
    let Some(c) = rest.chars().next() else {
        bail!("falta cerrar un texto");
    };
    let code = |from: usize, to: usize| -> Result<(Option<char>, usize)> {
        let code = rest
            .get(from..to)
            .and_then(|c| u32::from_str_radix(c, 16).ok());
        match code.and_then(char::from_u32) {
            Some(c) => Ok((Some(c), to)),
            None => bail!("«\\{}» no está soportado", &rest[..1]),
        }
    };
    Ok(match c {
        'n' => (Some('\n'), 1),
        't' => (Some('\t'), 1),
        'r' => (Some('\r'), 1),
        'u' => code(1, 5)?,
        'x' => code(1, 3)?,
        '\n' => (None, 1),
        other => (Some(other), other.len_utf8()),
    })
}

/// Un texto hasta su comilla de cierre, y lo que ocupa con ella.
fn quoted(text: &str, quote: char) -> Result<(String, usize)> {
    let mut out = String::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        at += c.len_utf8();
        if c == quote {
            return Ok((out, at));
        }
        if c == '\\' {
            let (c, used) = escaped(&text[at..])?;
            out.extend(c);
            at += used;
        } else {
            out.push(c);
        }
    }
    bail!("falta cerrar un texto")
}

fn template(text: &str, names: &[String], depth: usize) -> Result<(Vec<Expr>, usize)> {
    if depth >= MAX_DEPTH {
        bail!("es demasiado enrevesada");
    }
    let mut parts = Vec::new();
    let mut plain = String::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        at += c.len_utf8();
        if c == '`' {
            parts.push(Expr::Const(Some(plain.into())));
            return Ok((parts, at));
        }
        if c == '\\' {
            let (c, used) = escaped(&text[at..])?;
            plain.extend(c);
            at += used;
        } else if c == '$' && text[at..].starts_with('{') {
            let inside = &text[at + 1..];
            let end = closing(inside)?;
            parts.push(Expr::Const(Some(std::mem::take(&mut plain).into())));
            parts.push(parse_at(&inside[..end], names, depth + 1)?);
            at += end + 2;
        } else {
            plain.push(c);
        }
    }
    bail!("falta cerrar un texto")
}

/// Dónde está la llave que cierra, saltando los textos.
fn closing(text: &str) -> Result<usize> {
    let mut open = 0;
    let mut quote = None;
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match (quote, c) {
            (Some(_), '\\') => drop(chars.next()),
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '{') => open += 1,
            (None, '}') if open == 0 => return Ok(at),
            (None, '}') => open -= 1,
            _ => {}
        }
    }
    bail!("falta cerrar «${{»")
}

impl Parser<'_> {
    fn peek(&self, symbol: &str) -> bool {
        matches!(self.tokens.get(self.at), Some(Token::Symbol(s)) if *s == symbol)
    }

    fn take(&mut self, symbol: &str) -> bool {
        let found = self.peek(symbol);
        self.at += usize::from(found);
        found
    }

    fn expect(&mut self, symbol: &str) -> Result<()> {
        if !self.take(symbol) {
            bail!("falta «{symbol}»");
        }
        Ok(())
    }

    fn expression(&mut self) -> Result<Expr> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            bail!("es demasiado enrevesada");
        }
        let condition = self.binary(0)?;
        let found = if self.take("?") {
            let yes = self.expression()?;
            self.expect(":")?;
            let no = self.expression()?;
            Expr::Choose(condition.into(), yes.into(), no.into())
        } else {
            condition
        };
        self.depth -= 1;
        Ok(found)
    }

    fn binary(&mut self, level: usize) -> Result<Expr> {
        const LEVELS: &[&[&str]] = &[
            &["??", "||"],
            &["&&"],
            &["===", "!==", "==", "!="],
            &["<=", ">=", "<", ">"],
            &["+", "-"],
            &["*", "/", "%"],
        ];
        let Some(symbols) = LEVELS.get(level) else {
            return self.unary();
        };
        let mut left = self.binary(level + 1)?;
        let mut count = 0;
        while let Some(Token::Symbol(symbol)) = self.tokens.get(self.at)
            && symbols.contains(symbol)
        {
            let symbol = *symbol;
            self.at += 1;
            count += 1;
            if count > 200 {
                bail!("es demasiado larga");
            }
            let right = self.binary(level + 1)?;
            left = Expr::Binary(symbol, left.into(), right.into());
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr> {
        let mut symbols = Vec::new();
        while let Some(Token::Symbol(symbol)) = self.tokens.get(self.at)
            && ["!", "-", "+"].contains(symbol)
        {
            symbols.push(*symbol);
            self.at += 1;
            if symbols.len() > MAX_DEPTH {
                bail!("es demasiado enrevesada");
            }
        }
        let value = self.postfix()?;
        let wrap = |value: Expr, symbol| Expr::Unary(symbol, value.into());
        Ok(symbols.into_iter().rev().fold(value, wrap))
    }

    fn postfix(&mut self) -> Result<Expr> {
        let mut value = self.primary()?;
        let mut count = 0;
        loop {
            count += 1;
            if count > 100 {
                bail!("es demasiado larga");
            }
            if self.take("?.") || self.take(".") {
                if self.take("[") {
                    value = self.index(value)?;
                    continue;
                }
                let Some(Token::Name(name)) = self.tokens.get(self.at).cloned() else {
                    bail!("falta un nombre detrás de «.»");
                };
                self.at += 1;
                if !self.take("(") {
                    value = Expr::Member(value.into(), Expr::Const(Some(name.into())).into());
                } else if METHODS.contains(&name.as_str()) {
                    value = Expr::Method(value.into(), name, self.list(")")?);
                } else {
                    bail!("«{name}()» no está soportado");
                }
            } else if self.take("[") {
                value = self.index(value)?;
            } else if self.peek("(") {
                bail!("aquí no se puede llamar a una función");
            } else {
                return Ok(value);
            }
        }
    }

    fn index(&mut self, of: Expr) -> Result<Expr> {
        let key = self.expression()?;
        self.expect("]")?;
        Ok(Expr::Member(of.into(), key.into()))
    }

    /// Expresiones separadas por comas hasta `end`.
    fn list(&mut self, end: &str) -> Result<Vec<Expr>> {
        let mut found = Vec::new();
        while !self.take(end) {
            found.push(self.expression()?);
            if !self.peek(end) {
                self.expect(",")?;
            }
        }
        Ok(found)
    }

    fn primary(&mut self) -> Result<Expr> {
        let Some(token) = self.tokens.get(self.at).cloned() else {
            bail!("está incompleta");
        };
        self.at += 1;
        Ok(match token {
            Token::Number(number) => Expr::Const(Some(whole(number))),
            Token::Text(text) => Expr::Const(Some(text.into())),
            Token::Template(parts) => Expr::Text(parts),
            Token::Symbol("(") => {
                let inside = self.expression()?;
                self.expect(")")?;
                inside
            }
            Token::Symbol("[") => Expr::Array(self.list("]")?),
            Token::Symbol("{") => self.object()?,
            Token::Symbol(symbol) => bail!("no se esperaba «{symbol}»"),
            Token::Name(name) => self.name(name)?,
        })
    }

    fn object(&mut self) -> Result<Expr> {
        let mut found = Vec::new();
        while !self.take("}") {
            let token = self.tokens.get(self.at).cloned();
            self.at += 1;
            let key = match token {
                Some(Token::Symbol("[")) => {
                    let key = self.expression()?;
                    self.expect("]")?;
                    key
                }
                Some(Token::Name(name)) if self.peek(",") || self.peek("}") => {
                    let value = self.name(name.clone())?;
                    found.push((Expr::Const(Some(name.into())), value));
                    self.take(",");
                    continue;
                }
                Some(Token::Name(text) | Token::Text(text)) => Expr::Const(Some(text.into())),
                Some(Token::Number(number)) => Expr::Const(Some(whole(number))),
                _ => bail!("falta el nombre de una propiedad"),
            };
            self.expect(":")?;
            found.push((key, self.expression()?));
            if !self.peek("}") {
                self.expect(",")?;
            }
        }
        Ok(Expr::Object(found))
    }

    fn name(&mut self, name: String) -> Result<Expr> {
        if self.names.contains(&name) {
            return Ok(Expr::Name(name));
        }
        match name.as_str() {
            "true" => return Ok(Expr::Const(Some(true.into()))),
            "false" => return Ok(Expr::Const(Some(false.into()))),
            "null" => return Ok(Expr::Const(Some(Variant::Null))),
            "undefined" => return Ok(Expr::Const(None)),
            _ => {}
        }
        let mut full = name;
        if self.take(".")
            && let Some(Token::Name(member)) = self.tokens.get(self.at)
        {
            full = format!("{full}.{member}");
            self.at += 1;
        }
        if GLOBALS.contains(&full.as_str()) && self.take("(") {
            return Ok(Expr::Global(full, self.list(")")?));
        }
        bail!(
            "«{full}» no existe aquí: se pueden usar msg, value (msg.payload) y las variables de un v-for"
        )
    }
}

impl<'a> Val<'a> {
    /// El valor de una propiedad que puede no estar.
    pub fn of(value: Option<&'a Variant>) -> Val<'a> {
        value.map_or(Val::Undefined, Val::Ref)
    }

    pub fn into_variant(self) -> Variant {
        match self {
            Val::Undefined => Variant::Null,
            Val::Number(number) => whole(number),
            Val::Ref(value) => value.clone(),
            Val::Own(value) => value,
        }
    }

    /// El valor, si no es `undefined` ni un número calculado.
    fn inner(&self) -> Option<&Variant> {
        match self {
            Val::Ref(value) => Some(value),
            Val::Own(value) => Some(value),
            _ => None,
        }
    }

    pub fn is_missing(&self) -> bool {
        matches!(self, Val::Undefined) || self.inner().is_some_and(Variant::is_null)
    }

    pub fn truthy(&self) -> bool {
        match (self, self.inner()) {
            (Val::Number(number), _) => *number != 0.0 && !number.is_nan(),
            (_, Some(Variant::Bool(value))) => *value,
            (_, Some(Variant::Number(number))) => number.as_f64() != Some(0.0),
            (_, Some(Variant::String(text))) => !text.is_empty(),
            (_, None | Some(Variant::Null)) => false,
            _ => true,
        }
    }

    pub fn number(&self) -> f64 {
        let parse = |text: &str| match text.trim() {
            "" => 0.0,
            text => text.parse().unwrap_or(f64::NAN),
        };
        match (self, self.inner()) {
            (Val::Number(number), _) => *number,
            (_, Some(Variant::Bool(value))) => f64::from(u8::from(*value)),
            (_, Some(Variant::Number(number))) => number.as_f64().unwrap_or(f64::NAN),
            (_, Some(Variant::String(text))) => parse(text),
            (_, Some(Variant::Null)) => 0.0,
            _ => f64::NAN,
        }
    }

    /// Como texto, al juntarlo con otro.
    pub fn text(&self) -> String {
        match (self, self.inner()) {
            (Val::Undefined, _) => "undefined".into(),
            (Val::Number(number), _) if number.is_nan() => "NaN".into(),
            (Val::Number(number), _) if number.is_infinite() => {
                let sign = if *number < 0.0 { "-" } else { "" };
                format!("{sign}Infinity")
            }
            (Val::Number(number), _) => to_js_string(&whole(*number)),
            (_, Some(Variant::Array(items))) => join(items, ","),
            (_, Some(value)) => to_js_string(value),
            _ => String::new(),
        }
    }

    /// Como lo enseña `{{ }}`.
    pub fn shown(&self) -> String {
        match self.inner() {
            _ if self.is_missing() => String::new(),
            Some(value @ (Variant::Array(_) | Variant::Object(_))) => {
                serde_json::to_string_pretty(&value.to_json()).unwrap_or_default()
            }
            _ => self.text(),
        }
    }

    fn is_text(&self) -> bool {
        // Al sumar, un objeto o un array son texto.
        matches!(
            self.inner(),
            Some(Variant::String(_) | Variant::Array(_) | Variant::Object(_) | Variant::Bytes(_))
        )
    }

    fn is_number(&self) -> bool {
        matches!(self, Val::Number(_)) || self.inner().is_some_and(Variant::is_number)
    }

    fn same(&self, other: &Val) -> bool {
        match (self.inner(), other.inner()) {
            _ if self.is_number() && other.is_number() => self.number() == other.number(),
            (Some(a), Some(b)) => a == b,
            _ => matches!((self, other), (Val::Undefined, Val::Undefined)),
        }
    }

    fn alike(&self, other: &Val) -> bool {
        match (self.is_missing(), other.is_missing()) {
            (true, true) => true,
            (false, false) if self.is_number() || other.is_number() => {
                let (a, b) = (self.number(), other.number());
                a == b
            }
            (false, false) => match (self.inner(), other.inner()) {
                (Some(a), Some(b)) => loose_eq(a, b),
                _ => false,
            },
            _ => false,
        }
    }

    fn order(&self, other: &Val) -> Option<Ordering> {
        match (self.inner(), other.inner()) {
            (Some(Variant::String(a)), Some(Variant::String(b))) => Some(a.cmp(b)),
            _ => self.number().partial_cmp(&other.number()),
        }
    }

    /// Una propiedad de este valor.
    fn member(self, key: &Val) -> Val<'a> {
        let text = key.text();
        let index = || usize::try_from(text.parse::<u64>().ok()?).ok();
        let length = text == "length";
        fn pick<'b>(value: &'b Variant, text: &str, index: Option<usize>) -> Option<&'b Variant> {
            match value {
                Variant::Object(map) => map.get(text),
                Variant::Array(items) => items.get(index?),
                _ => None,
            }
        }
        match self.inner() {
            Some(Variant::String(value)) if length => {
                return Val::Number(value.encode_utf16().count() as f64);
            }
            Some(Variant::String(value)) => {
                let letter = index().and_then(|index| value.chars().nth(index));
                return letter.map_or(Val::Undefined, |c| Val::Own(c.to_string().into()));
            }
            Some(Variant::Array(items)) if length => return Val::Number(items.len() as f64),
            Some(Variant::Bytes(bytes)) => {
                if length {
                    return Val::Number(bytes.len() as f64);
                }
                let byte = index().and_then(|index| bytes.get(index));
                return byte.map_or(Val::Undefined, |byte| Val::Number(f64::from(*byte)));
            }
            _ => {}
        }
        match &self {
            Val::Ref(value) => Val::of(pick(value, &text, index())),
            Val::Own(value) => {
                pick(value, &text, index()).map_or(Val::Undefined, |v| Val::Own(v.clone()))
            }
            _ => Val::Undefined,
        }
    }
}

/// Un número calculado, sin decimales si no los tiene.
fn whole(number: f64) -> Variant {
    if number.fract() == 0.0 && number.abs() < 9e15 {
        Variant::from(number as i64)
    } else {
        number.into()
    }
}

fn join(items: &[Variant], between: &str) -> String {
    let texts = items.iter().map(|item| match item {
        Variant::Null => String::new(),
        item => Val::Ref(item).text(),
    });
    texts.collect::<Vec<_>>().join(between)
}

/// `toFixed` de JavaScript: justo en la mitad, se aleja del cero.
fn fixed(number: f64, digits: usize) -> String {
    if !number.is_finite() || number.abs() >= 1e21 {
        return Val::Number(number).text();
    }
    let exact = format!("{:.*}", digits + 60, number.abs());
    let tail = &exact[exact.len() - 60..];
    let half = tail.starts_with('5') && tail[1..].bytes().all(|b| b == b'0');
    let rounded = if half {
        // Un poco más basta para pasar de la mitad.
        let step = 10f64.powi(-(digits as i32)) / 4.0;
        format!("{:.digits$}", number.abs() + step)
    } else {
        format!("{:.digits$}", number.abs())
    };
    // Como allí, -0.001.toFixed(2) es «-0.00».
    format!("{}{rounded}", if number < 0.0 { "-" } else { "" })
}

/// Los límites de `slice`, que pueden contar desde el final.
fn range(args: &[Val], length: usize) -> (usize, usize) {
    let limit = |arg: Option<&Val>, default: usize| match arg {
        None | Some(Val::Undefined) => default,
        Some(value) => {
            let at = value.number();
            let at = if at < 0.0 { at + length as f64 } else { at };
            // NaN queda en 0.
            at.clamp(0.0, length as f64) as usize
        }
    };
    let start = limit(args.first(), 0);
    (start, limit(args.get(1), length).max(start))
}

fn call<'a>(of: Val<'a>, name: &str, args: &[Val<'a>]) -> Val<'a> {
    let text = |at: usize| args.get(at).map_or_else(String::new, Val::text);
    let own = |text: String| Val::Own(text.into());
    let known = |value: bool| Val::Own(value.into());
    let index = |at: Option<usize>| Val::Number(at.map_or(-1.0, |at| at as f64));
    match name {
        "toFixed" if of.is_number() => {
            let digits = args.first().map_or(0.0, Val::number).clamp(0.0, 20.0);
            own(fixed(of.number(), digits as usize))
        }
        "toString" if !of.is_missing() => own(of.text()),
        _ => match of.inner() {
            Some(Variant::String(it)) => match name {
                "toUpperCase" => own(it.to_uppercase()),
                "toLowerCase" => own(it.to_lowercase()),
                "trim" => own(it.trim().to_string()),
                "includes" => known(it.contains(&text(0))),
                "startsWith" => known(it.starts_with(&text(0))),
                "endsWith" => known(it.ends_with(&text(0))),
                "indexOf" => index(it.find(&text(0)).map(|at| it[..at].encode_utf16().count())),
                "slice" => {
                    let units: Vec<u16> = it.encode_utf16().collect();
                    let (start, end) = range(args, units.len());
                    own(String::from_utf16_lossy(&units[start..end]))
                }
                "split" if args.is_empty() => Val::Own(vec![Variant::from(it.as_str())].into()),
                "split" => {
                    let by = text(0);
                    let parts: Vec<Variant> = if by.is_empty() {
                        it.chars().map(|c| c.to_string().into()).collect()
                    } else {
                        it.split(&by).map(Variant::from).collect()
                    };
                    Val::Own(parts.into())
                }
                "replace" => own(it.replacen(&text(0), &text(1), 1)),
                "padStart" | "padEnd" => {
                    let wanted = (args.first().map_or(0.0, Val::number) as usize).min(MAX_PAD);
                    let filler = args.get(1).map_or_else(|| " ".to_string(), Val::text);
                    let missing = wanted.saturating_sub(it.encode_utf16().count());
                    let filler: String = filler.chars().cycle().take(missing).collect();
                    own(match name {
                        "padStart" => format!("{filler}{it}"),
                        _ => format!("{it}{filler}"),
                    })
                }
                _ => Val::Undefined,
            },
            Some(Variant::Array(items)) => {
                let find = || {
                    let wanted = args.first().unwrap_or(&Val::Undefined);
                    items.iter().position(|item| Val::Ref(item).same(wanted))
                };
                match name {
                    "includes" => known(find().is_some()),
                    "indexOf" => index(find()),
                    "join" if args.is_empty() => own(join(items, ",")),
                    "join" => own(join(items, &text(0))),
                    "slice" => {
                        let (start, end) = range(args, items.len());
                        Val::Own(items[start..end].to_vec().into())
                    }
                    _ => Val::Undefined,
                }
            }
            _ => Val::Undefined,
        },
    }
}

fn call_global<'a>(name: &str, args: &[Val<'a>]) -> Val<'a> {
    let first = args.first().unwrap_or(&Val::Undefined);
    let number = || first.number();
    let each = |pick: fn(f64, f64) -> f64, start: f64| {
        let numbers = args.iter().map(Val::number);
        Val::Number(numbers.fold(start, |a, b| {
            if a.is_nan() || b.is_nan() {
                f64::NAN
            } else {
                pick(a, b)
            }
        }))
    };
    match name {
        "Number" if args.is_empty() => Val::Number(0.0),
        "Number" => Val::Number(number()),
        "String" if args.is_empty() => Val::Own("".into()),
        "String" => Val::Own(first.text().into()),
        "Boolean" => Val::Own(first.truthy().into()),
        // Como allí, la mitad va hacia arriba: -2.5 es -2.
        "Math.round" => Val::Number((number() + 0.5).floor()),
        "Math.floor" => Val::Number(number().floor()),
        "Math.ceil" => Val::Number(number().ceil()),
        "Math.trunc" => Val::Number(number().trunc()),
        "Math.abs" => Val::Number(number().abs()),
        "Math.min" => each(f64::min, f64::INFINITY),
        "Math.max" => each(f64::max, f64::NEG_INFINITY),
        "Object.keys" | "Object.values" => {
            let keys = name == "Object.keys";
            let found: Vec<Variant> = match first.inner() {
                Some(Variant::Object(map)) if keys => {
                    map.keys().map(|key| key.as_str().into()).collect()
                }
                Some(Variant::Object(map)) => map.values().cloned().collect(),
                Some(Variant::Array(items)) if keys => {
                    (0..items.len()).map(|at| at.to_string().into()).collect()
                }
                Some(Variant::Array(items)) => items.clone(),
                _ => Vec::new(),
            };
            Val::Own(found.into())
        }
        "JSON.stringify" => {
            if matches!(first, Val::Undefined) {
                return Val::Undefined;
            }
            let json: Json = first.clone().into_variant().to_json();
            let text = match args.get(2) {
                Some(indent) if indent.truthy() => serde_json::to_string_pretty(&json),
                _ => serde_json::to_string(&json),
            };
            Val::Own(text.unwrap_or_default().into())
        }
        _ => Val::Undefined,
    }
}

/// Calcula una expresión. No puede fallar: lo que no tiene sentido vale
/// `undefined` o NaN.
pub fn eval<'a>(expr: &Expr, names: &Names<'a>) -> Val<'a> {
    let all = |list: &[Expr]| -> Vec<Val<'a>> { list.iter().map(|e| eval(e, names)).collect() };
    match expr {
        Expr::Const(None) => Val::Undefined,
        Expr::Const(Some(value)) => Val::Own(value.clone()),
        // El último: una variable puede tapar a otra.
        Expr::Name(name) => match names.iter().rev().find(|(known, _)| known == name) {
            Some((_, value)) => value.clone(),
            None => Val::Undefined,
        },
        Expr::Member(of, key) => eval(of, names).member(&eval(key, names)),
        Expr::Method(of, name, args) => call(eval(of, names), name, &all(args)),
        Expr::Global(name, args) => call_global(name, &all(args)),
        Expr::Unary(symbol, value) => {
            let value = eval(value, names);
            match *symbol {
                "!" => Val::Own((!value.truthy()).into()),
                "-" => Val::Number(-value.number()),
                _ => Val::Number(value.number()),
            }
        }
        Expr::Choose(condition, yes, no) => {
            let chosen = if eval(condition, names).truthy() {
                yes
            } else {
                no
            };
            eval(chosen, names)
        }
        Expr::Array(items) => {
            let items = all(items).into_iter().map(Val::into_variant);
            Val::Own(items.collect::<Vec<_>>().into())
        }
        Expr::Object(fields) => {
            let mut map = Object::new();
            for (key, value) in fields {
                let key = eval(key, names).text();
                map.insert(key, eval(value, names).into_variant());
            }
            Val::Own(map.into())
        }
        Expr::Text(parts) => {
            let text: String = parts.iter().map(|part| eval(part, names).text()).collect();
            Val::Own(text.into())
        }
        Expr::Binary(symbol, left, right) => {
            let a = eval(left, names);
            match *symbol {
                "&&" if !a.truthy() => return a,
                "||" if a.truthy() => return a,
                "??" if !a.is_missing() => return a,
                _ => {}
            }
            let b = eval(right, names);
            let known = |value: bool| Val::Own(value.into());
            let order =
                |wanted: &[Ordering]| known(a.order(&b).is_some_and(|o| wanted.contains(&o)));
            match *symbol {
                "===" => known(a.same(&b)),
                "!==" => known(!a.same(&b)),
                "==" => known(a.alike(&b)),
                "!=" => known(!a.alike(&b)),
                "<" => order(&[Ordering::Less]),
                "<=" => order(&[Ordering::Less, Ordering::Equal]),
                ">" => order(&[Ordering::Greater]),
                ">=" => order(&[Ordering::Greater, Ordering::Equal]),
                "+" if a.is_text() || b.is_text() => {
                    Val::Own(format!("{}{}", a.text(), b.text()).into())
                }
                "+" => Val::Number(a.number() + b.number()),
                "-" => Val::Number(a.number() - b.number()),
                "*" => Val::Number(a.number() * b.number()),
                "/" => Val::Number(a.number() / b.number()),
                "%" => Val::Number(a.number() % b.number()),
                _ => b,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant;

    fn run(text: &str) -> String {
        let msg = variant!({
            "payload": {"temp": 21.456, "n": 5, "name": "Ana", "list": [1, 2, 3], "on": true,
                "zero": 0, "nothing": null, "empty": "", "big": [{"v": "a"}, {"v": "b"}], "con espacio": 1},
            "topic": "nave/1"
        });
        let names = vec!["msg".to_string(), "item".to_string()];
        let values = vec![("msg", Val::Ref(&msg)), ("item", Val::Number(2.0))];
        match parse(text, &names) {
            Ok(expr) => eval(&expr, &values).text(),
            Err(reason) => format!("error: {reason}"),
        }
    }

    /// Cada resultado es el de la misma expresión en Node.js 22 (con `?.` donde
    /// falta algo).
    #[test]
    fn calculates_like_javascript() {
        for (text, expected) in [
            ("msg.payload.temp", "21.456"),
            ("msg.payload.temp.toFixed(1) + ' °C'", "21.5 °C"),
            ("msg.payload.n > 3 ? 'alta' : 'baja'", "alta"),
            ("msg.payload['con espacio'] + 1", "2"),
            ("msg.payload.big[item - 1].v", "b"),
            (
                "`${msg.topic}: ${msg.payload.n * 2} ${`a${1}`}`",
                "nave/1: 10 a1",
            ),
            ("1 + 2 * 3 - 4 / 2", "5"),
            ("(1 + 2) * 3 % 4", "1"),
            ("10 - 3 - 2", "5"),
            ("0.1 + 0.2", "0.30000000000000004"),
            ("'5' * 2", "10"),
            ("'5' + 2", "52"),
            ("1 + null", "1"),
            ("1 + undefined", "NaN"),
            ("1 / 0", "Infinity"),
            ("-msg.payload.n", "-5"),
            ("!msg.payload.on", "false"),
            ("!!msg.payload.zero", "false"),
            ("msg.payload.list", "1,2,3"),
            ("msg.payload.list.length", "3"),
            ("msg.payload.name.length", "3"),
            ("msg.payload.nothing", "null"),
            ("msg.payload.no", "undefined"),
            ("msg.payload?.no?.more", "undefined"),
            ("msg.payload.no ?? 'x'", "x"),
            ("msg.payload.zero ?? 'x'", "0"),
            ("msg.payload.zero || 'x'", "x"),
            ("msg.payload.on && msg.payload.name", "Ana"),
            ("msg.payload.on && msg.payload.n === 5 || false", "true"),
            ("msg.payload.n === '5'", "false"),
            ("msg.payload.n == '5'", "true"),
            ("msg.payload.nothing == undefined", "true"),
            ("msg.payload.nothing === undefined", "false"),
            ("'a' < 'b'", "true"),
            ("'10' < '9'", "true"),
            ("'10' < 9", "false"),
            ("null < 5", "true"),
            ("undefined < 5", "false"),
            ("true ? false ? 1 : 2 : 3", "2"),
            ("Math.round(2.5) + Math.round(-2.5)", "1"),
            ("Math.max(1, msg.payload.n, 3)", "5"),
            ("Math.min(1, 'x')", "NaN"),
            ("(2.5).toFixed(0)", "3"),
            ("1.45.toFixed(1)", "1.4"),
            ("1.5e3 + 2E-1", "1500.2"),
            ("(-0.001).toFixed(2)", "-0.00"),
            ("(1.005).toFixed(2)", "1.00"),
            ("1000000.5.toFixed(0)", "1000001"),
            ("Object.keys(msg.payload.big[0]).join('-')", "v"),
            (
                "JSON.stringify({a: [1, 'b'], 'c d': null})",
                r#"{"a":[1,"b"],"c d":null}"#,
            ),
            ("JSON.stringify({item})", r#"{"item":2}"#),
            ("'Hola'.toUpperCase().slice(1, -1)", "OL"),
            ("'a,b'.split(',').includes('b')", "true"),
            ("'7'.padStart(3, '0')", "007"),
            ("'ñ\\'\\u0041'", "ñ'A"),
            ("item ?.5 : 1", "0.5"),
            ("Number('') + Number(' 12 ')", "12"),
            ("[1, [2, 3]][1][0]", "2"),
        ] {
            assert_eq!(run(text), expected, "{text}");
        }
    }

    #[test]
    fn rejects_what_is_not_a_value() {
        for text in [
            "",
            "1 +",
            "a",
            "msg.payload = 1",
            "msg.x++",
            "alert(1)",
            "window.location",
            "msg.constructor()",
            "msg.payload.list.map(x => x)",
            "(() => 1)()",
            "new Date()",
            "msg.payload.name.constructor('return 1')()",
            "eval('1')",
            "Function('1')()",
            "this",
            "'sin cerrar",
            "`${msg",
            "{a: 1",
            "msg.",
            "msg[1",
            "msg; 1",
            "Math.random()",
            "/x/.test('x')",
            "globalThis",
            "constructor",
            "1.2.3",
            "msg.payload, 1",
            "item(1)",
            "'\\u00zz'",
        ] {
            assert!(run(text).starts_with("error: "), "{text}: {}", run(text));
        }
        let deep = format!("{}1{}", "(".repeat(5000), ")".repeat(5000));
        assert!(run(&deep).contains("enrevesada"));
        assert!(run(&"-".repeat(5000)).contains("enrevesada"));
        assert!(run(&format!("1{}", "+1".repeat(5000))).contains("larga"));
        assert!(run(&format!("msg{}", ".a".repeat(5000))).contains("larga"));
        let nested = (0..60).fold("1".to_string(), |inside, _| format!("`${{{inside}}}`"));
        assert!(run(&nested).contains("enrevesada"));
    }

    /// Las propiedades de JavaScript que no son datos no existen.
    #[test]
    fn there_are_no_hidden_properties() {
        for text in [
            "msg.constructor",
            "msg.__proto__",
            "msg.payload.name.constructor",
            "msg.toString",
        ] {
            assert_eq!(run(text), "undefined");
        }
    }
}
