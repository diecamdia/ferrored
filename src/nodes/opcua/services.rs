//! Las acciones de `OpcUa-Client` que no tienen que ver con suscripciones:
//! rutas de navegación (`br=…`), `readmultiple`, `writemultiple`, `info`,
//! `method`, `history`, `register` y `unregister`, y las piezas que usa la
//! acción `events` para pedir y leer los campos de un evento.

use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use opcua::client::{HistoryReadAction, Session};
use opcua::types::{
    AggregateConfiguration, AttributeId, BrowseDescription, BrowseDirection, BrowsePath,
    BrowseResultMask, ByteString, CallMethodRequest, ContentFilter, ContentFilterElement,
    DataValue, DateTime, EventFilter, ExtensionObject, FilterOperator, HistoryData,
    HistoryReadValueId, LiteralOperand, NodeId, NumericRange, QualifiedName, ReadProcessedDetails,
    ReadRawModifiedDetails, ReadValueId, ReferenceDescription, RelativePath, RelativePathElement,
    SimpleAttributeOperand, StatusCode, TimestampsToReturn, Variant as Ua, WriteValue,
};

use super::convert::{
    DataType, date_from_variant, from_variant, has_structure, parse_node_id, status_to_variant,
    to_variant,
};
use super::item::{datatype_suffix, item_id};
use super::structures::{Decoder, TypeCache};
use crate::msg::Msg;
use crate::variant::{Object, Variant};

const ROOT_FOLDER: u32 = 84;
const HIERARCHICAL_REFERENCES: u32 = 33;
const AGGREGATES: u32 = 44;
const HAS_SUBTYPE: u32 = 45;
const HAS_PROPERTY: u32 = 46;
const HAS_COMPONENT: u32 = 47;
const BASE_EVENT_TYPE: u32 = 2041;

fn ns0(id: u32) -> NodeId {
    NodeId::new(0, id)
}

/// Un nombre con espacio de nombres, como lo escribe node-opcua: `3:Counter`
/// o, sin prefijo numérico, `Counter` en el espacio 0.
fn qualified(text: &str) -> QualifiedName {
    match text.split_once(':') {
        Some((ns, name)) if !ns.is_empty() && ns.bytes().all(|b| b.is_ascii_digit()) => {
            match ns.parse() {
                Ok(ns) => QualifiedName::new(ns, name),
                Err(_) => QualifiedName::new(0, text),
            }
        }
        _ => QualifiedName::new(0, text),
    }
}

/// Interpreta una ruta relativa a la carpeta raíz como las de
/// node-opcua: `/Objects/3:Simulation/3:Counter`. `/` sigue referencias
/// jerárquicas y `.` referencias de agregación (propiedades y componentes);
/// `&` escapa el carácter siguiente.
pub fn parse_browse_path(path: &str) -> Result<BrowsePath> {
    let mut elements = Vec::new();
    let mut reference: Option<u32> = None;
    let mut name = String::new();
    let mut chars = path.chars();
    let mut push = |reference: Option<u32>, name: &mut String| -> Result<()> {
        if let Some(reference) = reference {
            if name.is_empty() {
                bail!("ruta de navegación no válida: «{path}»");
            }
            elements.push(RelativePathElement {
                reference_type_id: ns0(reference),
                is_inverse: false,
                include_subtypes: true,
                target_name: qualified(name),
            });
            name.clear();
        }
        Ok(())
    };
    while let Some(c) = chars.next() {
        match c {
            '/' | '.' => {
                push(reference, &mut name)?;
                reference = Some(if c == '/' {
                    HIERARCHICAL_REFERENCES
                } else {
                    AGGREGATES
                });
            }
            '<' => {
                bail!("las referencias con nombre (<…>) en las rutas no están soportadas todavía")
            }
            '&' => name.extend(chars.next()),
            _ if reference.is_none() => {
                bail!("la ruta de navegación debe empezar por / o por .: «{path}»")
            }
            _ => name.push(c),
        }
    }
    push(reference, &mut name)?;
    if elements.is_empty() {
        bail!("ruta de navegación vacía");
    }
    Ok(BrowsePath {
        starting_node: ns0(ROOT_FOLDER),
        relative_path: RelativePath {
            elements: Some(elements),
        },
    })
}

/// Busca en el servidor el NodeId de una ruta `br=…` (sin el prefijo).
pub async fn translate_browse_path(session: &Session, path: &str) -> Result<NodeId> {
    let browse_path = parse_browse_path(path)?;
    let result = session
        .translate_browse_paths_to_node_ids(&[browse_path])
        .await
        .map_err(|e| anyhow!("no se pudo traducir la ruta {path}: {e}"))?
        .into_iter()
        .next()
        .context("respuesta vacía")?;
    if result.status_code.is_bad() {
        bail!("no se pudo traducir la ruta {path}: {}", result.status_code);
    }
    result
        .targets
        .unwrap_or_default()
        .into_iter()
        .next()
        .map(|t| t.target_id.node_id)
        .with_context(|| format!("la ruta {path} no lleva a ningún nodo"))
}

/// El NodeId de un texto: un NodeId (`ns=2;s=Temp`, con o sin
/// `;datatype=…`) o una ruta `br=/Objects/…`.
pub async fn resolve_node_id(session: &Session, text: &str) -> Result<NodeId> {
    let text = item_id(text);
    match text.strip_prefix("br=") {
        Some(path) => translate_browse_path(session, path).await,
        None => parse_node_id(text),
    }
}

/// Un texto con un NodeId; de lo contrario, error.
fn node_id_of(value: &Variant, what: &str) -> Result<NodeId> {
    let text = value
        .as_str()
        .with_context(|| format!("{what} debe ser un NodeId en texto, no {value}"))?;
    parse_node_id(item_id(text))
}

/// Las variables que se van guardando para `readmultiple`.
#[derive(Default)]
pub struct ReadItems(Vec<ReadItem>);

struct ReadItem {
    /// El NodeId tal como llegó: sale en `msg.topic`.
    text: String,
    node_id: NodeId,
    browse_name: Variant,
}

impl ReadItems {
    /// Lo que hace `readmultiple` con un mensaje: con `msg.topic =
    /// "clearitems"` olvida las variables guardadas; con cualquier otro topic
    /// que no sea `readmultiple`, lo guarda; con `readmultiple`, las lee todas
    /// (o las de `msg.payload`, si es un array) y devuelve los mensajes a
    /// enviar, cada uno con su salida.
    pub async fn handle(
        &mut self,
        session: &Arc<Session>,
        types: &TypeCache,
        mut msg: Msg,
    ) -> Result<(&'static str, Vec<(usize, Msg)>)> {
        let topic = msg
            .get("topic")
            .and_then(Variant::as_str)
            .unwrap_or_default()
            .to_string();
        match topic.as_str() {
            "" => bail!("falta el NodeId en msg.topic"),
            "clearitems" => {
                self.0.clear();
                return Ok(("clear items", Vec::new()));
            }
            "readmultiple" => {}
            _ => {
                let text = item_id(&topic).to_string();
                let node_id = resolve_node_id(session, &text).await?;
                let browse_name = msg.get("browseName").cloned().unwrap_or_default();
                self.0.push(ReadItem {
                    text,
                    node_id,
                    browse_name,
                });
                return Ok(("nodeId stored", Vec::new()));
            }
        }
        if let Some(Variant::Array(ids)) = msg.get("payload") {
            let mut items = Vec::with_capacity(ids.len());
            for id in ids {
                let node_id = node_id_of(id, "cada elemento de msg.payload")?;
                items.push(ReadItem {
                    text: id.as_str().unwrap_or_default().to_string(),
                    node_id,
                    browse_name: Variant::Null,
                });
            }
            self.0 = items;
        }
        if self.0.is_empty() {
            bail!("no hay variables que leer");
        }
        let to_read: Vec<ReadValueId> = self
            .0
            .iter()
            .map(|item| ReadValueId::from(item.node_id.clone()))
            .collect();
        let values = session
            .read(&to_read, TimestampsToReturn::Both, 0.0)
            .await
            .map_err(|e| anyhow!("no se pudieron leer las variables: {e}"))?;
        let needed = values.iter().any(|dv| dv.value.as_ref().is_some_and(has_structure));
        let decoder = types.decoder(session, needed).await;
        let all: Vec<Variant> = values.iter().map(|dv| decoder.data_value(dv)).collect();
        let items: Vec<Variant> = self
            .0
            .iter()
            .map(|item| {
                let mut map = Object::new();
                map.insert("nodeId".into(), item.text.as_str().into());
                map.insert("browseName".into(), item.browse_name.clone());
                Variant::Object(map)
            })
            .collect();

        if msg.get("payload").and_then(Variant::as_str) == Some("ALL") {
            msg.set("payload", Variant::Array(all))?;
            msg.set("items", Variant::Array(items))?;
            return Ok(("active multiple reading", vec![(0, msg)]));
        }
        let mut out = Vec::with_capacity(values.len() + 1);
        for (item, dv) in self.0.iter().zip(&values) {
            let mut one = msg.clone();
            one.set("topic", item.text.as_str())?;
            set_data_value(&mut one, dv, true, &decoder);
            out.push((0, one));
        }
        msg.set("topic", Variant::Array(items))?;
        msg.set("payload", Variant::Array(all))?;
        out.push((2, msg));
        Ok(("active multiple reading", out))
    }
}

/// Pone en el mensaje el valor de un DataValue, su código de estado y sus
/// marcas de tiempo. Con `now`, las marcas que falten se rellenan con la
/// hora actual, como hace `readmultiple` en Node-RED.
pub fn set_data_value(msg: &mut Msg, dv: &DataValue, now: bool, decoder: &Decoder) {
    let payload = dv
        .value
        .as_ref()
        .map_or(Variant::Null, |v| decoder.to_variant(v));
    let _ = msg.set("payload", payload);
    let _ = msg.set(
        "statusCode",
        status_to_variant(dv.status.unwrap_or_default()),
    );
    let stamp = |ts: &Option<DateTime>| match ts {
        Some(ts) => Some(super::convert::date_to_variant(ts)),
        None if now => Some(super::convert::date_to_variant(&DateTime::now())),
        None => None,
    };
    if let Some(ts) = stamp(&dv.source_timestamp) {
        let _ = msg.set("sourceTimestamp", ts);
    }
    if let Some(ts) = stamp(&dv.server_timestamp) {
        let _ = msg.set("serverTimestamp", ts);
    }
}

/// Las escrituras que se van guardando para `writemultiple`.
#[derive(Default)]
pub struct WriteItems(Vec<WriteItem>);

#[derive(Clone)]
struct WriteItem {
    node_id: NodeId,
    datatype: Option<DataType>,
    value: Variant,
    timestamp: Option<DateTime>,
}

impl WriteItem {
    /// Un elemento de `msg.payload`: `{nodeId, datatype, value, timestamp}`.
    fn from_object(item: &Variant, msg: &Msg) -> Result<Self> {
        let id = item
            .get("nodeId")
            .context("cada elemento de msg.payload necesita nodeId")?;
        let text = id.as_str().unwrap_or_default();
        let datatype = item
            .get("datatype")
            .and_then(Variant::as_str)
            .or_else(|| datatype_suffix(text))
            .or_else(|| msg.get("datatype").and_then(Variant::as_str))
            .filter(|d| !d.is_empty())
            .map(DataType::parse)
            .transpose()?;
        let timestamp = item
            .get("timestamp")
            .or_else(|| msg.get("timestamp"))
            .map(timestamp)
            .transpose()?;
        Ok(WriteItem {
            node_id: node_id_of(id, "nodeId")?,
            datatype,
            value: item.get("value").cloned().unwrap_or_default(),
            timestamp,
        })
    }
}

fn timestamp(value: &Variant) -> Result<DateTime> {
    date_from_variant(value).with_context(|| format!("marca de tiempo no válida: {value}"))
}

impl WriteItems {
    /// Lo que hace `writemultiple` con un mensaje: con un array en
    /// `msg.payload` escribe esos valores; si no, `msg.topic = "clearitems"`
    /// olvida lo guardado, `"writemultiple"` lo escribe todo y cualquier otro
    /// topic guarda `msg.payload` para esa variable. Devuelve el mensaje que
    /// hay que enviar, si hay que enviar alguno.
    pub async fn handle(
        &mut self,
        session: &Session,
        mut msg: Msg,
    ) -> Result<(&'static str, Option<Msg>)> {
        let topic = msg
            .get("topic")
            .and_then(Variant::as_str)
            .unwrap_or_default()
            .to_string();
        let to_write = match msg.get("payload") {
            Some(Variant::Array(items)) => {
                let items = items
                    .iter()
                    .map(|item| WriteItem::from_object(item, &msg))
                    .collect::<Result<Vec<_>>>()?;
                if topic == "writemultiple" {
                    self.0 = items.clone();
                }
                items
            }
            _ => match topic.as_str() {
                "" => bail!("falta el NodeId en msg.topic"),
                "clearitems" => {
                    self.0.clear();
                    return Ok(("clear items", None));
                }
                "writemultiple" => self.0.clone(),
                _ => {
                    let datatype = msg
                        .get("datatype")
                        .and_then(Variant::as_str)
                        .or_else(|| datatype_suffix(&topic))
                        .filter(|d| !d.is_empty())
                        .map(DataType::parse)
                        .transpose()?;
                    let value = msg.get("payload").cloned().unwrap_or_default();
                    if let Some(datatype) = datatype {
                        // Si no vale para el tipo, mejor saberlo ya.
                        from_variant(&value, datatype)?;
                    }
                    let timestamp = msg.get("timestamp").map(timestamp).transpose()?;
                    self.0.push(WriteItem {
                        node_id: resolve_node_id(session, &topic).await?,
                        datatype,
                        value,
                        timestamp,
                    });
                    return Ok(("nodeId stored", None));
                }
            },
        };
        if to_write.is_empty() {
            bail!("no hay valores que escribir");
        }
        let statuses = write_items(session, &to_write).await?;
        msg.set(
            "payload",
            Variant::Array(statuses.into_iter().map(status_to_variant).collect()),
        )?;
        Ok(("values written", Some(msg)))
    }
}

async fn write_items(session: &Session, items: &[WriteItem]) -> Result<Vec<StatusCode>> {
    // Las variables sin tipo se escriben con el tipo que ya tienen.
    let untyped: Vec<ReadValueId> = items
        .iter()
        .filter(|item| item.datatype.is_none())
        .map(|item| ReadValueId::from(item.node_id.clone()))
        .collect();
    let mut current = if untyped.is_empty() {
        Vec::new()
    } else {
        session
            .read(&untyped, TimestampsToReturn::Neither, 0.0)
            .await
            .map_err(|e| anyhow!("no se pudieron leer los tipos: {e}"))?
    }
    .into_iter();
    let mut writes = Vec::with_capacity(items.len());
    for item in items {
        let datatype = match item.datatype {
            Some(t) => t,
            None => current
                .next()
                .and_then(|dv| dv.value)
                .as_ref()
                .and_then(DataType::of)
                .with_context(|| {
                    format!(
                        "no se sabe de qué tipo es {}: indícalo en datatype",
                        item.node_id
                    )
                })?,
        };
        let mut value = DataValue::value_only(from_variant(&item.value, datatype)?);
        value.source_timestamp = item.timestamp;
        writes.push(WriteValue {
            node_id: item.node_id.clone(),
            attribute_id: AttributeId::Value as u32,
            index_range: NumericRange::None,
            value,
        });
    }
    session
        .write(&writes)
        .await
        .map_err(|e| anyhow!("no se pudieron escribir los valores: {e}"))
}

/// Los atributos de un nodo con los nombres que usa node-opcua.
const ATTRIBUTES: &[(u32, &str)] = &[
    (1, "nodeId"),
    (2, "nodeClass"),
    (3, "browseName"),
    (4, "displayName"),
    (5, "description"),
    (6, "writeMask"),
    (7, "userWriteMask"),
    (8, "isAbstract"),
    (9, "symmetric"),
    (10, "inverseName"),
    (11, "containsNoLoops"),
    (12, "eventNotifier"),
    (13, "value"),
    (14, "dataType"),
    (15, "valueRank"),
    (16, "arrayDimensions"),
    (17, "accessLevel"),
    (18, "userAccessLevel"),
    (19, "minimumSamplingInterval"),
    (20, "historizing"),
    (21, "executable"),
    (22, "userExecutable"),
    (23, "dataTypeDefinition"),
    (24, "rolePermissions"),
    (25, "userRolePermissions"),
    (26, "accessRestrictions"),
    (27, "accessLevelEx"),
];

/// `info`: todos los atributos que tenga el nodo, cada uno con su nombre
/// (`nodeClass`, `browseName`, `dataType`, `value`…), más `statusCode`.
pub async fn read_all_attributes(
    session: &Arc<Session>,
    types: &TypeCache,
    node_id: &NodeId,
) -> Result<Object> {
    let to_read: Vec<ReadValueId> = ATTRIBUTES
        .iter()
        .map(|(id, _)| ReadValueId {
            node_id: node_id.clone(),
            attribute_id: *id,
            index_range: NumericRange::None,
            data_encoding: QualifiedName::null(),
        })
        .collect();
    let values = session
        .read(&to_read, TimestampsToReturn::Neither, 0.0)
        .await
        .map_err(|e| anyhow!("no se pudieron leer los atributos de {node_id}: {e}"))?;
    let first = values
        .first()
        .and_then(|dv| dv.status)
        .unwrap_or(StatusCode::Good);
    if first.is_bad() {
        bail!("no se pudieron leer los atributos de {node_id}: {first}");
    }
    let needed = values.iter().any(|dv| dv.value.as_ref().is_some_and(has_structure));
    let decoder = types.decoder(session, needed).await;
    let mut map = Object::new();
    for ((_, name), dv) in ATTRIBUTES.iter().zip(&values) {
        if dv.status.is_some_and(|s| s.is_bad()) {
            continue;
        }
        if let Some(value) = &dv.value {
            map.insert((*name).into(), decoder.to_variant(value));
        }
    }
    map.insert("statusCode".into(), status_to_variant(first));
    Ok(map)
}

/// Un valor con su tipo, como un `Variant` de node-opcua en JSON:
/// `{dataType, arrayType, value}`.
fn typed(value: &Ua, decoder: &Decoder) -> Variant {
    let (data_type, array_type) = match value {
        Ua::Empty => ("Null".to_string(), "Scalar"),
        Ua::Array(a) => (format!("{:?}", a.value_type), "Array"),
        other => (
            other
                .scalar_type_id()
                .map_or_else(|| "Null".to_string(), |t| format!("{t:?}")),
            "Scalar",
        ),
    };
    let mut map = Object::new();
    map.insert("dataType".into(), data_type.into());
    map.insert("arrayType".into(), array_type.into());
    map.insert("value".into(), decoder.to_variant(value));
    Variant::Object(map)
}

/// Un argumento de entrada de `method`: `{dataType, value}` y, para arrays,
/// `valueRank` de 1 o más. Las estructuras, `{dataType: "ExtensionObject",
/// typeid, value}`, como en node-red-contrib-opcua.
async fn method_argument(session: &Arc<Session>, types: &TypeCache, arg: &Variant) -> Result<Ua> {
    let name = arg
        .get("dataType")
        .and_then(Variant::as_str)
        .with_context(|| format!("al argumento {arg} le falta dataType"))?;
    let mut datatype = DataType::parse(name)?;
    if arg
        .get("valueRank")
        .and_then(Variant::as_f64)
        .is_some_and(|rank| rank >= 1.0)
    {
        datatype.array = true;
    }
    let value = arg.get("value").unwrap_or(&Variant::Null);
    if datatype.scalar != opcua::types::VariantScalarTypeId::ExtensionObject {
        return from_variant(value, datatype);
    }
    let type_id = arg
        .get("typeid")
        .or_else(|| arg.get("typeId"))
        .and_then(Variant::as_str)
        .with_context(|| {
            format!("al argumento {arg} le falta typeid, el NodeId del tipo de la estructura")
        })?;
    let type_id = parse_node_id(type_id)?;
    types
        .get(session)
        .await?
        .encode(&type_id, value, datatype.array)
}

/// `method`: llama al método `msg.methodId` del objeto `msg.objectId` con
/// `msg.inputArguments`. Deja el resultado completo en `msg.result`, los
/// argumentos de salida con su tipo en `msg.output` y sus valores en
/// `msg.payload` (el valor solo, si hay un único argumento de salida).
pub async fn call_method(session: &Arc<Session>, types: &TypeCache, msg: &mut Msg) -> Result<()> {
    let object_id = node_id_of(
        msg.get("objectId").context("falta msg.objectId")?,
        "msg.objectId",
    )?;
    let method_id = node_id_of(
        msg.get("methodId").context("falta msg.methodId")?,
        "msg.methodId",
    )?;
    let inputs = match msg.get("inputArguments") {
        None | Some(Variant::Null) => Vec::new(),
        Some(Variant::Array(args)) => {
            let mut inputs = Vec::with_capacity(args.len());
            for arg in args {
                inputs.push(method_argument(session, types, arg).await?);
            }
            inputs
        }
        Some(other) => bail!("msg.inputArguments debe ser un array, no {other}"),
    };
    let request = CallMethodRequest {
        object_id,
        method_id: method_id.clone(),
        input_arguments: Some(inputs),
    };
    let result = session
        .call(vec![request])
        .await
        .map_err(|e| anyhow!("no se pudo llamar al método {method_id}: {e}"))?
        .into_iter()
        .next()
        .context("respuesta vacía")?;
    if result.status_code.is_bad() {
        bail!("el método {method_id} devolvió {}", result.status_code);
    }
    let outputs = result.output_arguments.unwrap_or_default();
    let decoder = types
        .decoder(session, outputs.iter().any(has_structure))
        .await;
    let output: Vec<Variant> = outputs.iter().map(|v| typed(v, &decoder)).collect();
    let mut summary = Object::new();
    summary.insert("statusCode".into(), status_to_variant(result.status_code));
    summary.insert(
        "inputArgumentResults".into(),
        Variant::Array(
            result
                .input_argument_results
                .unwrap_or_default()
                .into_iter()
                .map(status_to_variant)
                .collect(),
        ),
    );
    summary.insert("outputArguments".into(), Variant::Array(output.clone()));
    msg.set("result", Variant::Object(summary))?;
    msg.set("output", Variant::Array(output))?;
    let payload = match outputs.as_slice() {
        [one] => decoder.to_variant(one),
        many => Variant::Array(many.iter().map(|v| decoder.to_variant(v)).collect()),
    };
    msg.set("payload", payload)?;
    Ok(())
}

/// `history`: el historial de `node_id` entre `msg.start` y `msg.end`
/// (milisegundos o texto ISO 8601; por defecto, la última hora), en bruto
/// (`msg.aggregate = "raw"`) o agregado (`min`, `max`, `ave`,
/// `interpolative`). Devuelve `{statusCode, continuationPoint, historyData:
/// {dataValues}}`, como node-opcua.
pub async fn read_history(
    session: &Arc<Session>,
    types: &TypeCache,
    node_id: &NodeId,
    msg: &Msg,
) -> Result<Variant> {
    let end = match msg.get("end") {
        Some(v) if !v.is_null() => timestamp(v)?,
        _ => DateTime::from(Utc::now()),
    };
    let start = match msg.get("start") {
        Some(v) if !v.is_null() => timestamp(v)?,
        _ => DateTime::from(end.as_chrono() - chrono::Duration::hours(1)),
    };
    let aggregate = msg
        .get("aggregate")
        .and_then(Variant::as_str)
        .unwrap_or_default();
    let action = match aggregate {
        "raw" => {
            let num_values = match msg.get("numValuesPerNode") {
                Some(Variant::String(s)) => s.trim().parse().ok(),
                Some(v) => v.as_u64(),
                None => None,
            }
            .unwrap_or(1000);
            HistoryReadAction::ReadRawModifiedDetails(ReadRawModifiedDetails {
                is_read_modified: false,
                start_time: start,
                end_time: end,
                num_values_per_node: u32::try_from(num_values).unwrap_or(u32::MAX),
                return_bounds: msg
                    .get("returnBounds")
                    .and_then(Variant::as_bool)
                    .unwrap_or(false),
            })
        }
        "min" | "max" | "ave" | "interpolative" => {
            let function = match aggregate {
                "min" => 2346,
                "max" => 2347,
                "ave" => 2342,
                _ => 2341,
            };
            let interval = (end.as_chrono() - start.as_chrono()).num_milliseconds();
            HistoryReadAction::ReadProcessedDetails(ReadProcessedDetails {
                start_time: start,
                end_time: end,
                processing_interval: interval as f64,
                aggregate_type: Some(vec![ns0(function)]),
                aggregate_configuration: AggregateConfiguration {
                    use_server_capabilities_defaults: true,
                    ..Default::default()
                },
            })
        }
        "" => bail!("falta msg.aggregate: raw, min, max, ave o interpolative"),
        other => bail!("msg.aggregate no válido: «{other}»"),
    };
    let to_read = HistoryReadValueId {
        node_id: node_id.clone(),
        index_range: NumericRange::None,
        data_encoding: QualifiedName::null(),
        continuation_point: ByteString::null(),
    };
    let result = session
        .history_read(action, TimestampsToReturn::Both, false, &[to_read])
        .await
        .map_err(|e| anyhow!("no se pudo leer el historial de {node_id}: {e}"))?
        .into_iter()
        .next()
        .context("respuesta vacía")?;
    let values = result
        .history_data
        .inner_as::<HistoryData>()
        .and_then(|data| data.data_values.as_deref())
        .unwrap_or_default();
    let needed = values
        .iter()
        .any(|dv| dv.value.as_ref().is_some_and(has_structure));
    let decoder = types.decoder(session, needed).await;
    let values: Vec<Variant> = values.iter().map(|dv| decoder.data_value(dv)).collect();
    let mut history = Object::new();
    history.insert("dataValues".into(), Variant::Array(values));
    let mut map = Object::new();
    map.insert("statusCode".into(), status_to_variant(result.status_code));
    map.insert(
        "continuationPoint".into(),
        to_variant(&Ua::ByteString(result.continuation_point)),
    );
    map.insert("historyData".into(), Variant::Object(history));
    Ok(Variant::Object(map))
}

/// Los NodeId de `msg.payload` para `register` y `unregister`.
pub fn payload_node_ids(msg: &Msg) -> Result<Vec<NodeId>> {
    let ids = match msg.get("payload") {
        Some(Variant::Array(ids)) if !ids.is_empty() => ids,
        _ => bail!("msg.payload debe ser un array con los NodeId"),
    };
    ids.iter()
        .map(|id| node_id_of(id, "cada elemento de msg.payload"))
        .collect()
}

/// Las referencias de `node_id` de un tipo (y sus subtipos) en un sentido.
async fn references(
    session: &Session,
    node_id: &NodeId,
    reference: u32,
    direction: BrowseDirection,
    node_class_mask: u32,
) -> Result<Vec<ReferenceDescription>> {
    let description = BrowseDescription {
        node_id: node_id.clone(),
        browse_direction: direction,
        reference_type_id: ns0(reference),
        include_subtypes: true,
        node_class_mask,
        result_mask: BrowseResultMask::All as u32,
    };
    let result = session
        .browse(&[description], 0, None)
        .await
        .map_err(|e| anyhow!("no se pudo explorar {node_id}: {e}"))?
        .into_iter()
        .next()
        .context("respuesta vacía")?;
    if result.status_code.is_bad() {
        bail!("no se pudo explorar {node_id}: {}", result.status_code);
    }
    Ok(result.references.unwrap_or_default())
}

/// Los campos de un tipo de evento y de sus supertipos, como
/// `extractConditionFields` de node-opcua: el nombre de cada variable del
/// tipo y, para las que son componentes, también sus propiedades
/// (`EnabledState.Id`).
pub async fn event_fields(session: &Session, event_type: &NodeId) -> Result<Vec<String>> {
    const VARIABLE: u32 = 2;
    let mut chain = vec![event_type.clone()];
    while chain.len() < 32 && chain.last() != Some(&ns0(BASE_EVENT_TYPE)) {
        let last = chain.last().cloned().unwrap_or_default();
        let parents = references(session, &last, HAS_SUBTYPE, BrowseDirection::Inverse, 0).await?;
        match parents.into_iter().next() {
            Some(parent) => chain.push(parent.node_id.node_id),
            None => break,
        }
    }
    let mut fields = Vec::new();
    for type_id in chain.iter().rev() {
        for r in references(
            session,
            type_id,
            AGGREGATES,
            BrowseDirection::Forward,
            VARIABLE,
        )
        .await?
        {
            let name = r.browse_name.name.as_ref().to_string();
            if !fields.contains(&name) {
                fields.push(name.clone());
            }
            if r.reference_type_id == ns0(HAS_COMPONENT) {
                let target = r.node_id.node_id;
                for p in references(
                    session,
                    &target,
                    HAS_PROPERTY,
                    BrowseDirection::Forward,
                    VARIABLE,
                )
                .await?
                {
                    let sub = format!("{name}.{}", p.browse_name.name.as_ref());
                    if !fields.contains(&sub) {
                        fields.push(sub);
                    }
                }
            }
        }
    }
    Ok(fields)
}

/// El filtro de eventos con esos campos y, si se indica, solo los eventos
/// de un tipo (y sus subtipos).
pub fn event_filter(fields: &[String], event_type: Option<&NodeId>) -> ExtensionObject {
    let select_clauses = fields
        .iter()
        .map(|field| SimpleAttributeOperand {
            type_definition_id: ns0(BASE_EVENT_TYPE),
            browse_path: Some(field.split('.').map(qualified).collect()),
            attribute_id: AttributeId::Value as u32,
            index_range: NumericRange::None,
        })
        .collect();
    let where_clause = ContentFilter {
        elements: event_type.map(|t| {
            vec![ContentFilterElement {
                filter_operator: FilterOperator::OfType,
                filter_operands: Some(vec![ExtensionObject::from_message(LiteralOperand {
                    value: Ua::NodeId(Box::new(t.clone())),
                })]),
            }]
        }),
    };
    ExtensionObject::from_message(EventFilter {
        select_clauses: Some(select_clauses),
        where_clause,
    })
}

/// El mensaje de un evento: `msg.payload` con un campo por nombre (sin los
/// que llegan vacíos; `EventId` en hexadecimal, como en UaExpert, y en bytes
/// en `_EventId`) y `msg.topic` con `ConditionId`, `EventId` o `EventType`.
pub fn event_msg(fields: &[String], values: &[Ua]) -> Msg {
    let mut payload = Object::new();
    for (name, value) in fields.iter().zip(values) {
        match value {
            Ua::Empty => {}
            Ua::ByteString(bytes) if name == "EventId" => {
                let hex: String = bytes
                    .value
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                payload.insert(name.clone(), format!("0x{hex}").into());
                payload.insert(format!("_{name}"), to_variant(value));
            }
            other => {
                payload.insert(name.clone(), to_variant(other));
            }
        }
    }
    let topic = if fields.is_empty() {
        Variant::from("No EventFields")
    } else {
        ["ConditionId", "EventId", "EventType"]
            .iter()
            .find_map(|key| payload.get(*key).cloned())
            .unwrap_or_default()
    };
    let mut msg = Msg::with_payload(Variant::Object(payload));
    let _ = msg.set("topic", topic);
    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_browse_paths_like_node_opcua() {
        let path = parse_browse_path("/Objects/3:Simulation.3:Counter").unwrap();
        assert_eq!(path.starting_node, ns0(ROOT_FOLDER));
        let elements = path.relative_path.elements.unwrap();
        let names: Vec<_> = elements
            .iter()
            .map(|e| (e.target_name.namespace_index, e.target_name.name.as_ref()))
            .collect();
        assert_eq!(names, [(0, "Objects"), (3, "Simulation"), (3, "Counter")]);
        assert_eq!(elements[0].reference_type_id, ns0(HIERARCHICAL_REFERENCES));
        assert_eq!(elements[2].reference_type_id, ns0(AGGREGATES));

        let escaped = parse_browse_path("/2:a&/b").unwrap();
        let only = &escaped.relative_path.elements.unwrap()[0];
        assert_eq!(only.target_name, QualifiedName::new(2, "a/b"));

        assert!(parse_browse_path("Objects").is_err());
        assert!(parse_browse_path("/Objects//x").is_err());
        assert!(parse_browse_path("/<HasChild>x").is_err());
        assert!(parse_browse_path("").is_err());
    }

    #[test]
    fn builds_event_messages() {
        let fields = vec![
            "EventId".to_string(),
            "Message".to_string(),
            "Severity".to_string(),
            "SourceName".to_string(),
        ];
        let values = vec![
            Ua::ByteString(ByteString::from(vec![0xab, 0x01])),
            Ua::from("alarma"),
            Ua::UInt16(500),
            Ua::Empty,
        ];
        let msg = event_msg(&fields, &values);
        assert_eq!(msg.get("topic"), Some(&Variant::from("0xab01")));
        let payload = msg.get("payload").unwrap();
        assert_eq!(payload.get("Severity"), Some(&Variant::from(500_u32)));
        assert_eq!(
            payload.get("_EventId"),
            Some(&Variant::bytes(vec![0xab, 1]))
        );
        assert_eq!(payload.get("SourceName"), None);
    }
}
