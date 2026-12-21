//! Estructuras de OPC UA (ExtensionObject) como objetos de [`Variant`].
//!
//! node-opcua las entrega en JSON con un campo por cada campo de la
//! estructura, con el nombre en lowerCamelCase (`EURange` → `euRange`). Aquí
//! se hace igual a partir de las definiciones de tipo (`DataTypeDefinition`)
//! que publica el servidor: la primera vez que hace falta se lee el árbol de
//! tipos de datos y se guarda mientras dure la sesión.

use std::io::Cursor;
use std::sync::{Arc, Weak};

use anyhow::{Context as _, Result, anyhow, bail};
use opcua::client::Session;
use opcua::client::custom_types::DataTypeTreeBuilder;
use opcua::types::custom::{
    DataTypeTree, DynamicStructure, DynamicTypeLoader, ParsedStructureField, StructTypeInfo,
};
use opcua::types::{
    Array, AttributeId, ByteString, Context, DataValue, DateTime, DiagnosticInfo, DynEncodable,
    ExpandedNodeId, ExtensionObject, Guid, LocalizedText, NodeId, NumericRange, QualifiedName,
    ReadValueId, StatusCode, StructureType, TimestampsToReturn, TypeLoader, UAString,
    Variant as Ua, VariantScalarTypeId as Scalar, XmlElement,
};
use tokio::sync::Mutex;
use tracing::warn;

use super::convert::{
    DataType, data_value_to_variant_with, from_variant, to_variant, to_variant_with,
};
use crate::variant::{Object, Variant};

/// Los tipos de datos de un servidor, leídos de su espacio de direcciones.
pub struct Structures {
    tree: Arc<DataTypeTree>,
    loader: DynamicTypeLoader,
}

/// Los tipos leídos y la sesión de la que salieron.
type CachedTypes = (Weak<Session>, Arc<Structures>);

/// Los tipos de la sesión actual; se leen al primer ExtensionObject y se
/// vuelven a leer si la sesión cambia.
#[derive(Clone, Default)]
pub struct TypeCache(Arc<Mutex<Option<CachedTypes>>>);

impl TypeCache {
    pub async fn get(&self, session: &Arc<Session>) -> Result<Arc<Structures>> {
        let mut slot = self.0.lock().await;
        if let Some((owner, structures)) = slot.as_ref()
            && owner.upgrade().is_some_and(|s| Arc::ptr_eq(&s, session))
        {
            return Ok(structures.clone());
        }
        let tree = DataTypeTreeBuilder::new(|_: &NodeId| true)
            .build(session)
            .await
            .map_err(|e| anyhow!("no se pudieron leer los tipos de datos del servidor: {e}"))?;
        let tree = Arc::new(tree);
        // Con el cargador en la sesión, las estructuras anidadas de tipos
        // propios del servidor ya llegan decodificadas.
        session.add_type_loader(Arc::new(DynamicTypeLoader::new(tree.clone())));
        let structures = Arc::new(Structures {
            loader: DynamicTypeLoader::new(tree.clone()),
            tree,
        });
        *slot = Some((Arc::downgrade(session), structures.clone()));
        Ok(structures)
    }

    /// Un conversor de valores que decodifica las estructuras si `needed`
    /// (si alguno de los valores lleva un ExtensionObject). Si no se pueden
    /// leer los tipos, las estructuras salen como hasta ahora: `{typeId, type}`.
    pub async fn decoder(&self, session: &Arc<Session>, needed: bool) -> Decoder {
        if !needed {
            return Decoder::plain();
        }
        match self.get(session).await {
            Ok(structures) => Decoder(Some((session.clone(), structures))),
            Err(e) => {
                warn!("{e:#}");
                Decoder::plain()
            }
        }
    }
}

/// Pasa valores OPC UA a `Variant`, con las estructuras como objetos si
/// tiene los tipos del servidor.
pub struct Decoder(Option<(Arc<Session>, Arc<Structures>)>);

impl Decoder {
    pub fn plain() -> Self {
        Decoder(None)
    }

    pub fn to_variant(&self, value: &Ua) -> Variant {
        match &self.0 {
            Some((session, structures)) => structures.to_variant(session, value),
            None => to_variant(value),
        }
    }

    pub fn data_value(&self, dv: &DataValue) -> Variant {
        match &self.0 {
            Some((session, structures)) => {
                let guard = session.encoding_context().read();
                let ctx = guard.context();
                data_value_to_variant_with(dv, &|obj| structures.decode(obj, &ctx))
            }
            None => data_value_to_variant_with(dv, &|_| None),
        }
    }
}

/// Un nombre de campo de OPC UA como lo escribe node-opcua
/// (`lowerFirstLetter`): `HelloWorld` → `helloWorld`, `EURange` →
/// `euRange`, `XYZ` → `XYZ`, `ALM_Timeout` → `ALM_timeout`.
pub fn lower_first_letter(name: &str) -> String {
    let alpha = name.chars().filter(char::is_ascii_alphabetic).count();
    let upper = name.chars().filter(char::is_ascii_uppercase).count();
    if name.len() >= 2 && upper == alpha {
        return name.to_string();
    }
    if name.contains('_') {
        return name
            .split('_')
            .map(lower_first_letter)
            .collect::<Vec<_>>()
            .join("_");
    }
    let chars: Vec<char> = name.chars().collect();
    let lower = |n: usize| {
        chars[..n.min(chars.len())]
            .iter()
            .flat_map(|c| c.to_lowercase())
            .chain(chars[n.min(chars.len())..].iter().copied())
            .collect::<String>()
    };
    if chars.len() > 3 && chars[1].is_ascii_uppercase() && chars[2].is_ascii_uppercase() {
        lower(2)
    } else {
        lower(1)
    }
}

impl Structures {
    fn to_variant(&self, session: &Session, value: &Ua) -> Variant {
        let guard = session.encoding_context().read();
        let ctx = guard.context();
        to_variant_with(value, &|obj| self.decode(obj, &ctx))
    }

    /// Un ExtensionObject como objeto, si se conoce su tipo.
    fn decode(&self, obj: &ExtensionObject, ctx: &Context<'_>) -> Option<Variant> {
        let body = obj.body.as_ref()?;
        if let Some(structure) = body.as_dyn_any_ref().downcast_ref::<DynamicStructure>() {
            return self.structure(structure, ctx);
        }
        // Los tipos estándar llegan ya decodificados a sus structs de Rust, y
        // los desconocidos, en bruto: se codifican otra vez y se leen con la
        // definición del servidor.
        let mut bytes = Vec::new();
        body.encode_binary(&mut bytes, ctx).ok()?;
        let encoding = obj.binary_type_id();
        let encoding = encoding.try_resolve(ctx.namespaces())?;
        let length = bytes.len();
        let decoded = self
            .loader
            .load_from_binary(&encoding, &mut Cursor::new(bytes), ctx, Some(length))?
            .ok()?;
        let structure = decoded
            .as_dyn_any_ref()
            .downcast_ref::<DynamicStructure>()?;
        self.structure(structure, ctx)
    }

    fn structure(&self, structure: &DynamicStructure, ctx: &Context<'_>) -> Option<Variant> {
        let data_type = structure.data_type_id();
        let info = self.tree.get_struct_type(&data_type.node_id)?;
        let value = |v: &Ua| to_variant_with(v, &|obj| self.decode(obj, ctx));
        let mut map = Object::new();
        if info.structure_type == StructureType::Union {
            // Una unión lleva un solo campo; cuál, lo dicen los cuatro primeros
            // bytes de su codificación.
            let mut bytes = Vec::new();
            structure.encode_binary(&mut bytes, ctx).ok()?;
            let discriminant = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?);
            if discriminant == 0 {
                return Some(Variant::Null);
            }
            let field = info.fields.get(discriminant as usize - 1)?;
            map.insert(
                lower_first_letter(&field.name),
                value(structure.get_field(0)?),
            );
            return Some(Variant::Object(map));
        }
        for (field, v) in info.fields.iter().zip(structure.values()) {
            // Los campos opcionales que no vienen no aparecen, como en JSON.
            if field.is_optional && matches!(v, Ua::Empty) {
                continue;
            }
            map.insert(lower_first_letter(&field.name), value(v));
        }
        Some(Variant::Object(map))
    }

    fn struct_type(&self, data_type: &NodeId) -> Result<&Arc<StructTypeInfo>> {
        let info = self.tree.get_struct_type(data_type).with_context(|| {
            format!("el servidor no da la definición de la estructura {data_type}")
        })?;
        if info.is_abstract {
            bail!("{data_type} es un tipo abstracto: no se puede construir");
        }
        if !info.is_supported() {
            bail!("las estructuras con campos de subtipos ({data_type}) no están soportadas");
        }
        Ok(info)
    }

    /// Una estructura del tipo `data_type` con los campos de `value` (un
    /// objeto; los campos que falten toman su valor por defecto). Con
    /// `array`, `value` es un array de esos objetos (o `{value: [...]}`).
    pub fn encode(&self, data_type: &NodeId, value: &Variant, array: bool) -> Result<Ua> {
        let info = self.struct_type(data_type)?;
        if !array {
            return Ok(Ua::from(ExtensionObject::from_message(
                self.build(info, value)?,
            )));
        }
        let items = match value {
            Variant::Array(items) => items,
            Variant::Object(_) => match value.get("value") {
                Some(Variant::Array(items)) => items,
                _ => bail!("se esperaba un array de estructuras y llegó {value}"),
            },
            other => bail!("se esperaba un array de estructuras y llegó {other}"),
        };
        let values = items
            .iter()
            .map(|item| {
                self.build(info, item)
                    .map(|s| Ua::from(ExtensionObject::from_message(s)))
            })
            .collect::<Result<Vec<_>>>()?;
        Array::new(Scalar::ExtensionObject, values)
            .map(|a| Ua::Array(Box::new(a)))
            .map_err(|e| anyhow!("array no válido: {e:?}"))
    }

    /// `build`: una estructura de ese tipo con los valores por defecto, como
    /// objeto.
    pub fn defaults(&self, session: &Session, data_type: &NodeId) -> Result<Variant> {
        let info = self.struct_type(data_type)?;
        let value = Ua::from(ExtensionObject::from_message(
            self.build(info, &Variant::Null)?,
        ));
        Ok(self.to_variant(session, &value))
    }

    fn build(&self, info: &Arc<StructTypeInfo>, value: &Variant) -> Result<DynamicStructure> {
        let map = match value {
            Variant::Object(map) => Some(map),
            Variant::Null => None,
            other => bail!(
                "la estructura {} se escribe como un objeto, no como {other}",
                info.name
            ),
        };
        let given = |field: &ParsedStructureField| {
            let map = map?;
            map.get(&field.name)
                .or_else(|| map.get(&lower_first_letter(&field.name)))
                .filter(|v| !v.is_null())
        };
        let tree = self.tree.clone();
        let invalid = |e: opcua::types::Error| anyhow!("estructura {} no válida: {e}", info.name);
        match info.structure_type {
            StructureType::Union => {
                for (i, field) in info.fields.iter().enumerate() {
                    if let Some(v) = given(field) {
                        let v = self.field(field, v)?;
                        return DynamicStructure::new_union(info.clone(), tree, v, i as u32 + 1)
                            .map_err(invalid);
                    }
                }
                Ok(DynamicStructure::new_null_union(info.clone(), tree))
            }
            _ => {
                let values = info
                    .fields
                    .iter()
                    .map(|field| match given(field) {
                        Some(v) => self.field(field, v),
                        None => self.default_field(field),
                    })
                    .collect::<Result<Vec<_>>>()?;
                DynamicStructure::new_struct(info.clone(), tree, values).map_err(invalid)
            }
        }
    }

    fn field(&self, field: &ParsedStructureField, value: &Variant) -> Result<Ua> {
        let context = || format!("campo {}", field.name);
        if field.value_rank > 1 {
            bail!(
                "el campo {} es un array de varias dimensiones: no está soportado",
                field.name
            );
        }
        if field.value_rank < 1 {
            return self.scalar_field(field, value).with_context(context);
        }
        if field.scalar_type != Scalar::ExtensionObject {
            let datatype = DataType {
                scalar: field.scalar_type,
                array: true,
            };
            return from_variant(value, datatype).with_context(context);
        }
        let Variant::Array(items) = value else {
            bail!("el campo {} debe ser un array, no {value}", field.name);
        };
        let values = items
            .iter()
            .map(|item| self.scalar_field(field, item))
            .collect::<Result<Vec<_>>>()
            .with_context(context)?;
        Array::new(field.scalar_type, values)
            .map(|a| Ua::Array(Box::new(a)))
            .map_err(|e| anyhow!("array no válido en el campo {}: {e:?}", field.name))
    }

    fn scalar_field(&self, field: &ParsedStructureField, value: &Variant) -> Result<Ua> {
        if field.scalar_type == Scalar::ExtensionObject {
            let info = self.struct_type(&field.type_id)?;
            return Ok(Ua::from(ExtensionObject::from_message(
                self.build(info, value)?,
            )));
        }
        from_variant(
            value,
            DataType {
                scalar: field.scalar_type,
                array: false,
            },
        )
    }

    /// El valor por defecto de un campo, como `constructExtensionObject` de
    /// node-opcua: ceros, textos y fechas nulos, arrays vacíos…
    fn default_field(&self, field: &ParsedStructureField) -> Result<Ua> {
        if field.is_optional {
            return Ok(Ua::Empty);
        }
        if field.value_rank > 1 {
            let dims = vec![0; field.value_rank as usize];
            return Array::new_multi(field.scalar_type, Vec::new(), dims)
                .map(|a| Ua::Array(Box::new(a)))
                .map_err(|e| anyhow!("array no válido en el campo {}: {e:?}", field.name));
        }
        if field.value_rank == 1 {
            return Array::new(field.scalar_type, Vec::new())
                .map(|a| Ua::Array(Box::new(a)))
                .map_err(|e| anyhow!("array no válido en el campo {}: {e:?}", field.name));
        }
        Ok(match field.scalar_type {
            Scalar::Boolean => Ua::Boolean(false),
            Scalar::SByte => Ua::SByte(0),
            Scalar::Byte => Ua::Byte(0),
            Scalar::Int16 => Ua::Int16(0),
            Scalar::UInt16 => Ua::UInt16(0),
            Scalar::Int32 => Ua::Int32(0),
            Scalar::UInt32 => Ua::UInt32(0),
            Scalar::Int64 => Ua::Int64(0),
            Scalar::UInt64 => Ua::UInt64(0),
            Scalar::Float => Ua::Float(0.0),
            Scalar::Double => Ua::Double(0.0),
            Scalar::String => Ua::String(UAString::null()),
            Scalar::DateTime => Ua::DateTime(Box::new(DateTime::null())),
            Scalar::Guid => Ua::Guid(Box::new(Guid::null())),
            Scalar::ByteString => Ua::ByteString(ByteString::null()),
            Scalar::XmlElement => Ua::XmlElement(XmlElement::null()),
            Scalar::NodeId => Ua::NodeId(Box::new(NodeId::null())),
            Scalar::ExpandedNodeId => Ua::ExpandedNodeId(Box::new(ExpandedNodeId::null())),
            Scalar::StatusCode => Ua::StatusCode(StatusCode::Good),
            Scalar::QualifiedName => Ua::QualifiedName(Box::new(QualifiedName::null())),
            Scalar::LocalizedText => Ua::LocalizedText(Box::new(LocalizedText::null())),
            Scalar::ExtensionObject => self.scalar_field(field, &Variant::Null)?,
            Scalar::DataValue => Ua::DataValue(Box::default()),
            Scalar::Variant => Ua::Variant(Box::new(Ua::Empty)),
            Scalar::DiagnosticInfo => Ua::DiagnosticInfo(Box::new(DiagnosticInfo::null())),
        })
    }
}

/// El tipo de dato (atributo DataType) de una variable.
pub async fn data_type_of(session: &Session, node_id: &NodeId) -> Result<NodeId> {
    let item = ReadValueId {
        node_id: node_id.clone(),
        attribute_id: AttributeId::DataType as u32,
        index_range: NumericRange::None,
        data_encoding: QualifiedName::null(),
    };
    let dv = session
        .read(&[item], TimestampsToReturn::Neither, 0.0)
        .await
        .map_err(|e| anyhow!("no se pudo leer el tipo de {node_id}: {e}"))?
        .into_iter()
        .next()
        .context("respuesta vacía")?;
    match dv.value {
        Some(Ua::NodeId(id)) => Ok(*id),
        _ => bail!(
            "no se pudo leer el tipo de {node_id}: {}",
            dv.status.unwrap_or(StatusCode::BadUnexpectedError)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::lower_first_letter;

    #[test]
    fn field_names_like_node_opcua() {
        for (opcua, js) in [
            ("HelloWorld", "helloWorld"),
            ("XAxis", "xAxis"),
            ("EURange", "euRange"),
            ("DATE", "DATE"),
            ("XYZ", "XYZ"),
            ("AB", "AB"),
            ("Ab", "ab"),
            ("A", "a"),
            ("T1ABC8", "T1ABC8"),
            ("F_ABC_D", "F_ABC_D"),
            ("ALM_Timeout", "ALM_timeout"),
            ("SV_GasOn", "SV_gasOn"),
            ("DI_VAL_FlowImp", "DI_VAL_flowImp"),
        ] {
            assert_eq!(lower_first_letter(opcua), js, "{opcua}");
        }
    }
}
