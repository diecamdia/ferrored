//! Tipos de SQL Server: los nombres que admiten los parámetros (`int`,
//! `nvarchar(50)`, `decimal(10,2)`…), la conversión de un [`Variant`] al valor
//! que viaja por TDS y la de las columnas de vuelta a [`Variant`].

use std::borrow::Cow;

use anyhow::{Result, anyhow, bail};
use chrono::{
    DateTime, FixedOffset, Local, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, TimeZone,
    Timelike, Utc,
};
use tiberius::numeric::Numeric;
use tiberius::xml::XmlData;
use tiberius::{ColumnData, FromSql, Uuid};

use crate::value::to_js_string;
use crate::variant::{Number, Variant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    TinyInt,
    SmallInt,
    Int,
    BigInt,
    Bit,
    Float,
    Real,
    Decimal,
    Money,
    /// Texto ANSI (`char`, `varchar`, `text`).
    AnsiText,
    /// Texto Unicode (`nchar`, `nvarchar`, `ntext`).
    Text,
    Xml,
    Binary,
    Guid,
    Date,
    Time,
    DateTime,
    DateTimeOffset,
    /// `sql_variant`: el tipo lo pone el valor.
    Variant,
}

/// Un tipo de parámetro ya validado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlType {
    kind: Kind,
    /// Cómo se declara en `sp_executesql` (`nvarchar(50)`, `decimal(10,2)`…).
    decl: String,
}

/// Tamaño de `varchar(n)`, `nvarchar(n)`, `varbinary(n)`… o `max`.
fn size_arg(arg: &str, max: u32) -> Result<String> {
    if arg.eq_ignore_ascii_case("max") {
        return Ok("max".into());
    }
    match arg.parse::<u32>() {
        Ok(n) if (1..=max).contains(&n) => Ok(n.to_string()),
        _ => bail!("tamaño no válido: «{arg}»"),
    }
}

fn small_arg(arg: &str, max: u32) -> Result<u32> {
    match arg.parse::<u32>() {
        Ok(n) if n <= max => Ok(n),
        _ => bail!("valor no válido: «{arg}»"),
    }
}

impl SqlType {
    /// Interpreta un nombre de tipo como los de node-red-contrib-mssql-plus.
    /// Solo se aceptan nombres conocidos, así que la declaración que se
    /// construye con ellos no puede inyectar SQL.
    pub fn parse(text: &str) -> Result<SqlType> {
        let t = text.trim().to_ascii_lowercase();
        let (name, args) = match t.split_once('(') {
            Some((name, rest)) => {
                let args = rest
                    .strip_suffix(')')
                    .ok_or_else(|| anyhow!("falta el paréntesis de cierre en «{text}»"))?;
                (
                    name.trim(),
                    Some(args.split(',').map(str::trim).collect::<Vec<_>>()),
                )
            }
            None => (t.as_str(), None),
        };
        let one = || -> Result<Option<&str>> {
            match args.as_deref() {
                None => Ok(None),
                Some([a]) => Ok(Some(*a)),
                Some(_) => bail!("demasiados argumentos en «{text}»"),
            }
        };
        let (kind, decl) = match name {
            "tinyint" => (Kind::TinyInt, "tinyint".into()),
            "smallint" => (Kind::SmallInt, "smallint".into()),
            "int" => (Kind::Int, "int".into()),
            "bigint" => (Kind::BigInt, "bigint".into()),
            "bit" => (Kind::Bit, "bit".into()),
            "float" => (Kind::Float, "float".into()),
            "real" => (Kind::Real, "real".into()),
            "money" => (Kind::Money, "money".into()),
            "smallmoney" => (Kind::Money, "smallmoney".into()),
            "decimal" | "numeric" => {
                let decl = match args.as_deref() {
                    None => format!("{name}(18,0)"),
                    Some([p]) => format!("{name}({})", small_arg(p, 38)?.max(1)),
                    Some([p, s]) => {
                        let (p, s) = (small_arg(p, 38)?.max(1), small_arg(s, 38)?);
                        if s > p {
                            bail!("la escala no puede superar la precisión en «{text}»");
                        }
                        format!("{name}({p},{s})")
                    }
                    Some(_) => bail!("demasiados argumentos en «{text}»"),
                };
                (Kind::Decimal, decl)
            }
            "char" | "varchar" => {
                let size = one()?.map(|a| size_arg(a, 8000)).transpose()?;
                let size = match (name, size) {
                    ("char", Some(s)) if s == "max" => bail!("char no admite max"),
                    (_, Some(s)) => s,
                    ("char", None) => "1".into(),
                    (_, None) => "max".into(),
                };
                (Kind::AnsiText, format!("{name}({size})"))
            }
            "nchar" | "nvarchar" => {
                let size = one()?.map(|a| size_arg(a, 4000)).transpose()?;
                let size = match (name, size) {
                    ("nchar", Some(s)) if s == "max" => bail!("nchar no admite max"),
                    (_, Some(s)) => s,
                    ("nchar", None) => "1".into(),
                    (_, None) => "max".into(),
                };
                (Kind::Text, format!("{name}({size})"))
            }
            // Los tipos antiguos no valen para variables: se declaran como sus
            // equivalentes modernos.
            "text" => (Kind::AnsiText, "varchar(max)".into()),
            "ntext" => (Kind::Text, "nvarchar(max)".into()),
            "image" => (Kind::Binary, "varbinary(max)".into()),
            "xml" => (Kind::Xml, "xml".into()),
            "binary" | "varbinary" => {
                let size = one()?.map(|a| size_arg(a, 8000)).transpose()?;
                let size = match (name, size) {
                    ("binary", Some(s)) if s == "max" => bail!("binary no admite max"),
                    (_, Some(s)) => s,
                    ("binary", None) => "1".into(),
                    (_, None) => "max".into(),
                };
                (Kind::Binary, format!("{name}({size})"))
            }
            "uniqueidentifier" => (Kind::Guid, "uniqueidentifier".into()),
            "date" => (Kind::Date, "date".into()),
            "datetime" => (Kind::DateTime, "datetime".into()),
            "smalldatetime" => (Kind::DateTime, "smalldatetime".into()),
            "time" | "datetime2" | "datetimeoffset" => {
                let decl = match one()? {
                    Some(n) => format!("{name}({})", small_arg(n, 7)?),
                    None => name.to_string(),
                };
                let kind = match name {
                    "time" => Kind::Time,
                    "datetime2" => Kind::DateTime,
                    _ => Kind::DateTimeOffset,
                };
                (kind, decl)
            }
            "variant" | "sql_variant" => (Kind::Variant, "sql_variant".into()),
            "tvp" | "udt" | "geography" | "geometry" => {
                bail!("el tipo «{name}» no está soportado todavía")
            }
            _ => bail!("tipo SQL desconocido: «{text}»"),
        };
        if args.is_some() && !matches!(name, "decimal" | "numeric") && !decl.contains('(') {
            bail!("el tipo «{name}» no lleva argumentos");
        }
        Ok(SqlType { kind, decl })
    }

    pub fn decl(&self) -> &str {
        &self.decl
    }

    /// Un nulo de este tipo, para los parámetros de salida.
    pub fn null(&self) -> ColumnData<'static> {
        match self.kind {
            Kind::TinyInt => ColumnData::U8(None),
            Kind::SmallInt => ColumnData::I16(None),
            Kind::Int => ColumnData::I32(None),
            Kind::BigInt => ColumnData::I64(None),
            Kind::Bit => ColumnData::Bit(None),
            Kind::Float => ColumnData::F64(None),
            Kind::Real => ColumnData::F32(None),
            Kind::Decimal | Kind::Money => ColumnData::Numeric(None),
            Kind::Binary => ColumnData::Binary(None),
            Kind::Guid => ColumnData::Guid(None),
            Kind::Date => ColumnData::Date(None),
            Kind::Time => ColumnData::Time(None),
            Kind::DateTime => ColumnData::DateTime2(None),
            Kind::DateTimeOffset => ColumnData::DateTimeOffset(None),
            Kind::AnsiText | Kind::Text | Kind::Xml | Kind::Variant => ColumnData::String(None),
        }
    }

    /// El valor inicial de un parámetro de salida. tiberius solo manda con
    /// tipo los nulos numéricos, de bit y de uniqueidentifier; un nulo sin
    /// tipo no vale como parámetro de salida, así que los demás empiezan con
    /// un valor vacío (cadena vacía, 1900-01-01…).
    pub fn output_placeholder(&self) -> ColumnData<'static> {
        let epoch = NaiveDate::from_ymd_opt(1900, 1, 1).expect("fecha válida");
        match self.kind {
            Kind::AnsiText | Kind::Text | Kind::Variant => {
                ColumnData::String(Some(Cow::Borrowed("")))
            }
            Kind::Xml => ColumnData::Xml(Some(Cow::Owned(XmlData::new("")))),
            Kind::Binary => ColumnData::Binary(Some(Cow::Borrowed(&[]))),
            // Un numeric viaja con su precisión, que sería la de su valor; un
            // float nulo sí lleva tipo y no pierde nada, porque los decimales
            // acaban en un f64 de todas formas.
            Kind::Decimal | Kind::Money => ColumnData::F64(None),
            Kind::Date => to_column(epoch),
            Kind::Time => to_column(NaiveTime::MIN),
            Kind::DateTime => to_column(epoch.and_time(NaiveTime::MIN)),
            Kind::DateTimeOffset => {
                to_column(epoch.and_time(NaiveTime::MIN).and_utc().fixed_offset())
            }
            _ => self.null(),
        }
    }

    /// El valor de un parámetro de entrada, convertido a este tipo.
    pub fn bind(&self, value: &Variant, use_utc: bool) -> Result<ColumnData<'static>> {
        if value.is_null() {
            return Ok(self.null());
        }
        let err = || anyhow!("no se puede convertir {value} a {}", self.decl);
        Ok(match self.kind {
            Kind::TinyInt => {
                ColumnData::U8(Some(u8::try_from(integer(value)?).map_err(|_| err())?))
            }
            Kind::SmallInt => {
                ColumnData::I16(Some(i16::try_from(integer(value)?).map_err(|_| err())?))
            }
            Kind::Int => ColumnData::I32(Some(i32::try_from(integer(value)?).map_err(|_| err())?)),
            Kind::BigInt => ColumnData::I64(Some(integer(value)?)),
            Kind::Bit => ColumnData::Bit(Some(match value {
                Variant::Bool(b) => *b,
                Variant::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
                Variant::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                    "true" | "1" => true,
                    "false" | "0" | "" => false,
                    _ => return Err(err()),
                },
                _ => return Err(err()),
            })),
            Kind::Float => ColumnData::F64(Some(float(value)?)),
            Kind::Real => ColumnData::F32(Some(float(value)? as f32)),
            Kind::Decimal | Kind::Money => ColumnData::Numeric(Some(numeric(value)?)),
            Kind::AnsiText | Kind::Text | Kind::Xml => {
                ColumnData::String(Some(Cow::Owned(text(value))))
            }
            Kind::Binary => ColumnData::Binary(Some(Cow::Owned(bytes(value).ok_or_else(err)?))),
            Kind::Guid => {
                let s = value.as_str().ok_or_else(err)?;
                let uuid = Uuid::parse_str(s.trim())
                    .map_err(|_| anyhow!("«{s}» no es un uniqueidentifier válido"))?;
                ColumnData::Guid(Some(uuid))
            }
            Kind::Date => to_column(date(value, use_utc).ok_or_else(err)?),
            Kind::Time => to_column(time(value).ok_or_else(err)?),
            Kind::DateTime => to_column(naive_datetime(value, use_utc).ok_or_else(err)?),
            Kind::DateTimeOffset => to_column(datetime_offset(value, use_utc).ok_or_else(err)?),
            Kind::Variant => return Ok(infer(value).0),
        })
    }
}

fn to_column<'a>(value: impl tiberius::IntoSql<'a>) -> ColumnData<'a> {
    value.into_sql()
}

/// Valor y declaración de un parámetro sin tipo, deducidos de su valor.
pub fn infer(value: &Variant) -> (ColumnData<'static>, &'static str) {
    match value {
        Variant::Null => (ColumnData::String(None), "nvarchar(4000)"),
        Variant::Bool(b) => (ColumnData::Bit(Some(*b)), "bit"),
        Variant::Number(n) => match n.as_i64() {
            Some(i) => match i32::try_from(i) {
                Ok(i) => (ColumnData::I32(Some(i)), "int"),
                Err(_) => (ColumnData::I64(Some(i)), "bigint"),
            },
            None => (ColumnData::F64(n.as_f64()), "float"),
        },
        Variant::Bytes(b) => (
            ColumnData::Binary(Some(Cow::Owned(b.to_vec()))),
            "varbinary(max)",
        ),
        other => (
            ColumnData::String(Some(Cow::Owned(text(other)))),
            "nvarchar(max)",
        ),
    }
}

fn integer(value: &Variant) -> Result<i64> {
    let err = || anyhow!("{value} no es un número entero");
    match value {
        Variant::Number(n) => match n.as_i64() {
            Some(i) => Ok(i),
            None => {
                let f = n.as_f64().ok_or_else(err)?;
                if f.fract() == 0.0 && f.abs() < 9.2e18 {
                    Ok(f as i64)
                } else {
                    Err(err())
                }
            }
        },
        Variant::Bool(b) => Ok(i64::from(*b)),
        Variant::String(s) => s.trim().parse().map_err(|_| err()),
        _ => Err(err()),
    }
}

fn float(value: &Variant) -> Result<f64> {
    match value {
        Variant::Number(n) => n.as_f64(),
        Variant::Bool(b) => Some(f64::from(u8::from(*b))),
        Variant::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|f: &f64| f.is_finite())
    .ok_or_else(|| anyhow!("{value} no es un número"))
}

/// Un decimal exacto a partir de un número o de su texto.
fn numeric(value: &Variant) -> Result<Numeric> {
    let err = || anyhow!("{value} no es un número decimal");
    let text = match value {
        Variant::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => i.to_string(),
            (_, Some(u)) => u.to_string(),
            // El Display de f64 en Rust nunca usa notación exponencial.
            _ => format!("{}", n.as_f64().ok_or_else(err)?),
        },
        Variant::String(s) => s.trim().to_string(),
        Variant::Bool(b) => u8::from(*b).to_string(),
        _ => return Err(err()),
    };
    parse_decimal(&text)
        .or_else(|| {
            let f: f64 = text.parse().ok().filter(|f: &f64| f.is_finite())?;
            parse_decimal(&format!("{f}"))
        })
        .ok_or_else(err)
}

fn parse_decimal(text: &str) -> Option<Numeric> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
    if int.is_empty() && frac.is_empty() {
        return None;
    }
    if !int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let frac = frac.trim_end_matches('0');
    let int = int.trim_start_matches('0');
    if int.len() + frac.len() > 38 {
        return None;
    }
    let mut value: i128 = 0;
    for b in int.bytes().chain(frac.bytes()) {
        value = value * 10 + i128::from(b - b'0');
    }
    let scale = u8::try_from(frac.len()).ok()?;
    Some(Numeric::new_with_scale(
        if negative { -value } else { value },
        scale,
    ))
}

/// Texto para los parámetros de tipo cadena: los objetos van como JSON.
fn text(value: &Variant) -> String {
    match value {
        Variant::Array(_) | Variant::Object(_) => value.to_json().to_string(),
        other => to_js_string(other),
    }
}

/// Bytes de un Buffer, un array de números, un Buffer serializado
/// (`{"type": "Buffer", "data": […]}`) o el texto UTF-8 de una cadena.
fn bytes(value: &Variant) -> Option<Vec<u8>> {
    match value {
        Variant::Bytes(b) => Some(b.to_vec()),
        Variant::String(s) => Some(s.clone().into_bytes()),
        Variant::Array(items) => items
            .iter()
            .map(|item| item.as_u64().and_then(|n| u8::try_from(n).ok()))
            .collect(),
        Variant::Object(map) if map.get("type").and_then(Variant::as_str) == Some("Buffer") => {
            bytes(map.get("data")?)
        }
        _ => None,
    }
}

/// Fecha y hora con zona: un texto RFC 3339 / ISO 8601 o milisegundos desde
/// 1970, como un `Date` de JavaScript. Sin zona, según `use_utc`.
fn datetime_offset(value: &Variant, use_utc: bool) -> Option<DateTime<FixedOffset>> {
    match value {
        Variant::Number(n) => {
            let ms = n.as_f64()?;
            DateTime::<Utc>::from_timestamp_millis(ms as i64).map(|d| d.fixed_offset())
        }
        Variant::String(s) => {
            let s = s.trim();
            if let Ok(d) = DateTime::parse_from_rfc3339(s) {
                return Some(d);
            }
            let naive = parse_naive(s)?;
            if use_utc {
                Some(naive.and_utc().fixed_offset())
            } else {
                Local
                    .from_local_datetime(&naive)
                    .earliest()
                    .map(|d| d.fixed_offset())
            }
        }
        _ => None,
    }
}

fn parse_naive(s: &str) -> Option<NaiveDateTime> {
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(d) = NaiveDateTime::parse_from_str(s, format) {
            return Some(d);
        }
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
}

/// Fecha y hora sin zona, en UTC o en hora local según `use_utc`.
fn naive_datetime(value: &Variant, use_utc: bool) -> Option<NaiveDateTime> {
    if let Variant::String(s) = value
        && let Some(naive) = parse_naive(s.trim())
    {
        return Some(naive);
    }
    let d = datetime_offset(value, use_utc)?;
    Some(if use_utc {
        d.naive_utc()
    } else {
        d.with_timezone(&Local).naive_local()
    })
}

fn date(value: &Variant, use_utc: bool) -> Option<NaiveDate> {
    naive_datetime(value, use_utc).map(|d| d.date())
}

fn time(value: &Variant) -> Option<NaiveTime> {
    if let Variant::String(s) = value {
        let s = s.trim();
        for format in ["%H:%M:%S%.f", "%H:%M"] {
            if let Ok(t) = NaiveTime::parse_from_str(s, format) {
                return Some(t);
            }
        }
    }
    naive_datetime(value, true).map(|d| d.time())
}

// ---------------------------------------------------------------------------
// De SQL a Variant

/// El valor de una columna. Las fechas salen como texto ISO 8601 (`date`,
/// solo la fecha; `time`, solo la hora); las fechas sin zona se entienden en
/// UTC o en hora local según `use_utc`, y salen siempre en UTC, como saldría
/// un `Date` de JavaScript convertido a JSON.
pub fn to_variant(data: &ColumnData<'static>, use_utc: bool) -> Variant {
    match data {
        ColumnData::U8(v) => v.map_or(Variant::Null, |n| Variant::from(u32::from(n))),
        ColumnData::I16(v) => v.map_or(Variant::Null, |n| Variant::from(i32::from(n))),
        ColumnData::I32(v) => v.map_or(Variant::Null, Variant::from),
        ColumnData::I64(v) => v.map_or(Variant::Null, Variant::from),
        // Por el texto, para que 0.1 en un real no salga como 0.10000000149.
        ColumnData::F32(v) => v.map_or(Variant::Null, |f| number_from_text(&f.to_string())),
        ColumnData::F64(v) => v.map_or(Variant::Null, Variant::from),
        ColumnData::Bit(v) => v.map_or(Variant::Null, Variant::Bool),
        ColumnData::String(v) => v
            .as_ref()
            .map_or(Variant::Null, |s| Variant::from(s.as_ref())),
        ColumnData::Guid(v) => v.map_or(Variant::Null, |g| {
            Variant::String(g.hyphenated().to_string().to_uppercase())
        }),
        ColumnData::Binary(v) => v
            .as_ref()
            .map_or(Variant::Null, |b| Variant::bytes(b.to_vec())),
        ColumnData::Numeric(v) => v.map_or(Variant::Null, |n| number_from_text(&n.to_string())),
        ColumnData::Xml(v) => v
            .as_ref()
            .map_or(Variant::Null, |x| Variant::String(XmlData::to_string(x))),
        ColumnData::Date(_) => match NaiveDate::from_sql(data) {
            Ok(Some(d)) => Variant::String(d.format("%Y-%m-%d").to_string()),
            _ => Variant::Null,
        },
        ColumnData::Time(_) => match NaiveTime::from_sql(data) {
            Ok(Some(t)) => Variant::String(t.to_string()),
            _ => Variant::Null,
        },
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_) => {
            match NaiveDateTime::from_sql(data) {
                Ok(Some(mut d)) => {
                    // datetime cuenta en trescientosavos de segundo: se
                    // redondea al milisegundo, como hace el paquete mssql.
                    if !matches!(data, ColumnData::DateTime2(_)) {
                        d = round_to_ms(d);
                    }
                    let utc = if use_utc {
                        Some(d.and_utc())
                    } else {
                        Local
                            .from_local_datetime(&d)
                            .earliest()
                            .map(|l| l.with_timezone(&Utc))
                    };
                    utc.map_or(Variant::Null, |u| iso(&u))
                }
                _ => Variant::Null,
            }
        }
        ColumnData::DateTimeOffset(_) => match DateTime::<FixedOffset>::from_sql(data) {
            Ok(Some(d)) => iso(&d.with_timezone(&Utc)),
            _ => Variant::Null,
        },
        #[allow(unreachable_patterns)]
        _ => Variant::Null,
    }
}

fn round_to_ms(d: NaiveDateTime) -> NaiveDateTime {
    let shifted = d + chrono::Duration::microseconds(500);
    shifted
        .with_nanosecond(shifted.nanosecond() / 1_000_000 * 1_000_000)
        .unwrap_or(shifted)
}

fn iso(d: &DateTime<Utc>) -> Variant {
    Variant::String(d.to_rfc3339_opts(SecondsFormat::AutoSi, true))
}

fn number_from_text(text: &str) -> Variant {
    if let Ok(i) = text.parse::<i64>() {
        return Variant::from(i);
    }
    text.parse::<f64>()
        .ok()
        .and_then(Number::from_f64)
        .map_or(Variant::Null, Variant::Number)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variant;
    use tiberius::IntoSql;

    #[test]
    fn parses_type_names() {
        assert_eq!(SqlType::parse("Int").unwrap().decl(), "int");
        assert_eq!(
            SqlType::parse("nvarchar(50)").unwrap().decl(),
            "nvarchar(50)"
        );
        assert_eq!(
            SqlType::parse("NVarChar(MAX)").unwrap().decl(),
            "nvarchar(max)"
        );
        assert_eq!(SqlType::parse("varchar").unwrap().decl(), "varchar(max)");
        assert_eq!(
            SqlType::parse("decimal(10, 2)").unwrap().decl(),
            "decimal(10,2)"
        );
        assert_eq!(SqlType::parse("numeric").unwrap().decl(), "numeric(18,0)");
        assert_eq!(
            SqlType::parse("datetime2(3)").unwrap().decl(),
            "datetime2(3)"
        );
        assert_eq!(SqlType::parse("ntext").unwrap().decl(), "nvarchar(max)");
        assert_eq!(SqlType::parse("variant").unwrap().decl(), "sql_variant");
        for bad in [
            "nvarchar(5000)",
            "decimal(2,5)",
            "int(3)",
            "foo",
            "nvarchar(1); drop table x",
            "tvp",
        ] {
            assert!(SqlType::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn binds_values_to_types() {
        let t = |name: &str| SqlType::parse(name).unwrap();
        assert_eq!(
            t("int").bind(&variant!("42"), true).unwrap(),
            ColumnData::I32(Some(42))
        );
        assert!(t("tinyint").bind(&variant!(300), true).is_err());
        assert_eq!(
            t("bit").bind(&variant!("true"), true).unwrap(),
            ColumnData::Bit(Some(true))
        );
        assert_eq!(
            t("int").bind(&variant!(null), true).unwrap(),
            ColumnData::I32(None)
        );
        assert_eq!(
            t("decimal(10,2)").bind(&variant!(12.5), true).unwrap(),
            ColumnData::Numeric(Some(Numeric::new_with_scale(125, 1)))
        );
        assert_eq!(
            t("decimal").bind(&variant!("-0012.3400"), true).unwrap(),
            ColumnData::Numeric(Some(Numeric::new_with_scale(-1234, 2)))
        );
        assert_eq!(
            t("varbinary")
                .bind(&variant!({"type": "Buffer", "data": [1, 2]}), true)
                .unwrap(),
            ColumnData::Binary(Some(Cow::Owned(vec![1, 2])))
        );
        assert!(t("uniqueidentifier").bind(&variant!("no"), true).is_err());
        assert_eq!(
            t("nvarchar").bind(&variant!({"a": 1}), true).unwrap(),
            ColumnData::String(Some(Cow::Owned(r#"{"a":1}"#.into())))
        );
        let dt = t("datetime2")
            .bind(&variant!("2024-03-01T10:20:30.5+01:00"), true)
            .unwrap();
        assert_eq!(
            NaiveDateTime::from_sql(&dt).unwrap().unwrap().to_string(),
            "2024-03-01 09:20:30.500"
        );
        let dt = t("datetime").bind(&variant!(0), true).unwrap();
        assert_eq!(
            NaiveDateTime::from_sql(&dt).unwrap().unwrap().to_string(),
            "1970-01-01 00:00:00"
        );
    }

    #[test]
    fn converts_columns_to_variants() {
        assert_eq!(to_variant(&ColumnData::F32(Some(0.1)), true), variant!(0.1));
        assert_eq!(
            to_variant(
                &ColumnData::Numeric(Some(Numeric::new_with_scale(12345, 2))),
                true
            ),
            variant!(123.45)
        );
        assert_eq!(
            to_variant(&ColumnData::Binary(Some(Cow::Owned(vec![7]))), true),
            Variant::bytes(vec![7])
        );
        let dt = NaiveDate::from_ymd_opt(2024, 3, 1)
            .unwrap()
            .and_hms_milli_opt(9, 20, 30, 500)
            .unwrap();
        assert_eq!(
            to_variant(&dt.into_sql(), true),
            variant!("2024-03-01T09:20:30.500Z")
        );
        assert_eq!(
            to_variant(
                &NaiveDate::from_ymd_opt(2024, 3, 1).unwrap().into_sql(),
                true
            ),
            variant!("2024-03-01")
        );
        assert_eq!(infer(&variant!(5_000_000_000_i64)).1, "bigint");
        assert_eq!(infer(&variant!(1.5)).1, "float");
    }
}
