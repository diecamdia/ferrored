//! Conversión entre los valores de OPC UA y [`Variant`].
//!
//! De OPC UA a `Variant` se sigue lo que entrega node-red-contrib-opcua tras
//! pasar por JSON: los enteros y reales son números, `ByteString` son bytes,
//! las fechas son texto ISO 8601, los `NodeId` son texto (`ns=2;s=Temp`) y
//! los tipos compuestos (`LocalizedText`, `QualifiedName`…) son objetos.
//!
//! De `Variant` a OPC UA hace falta saber el tipo de destino: lo dice
//! `msg.datatype` con los nombres del nodo OpcUa-Item (`Int32`, `Double`,
//! `Boolean Array`…) o, si falta, el tipo del valor que ya tiene la variable.

use std::str::FromStr;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{SecondsFormat, TimeZone, Utc};
use opcua::types::{
    Array, ByteString, DataValue, DateTime, ExpandedNodeId, ExtensionObject, Guid, LocalizedText, NodeId,
    QualifiedName, StatusCode, UAString, Variant as Ua, VariantScalarTypeId as Scalar,
};

use crate::value::to_js_string;
use crate::variant;
use crate::variant::{Bytes, Object, Variant};

/// Cómo pasar a `Variant` un ExtensionObject; `None` si no se sabe.
pub type Structure<'a> = &'a dyn Fn(&ExtensionObject) -> Option<Variant>;

/// De un valor OPC UA a `Variant`, sin decodificar las estructuras.
pub fn to_variant(value: &Ua) -> Variant {
    to_variant_with(value, &|_| None)
}

/// De un valor OPC UA a `Variant`; los ExtensionObject, con `structure`.
pub fn to_variant_with(value: &Ua, structure: Structure) -> Variant {
    match value {
        Ua::Empty => Variant::Null,
        Ua::Boolean(b) => Variant::Bool(*b),
        Ua::SByte(n) => Variant::from(i64::from(*n)),
        Ua::Byte(n) => Variant::from(*n),
        Ua::Int16(n) => Variant::from(i64::from(*n)),
        Ua::UInt16(n) => Variant::from(u32::from(*n)),
        Ua::Int32(n) => Variant::from(*n),
        Ua::UInt32(n) => Variant::from(*n),
        Ua::Int64(n) => Variant::from(*n),
        Ua::UInt64(n) => Variant::from(*n),
        Ua::Float(f) => Variant::from(f64::from(*f)),
        Ua::Double(f) => Variant::from(*f),
        Ua::String(s) => ua_string(s),
        Ua::DateTime(d) => date_to_variant(d),
        Ua::Guid(g) => Variant::String(g.to_string()),
        Ua::StatusCode(s) => status_to_variant(*s),
        Ua::ByteString(b) => b
            .value
            .clone()
            .map_or(Variant::Null, |v| Variant::Bytes(Bytes::from(v))),
        Ua::XmlElement(x) => Variant::String(x.to_string()),
        Ua::QualifiedName(q) => qualified_name(q),
        Ua::LocalizedText(t) => localized_text(t),
        Ua::NodeId(id) => Variant::String(id.to_string()),
        Ua::ExpandedNodeId(id) => Variant::String(id.to_string()),
        // Si no se conoce la definición del tipo, se dice al menos cuál es.
        Ua::ExtensionObject(obj) if obj.is_null() => Variant::Null,
        Ua::ExtensionObject(obj) => structure(obj).unwrap_or_else(|| {
            variant!({
                "typeId": obj.data_type().map(|id| id.to_string()),
                "type": obj.type_name(),
            })
        }),
        Ua::Variant(inner) => to_variant_with(inner, structure),
        Ua::DataValue(dv) => data_value_to_variant_with(dv, structure),
        Ua::DiagnosticInfo(d) => Variant::String(format!("{d:?}")),
        Ua::Array(array) => array_to_variant(array, structure),
    }
}

/// Si el valor lleva algún ExtensionObject, aunque sea dentro de un array.
pub fn has_structure(value: &Ua) -> bool {
    match value {
        Ua::ExtensionObject(obj) => !obj.is_null(),
        Ua::Variant(inner) => has_structure(inner),
        Ua::DataValue(dv) => dv.value.as_ref().is_some_and(has_structure),
        Ua::Array(array) => array.values.iter().any(has_structure),
        _ => false,
    }
}

/// Los arrays multidimensionales se entregan anidados, una lista por dimensión.
fn array_to_variant(array: &Array, structure: Structure) -> Variant {
    let flat: Vec<Variant> = array
        .values
        .iter()
        .map(|v| to_variant_with(v, structure))
        .collect();
    match array.dimensions.as_deref() {
        Some(dims) if dims.len() > 1 && dims.iter().product::<u32>() as usize == flat.len() => {
            nest(&mut flat.into_iter(), dims)
        }
        _ => Variant::Array(flat),
    }
}

fn nest(values: &mut impl Iterator<Item = Variant>, dims: &[u32]) -> Variant {
    match dims {
        [] | [_] => Variant::Array(
            values
                .take(dims.first().copied().unwrap_or(0) as usize)
                .collect(),
        ),
        [first, rest @ ..] => Variant::Array((0..*first).map(|_| nest(values, rest)).collect()),
    }
}

fn ua_string(s: &UAString) -> Variant {
    s.value().clone().map_or(Variant::Null, Variant::String)
}

fn qualified_name(q: &QualifiedName) -> Variant {
    variant!({"namespaceIndex": q.namespace_index, "name": q.name.value().clone()})
}

pub fn localized_text(t: &LocalizedText) -> Variant {
    let locale = t.locale.value().clone().filter(|l| !l.is_empty());
    variant!({"locale": locale, "text": t.text.value().clone()})
}

/// Las fechas, como las serializa JavaScript: ISO 8601 en UTC con milisegundos.
pub fn date_to_variant(d: &DateTime) -> Variant {
    Variant::String(d.as_chrono().to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// Un código de estado: `{"value": 0, "name": "Good"}`. node-opcua lo
/// serializa como `{"value": n}`; el nombre se añade para leerlo mejor.
pub fn status_to_variant(status: StatusCode) -> Variant {
    variant!({"value": status.bits(), "name": status.to_string()})
}

/// Un DataValue completo, como objeto; los ExtensionObject, con `structure`.
pub fn data_value_to_variant_with(dv: &DataValue, structure: Structure) -> Variant {
    let mut map = Object::new();
    map.insert(
        "value".into(),
        dv.value
            .as_ref()
            .map_or(Variant::Null, |v| to_variant_with(v, structure)),
    );
    map.insert(
        "statusCode".into(),
        status_to_variant(dv.status.unwrap_or(StatusCode::Good)),
    );
    if let Some(ts) = &dv.source_timestamp {
        map.insert("sourceTimestamp".into(), date_to_variant(ts));
    }
    if let Some(ts) = &dv.server_timestamp {
        map.insert("serverTimestamp".into(), date_to_variant(ts));
    }
    Variant::Object(map)
}

/// Tipo de destino de una escritura: un escalar o un array de escalares.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DataType {
    pub scalar: Scalar,
    pub array: bool,
}

impl DataType {
    /// Interpreta un nombre de tipo de node-red-contrib-opcua: `Int32`,
    /// `Double Array`, `UInt8`… Los espacios y las mayúsculas no cuentan.
    pub fn parse(name: &str) -> Result<Self> {
        let name: String = name
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_lowercase();
        let (base, array) = match name.strip_suffix("array") {
            Some(base) if !base.is_empty() => (base, true),
            _ => (name.as_str(), false),
        };
        let scalar = match base {
            "boolean" | "bool" => Scalar::Boolean,
            "sbyte" | "int8" => Scalar::SByte,
            "byte" | "uint8" => Scalar::Byte,
            "int16" => Scalar::Int16,
            "uint16" => Scalar::UInt16,
            "int32" => Scalar::Int32,
            "uint32" => Scalar::UInt32,
            "int64" => Scalar::Int64,
            "uint64" => Scalar::UInt64,
            "float" => Scalar::Float,
            "double" => Scalar::Double,
            "string" => Scalar::String,
            "datetime" => Scalar::DateTime,
            "guid" => Scalar::Guid,
            "bytestring" => Scalar::ByteString,
            "localizedtext" => Scalar::LocalizedText,
            "qualifiedname" => Scalar::QualifiedName,
            "nodeid" => Scalar::NodeId,
            "statuscode" => Scalar::StatusCode,
            "extensionobject" => Scalar::ExtensionObject,
            _ => bail!("tipo de dato OPC UA no soportado: «{name}»"),
        };
        Ok(DataType { scalar, array })
    }

    /// El tipo de un valor ya existente, para escribir otro igual.
    pub fn of(value: &Ua) -> Option<Self> {
        match value {
            Ua::Array(a) => Some(DataType {
                scalar: a.value_type,
                array: true,
            }),
            other => other.scalar_type_id().map(|scalar| DataType {
                scalar,
                array: false,
            }),
        }
    }
}

/// De `Variant` al tipo OPC UA pedido. Es tolerante como Node-RED: un número
/// puede venir como texto (`"42"`) y un booleano como `1` o `"true"`.
pub fn from_variant(value: &Variant, ty: DataType) -> Result<Ua> {
    if !ty.array {
        return scalar(value, ty.scalar);
    }
    let items: Vec<Ua> = match value {
        Variant::Array(items) => items
            .iter()
            .map(|v| scalar(v, ty.scalar))
            .collect::<Result<_>>()?,
        // Un buffer sirve como array de bytes.
        Variant::Bytes(bytes) if matches!(ty.scalar, Scalar::Byte) => {
            bytes.iter().map(|b| Ua::Byte(*b)).collect()
        }
        other => bail!("se esperaba un array y llegó {other}"),
    };
    Array::new(ty.scalar, items)
        .map(|a| Ua::Array(Box::new(a)))
        .map_err(|e| anyhow!("array no válido: {e:?}"))
}

fn scalar(value: &Variant, ty: Scalar) -> Result<Ua> {
    let ctx = || format!("{value} no vale como {ty:?}");
    Ok(match ty {
        Scalar::Boolean => Ua::Boolean(to_bool(value).with_context(ctx)?),
        Scalar::SByte => Ua::SByte(int(value).with_context(ctx)?),
        Scalar::Byte => Ua::Byte(int(value).with_context(ctx)?),
        Scalar::Int16 => Ua::Int16(int(value).with_context(ctx)?),
        Scalar::UInt16 => Ua::UInt16(int(value).with_context(ctx)?),
        Scalar::Int32 => Ua::Int32(int(value).with_context(ctx)?),
        Scalar::UInt32 => Ua::UInt32(int(value).with_context(ctx)?),
        Scalar::Int64 => Ua::Int64(int(value).with_context(ctx)?),
        Scalar::UInt64 => Ua::UInt64(int(value).with_context(ctx)?),
        Scalar::Float => Ua::Float(float(value).with_context(ctx)? as f32),
        Scalar::Double => Ua::Double(float(value).with_context(ctx)?),
        Scalar::String => Ua::String(UAString::from(to_js_string(value))),
        Scalar::DateTime => Ua::DateTime(Box::new(date_from_variant(value).with_context(ctx)?)),
        Scalar::Guid => {
            let text = value.as_str().with_context(ctx)?;
            Ua::Guid(Box::new(Guid::from_str(text).map_err(|_| anyhow!(ctx()))?))
        }
        Scalar::ByteString => Ua::ByteString(ByteString::from(byte_vec(value).with_context(ctx)?)),
        Scalar::LocalizedText => {
            let (locale, text) = match value {
                Variant::Object(_) => (
                    value.get("locale").and_then(Variant::as_str).unwrap_or(""),
                    value.get("text").map(to_js_string).unwrap_or_default(),
                ),
                other => ("", to_js_string(other)),
            };
            Ua::LocalizedText(Box::new(LocalizedText::new(locale, &text)))
        }
        Scalar::QualifiedName => {
            let (ns, name) = match value {
                Variant::Object(_) => (
                    value
                        .get("namespaceIndex")
                        .and_then(Variant::as_u64)
                        .unwrap_or(0),
                    value.get("name").map(to_js_string).unwrap_or_default(),
                ),
                other => (0, to_js_string(other)),
            };
            let ns = u16::try_from(ns).map_err(|_| anyhow!(ctx()))?;
            Ua::QualifiedName(Box::new(QualifiedName::new(ns, name)))
        }
        Scalar::NodeId => Ua::NodeId(Box::new(parse_node_id(value.as_str().with_context(ctx)?)?)),
        Scalar::StatusCode => {
            let bits = value.get("value").unwrap_or(value);
            Ua::StatusCode(StatusCode::from(int::<u32>(bits).with_context(ctx)?))
        }
        Scalar::ExpandedNodeId => {
            let text = value.as_str().with_context(ctx)?;
            Ua::ExpandedNodeId(Box::new(
                ExpandedNodeId::from_str(text.trim()).map_err(|_| anyhow!(ctx()))?,
            ))
        }
        Scalar::Variant => Ua::Variant(Box::new(guess(value)?)),
        Scalar::ExtensionObject => {
            bail!("para escribir una estructura (ExtensionObject) hace falta saber su tipo")
        }
        other => bail!("no se sabe escribir valores de tipo {other:?}"),
    })
}

/// Un valor sin tipo conocido (BaseDataType): el que corresponda a lo que
/// llega, con los números como Double, igual que node-opcua.
fn guess(value: &Variant) -> Result<Ua> {
    Ok(match value {
        Variant::Null => Ua::Empty,
        Variant::Bool(b) => Ua::Boolean(*b),
        Variant::Number(n) => Ua::Double(n.as_f64().unwrap_or_default()),
        Variant::String(s) => Ua::from(s.as_str()),
        Variant::Bytes(b) => Ua::ByteString(ByteString::from(b.to_vec())),
        other => bail!("no se sabe de qué tipo OPC UA es {other}"),
    })
}

fn to_bool(value: &Variant) -> Option<bool> {
    match value {
        Variant::Bool(b) => Some(*b),
        Variant::Number(n) => n.as_f64().map(|f| f != 0.0),
        Variant::String(s) => match s.trim() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// Un entero del tipo pedido; fuera de rango o con decimales es un error,
/// en vez de recortarlo en silencio.
fn int<T: TryFrom<i128>>(value: &Variant) -> Option<T> {
    let n: i128 = match value {
        Variant::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => i.into(),
            (_, Some(u)) => u.into(),
            _ => whole(n.as_f64()?)?,
        },
        Variant::String(s) => {
            let s = s.trim();
            match s.parse::<i128>() {
                Ok(n) => n,
                Err(_) => whole(s.parse().ok()?)?,
            }
        }
        Variant::Bool(b) => i128::from(*b),
        _ => return None,
    };
    T::try_from(n).ok()
}

fn whole(f: f64) -> Option<i128> {
    (f.fract() == 0.0 && f.is_finite()).then_some(f as i128)
}

fn float(value: &Variant) -> Option<f64> {
    match value {
        Variant::Number(n) => n.as_f64(),
        Variant::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Texto ISO 8601 o milisegundos desde 1970, como un `Date` de JavaScript.
pub fn date_from_variant(value: &Variant) -> Option<DateTime> {
    match value {
        Variant::String(s) => DateTime::from_str(s).ok(),
        Variant::Number(n) => {
            let ms = n.as_f64()?;
            Utc.timestamp_millis_opt(ms as i64)
                .single()
                .map(DateTime::from)
        }
        _ => None,
    }
}

pub fn byte_vec(value: &Variant) -> Option<Vec<u8>> {
    match value {
        Variant::Bytes(b) => Some(b.to_vec()),
        Variant::String(s) => Some(s.as_bytes().to_vec()),
        Variant::Array(items) => items.iter().map(int::<u8>).collect(),
        _ => None,
    }
}

/// Un NodeId en la notación de texto de OPC UA: `ns=2;s=Temperatura`, `i=85`…
pub fn parse_node_id(text: &str) -> Result<NodeId> {
    NodeId::from_str(text.trim()).map_err(|_| anyhow!("NodeId no válido: «{text}»"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ty(name: &str) -> DataType {
        DataType::parse(name).unwrap()
    }

    #[test]
    fn parses_datatype_names_of_opcua_item() {
        assert_eq!(
            ty("Int32"),
            DataType {
                scalar: Scalar::Int32,
                array: false
            }
        );
        assert_eq!(
            ty("UInt8"),
            DataType {
                scalar: Scalar::Byte,
                array: false
            }
        );
        assert_eq!(
            ty("Double Array"),
            DataType {
                scalar: Scalar::Double,
                array: true
            }
        );
        assert_eq!(
            ty("BooleanArray"),
            DataType {
                scalar: Scalar::Boolean,
                array: true
            }
        );
        assert_eq!(
            ty("Extension Object Array"),
            DataType {
                scalar: Scalar::ExtensionObject,
                array: true
            }
        );
        assert!(DataType::parse("Cosa").is_err());
    }

    #[test]
    fn scalars_to_variant() {
        assert_eq!(to_variant(&Ua::Int16(-3)), variant!(-3));
        assert_eq!(to_variant(&Ua::Float(21.5)), variant!(21.5));
        assert_eq!(to_variant(&Ua::from("hola")), variant!("hola"));
        assert_eq!(to_variant(&Ua::String(UAString::null())), Variant::Null);
        assert_eq!(
            to_variant(&Ua::ByteString(ByteString::from(vec![1, 2]))),
            Variant::bytes(vec![1, 2])
        );
        assert_eq!(
            to_variant(&Ua::NodeId(Box::new(NodeId::new(2, "v1")))),
            variant!("ns=2;s=v1")
        );
        assert_eq!(
            to_variant(&Ua::LocalizedText(Box::new(LocalizedText::new(
                "es", "hola"
            )))),
            variant!({"locale": "es", "text": "hola"})
        );
        let date = DateTime::from_str("2026-12-12T10:00:00.250Z").unwrap();
        assert_eq!(
            to_variant(&Ua::DateTime(Box::new(date))),
            variant!("2026-12-12T10:00:00.250Z")
        );
        assert_eq!(
            to_variant(&Ua::StatusCode(StatusCode::BadNodeIdUnknown)),
            variant!({"value": 0x8034_0000_u32, "name": "BadNodeIdUnknown"})
        );
    }

    #[test]
    fn multidimensional_arrays_nest() {
        let values: Vec<Ua> = (1..=6).map(Ua::Int32).collect();
        let array = Array::new_multi(Scalar::Int32, values, vec![2, 3]).unwrap();
        assert_eq!(
            to_variant(&Ua::Array(Box::new(array))),
            variant!([[1, 2, 3], [4, 5, 6]])
        );
    }

    #[test]
    fn variant_to_typed_values() {
        assert_eq!(
            from_variant(&variant!(42), ty("Int32")).unwrap(),
            Ua::Int32(42)
        );
        assert_eq!(
            from_variant(&variant!("42"), ty("UInt16")).unwrap(),
            Ua::UInt16(42)
        );
        assert_eq!(
            from_variant(&variant!(7.0), ty("Byte")).unwrap(),
            Ua::Byte(7)
        );
        assert_eq!(
            from_variant(&variant!("1"), ty("Boolean")).unwrap(),
            Ua::Boolean(true)
        );
        assert_eq!(
            from_variant(&variant!(1.5), ty("Float")).unwrap(),
            Ua::Float(1.5)
        );
        assert_eq!(
            from_variant(&variant!(3), ty("String")).unwrap(),
            Ua::from("3")
        );
        // Fuera de rango o con decimales no se recorta: es un error.
        assert!(from_variant(&variant!(300), ty("Byte")).is_err());
        assert!(from_variant(&variant!(1.5), ty("Int32")).is_err());
        assert!(from_variant(&variant!("hola"), ty("Double")).is_err());

        let array = from_variant(&variant!([1, 2, 3]), ty("Int16 Array")).unwrap();
        assert_eq!(to_variant(&array), variant!([1, 2, 3]));
        assert_eq!(DataType::of(&array), Some(ty("Int16 Array")));
        let bytes = from_variant(&Variant::bytes(vec![9, 8]), ty("ByteString")).unwrap();
        assert_eq!(bytes, Ua::ByteString(ByteString::from(vec![9, 8])));

        let when = from_variant(&variant!(0), ty("DateTime")).unwrap();
        assert_eq!(to_variant(&when), variant!("1970-01-01T00:00:00.000Z"));
    }
}
