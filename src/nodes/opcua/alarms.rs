//! `acknowledge`: reconoce una alarma (una condición de OPC UA) con su
//! método Acknowledge, el EventId del último evento y un comentario.

use anyhow::{Context, Result, anyhow, bail};
use opcua::client::Session;
use opcua::types::{
    BrowsePath, ByteString, LocalizedText, MethodId, NodeId, QualifiedName, ReadValueId,
    RelativePath, RelativePathElement, TimestampsToReturn, Variant as Ua,
};

use super::convert::byte_vec;
use super::files::{call, methods};
use super::services::resolve_node_id;
use crate::msg::Msg;
use crate::value::to_js_string;
use crate::variant::Variant;

const HIERARCHICAL_REFERENCES: u32 = 33;

/// Cómo acabó el reconocimiento.
pub enum Acknowledged {
    Now,
    /// La alarma ya estaba reconocida (`AckedState/Id` es `true`): no se
    /// llama al método, como en node-red-contrib-opcua.
    Already,
}

/// Un EventId: bytes, un array de bytes o texto hexadecimal (como lo da la
/// acción `events` en `EventId`).
fn event_id(value: &Variant) -> Result<Vec<u8>> {
    if let Variant::String(text) = value {
        let text = text.trim();
        let text = text.strip_prefix("0x").unwrap_or(text);
        if text.len() % 2 != 0 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("msg.eventId debe ser hexadecimal, no «{text}»");
        }
        return (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).map_err(|e| anyhow!("{e}")))
            .collect();
    }
    byte_vec(value).with_context(|| format!("msg.eventId no vale como EventId: {value}"))
}

async fn read_value(session: &Session, node_id: &NodeId) -> Result<Option<Ua>> {
    let dv = session
        .read(
            &[ReadValueId::from(node_id.clone())],
            TimestampsToReturn::Neither,
            0.0,
        )
        .await
        .map_err(|e| anyhow!("no se pudo leer {node_id}: {e}"))?
        .into_iter()
        .next()
        .context("respuesta vacía")?;
    if let Some(status) = dv.status.filter(|s| s.is_bad()) {
        bail!("no se pudo leer {node_id}: {status}");
    }
    Ok(dv.value)
}

/// Si la condición ya está reconocida. Si no tiene `AckedState/Id` (o no se
/// puede leer), se da por no reconocida y se intenta igualmente.
async fn already_acknowledged(session: &Session, condition: &NodeId) -> bool {
    let element = |name: &str| RelativePathElement {
        reference_type_id: NodeId::new(0, HIERARCHICAL_REFERENCES),
        is_inverse: false,
        include_subtypes: true,
        target_name: QualifiedName::new(0, name),
    };
    let path = BrowsePath {
        starting_node: condition.clone(),
        relative_path: RelativePath {
            elements: Some(vec![element("AckedState"), element("Id")]),
        },
    };
    let Ok(results) = session.translate_browse_paths_to_node_ids(&[path]).await else {
        return false;
    };
    let Some(target) = results
        .into_iter()
        .next()
        .filter(|r| r.status_code.is_good())
        .and_then(|r| r.targets.into_iter().flatten().next())
    else {
        return false;
    };
    matches!(
        read_value(session, &target.target_id.node_id).await,
        Ok(Some(Ua::Boolean(true)))
    )
}

/// Reconoce la condición de `msg.topic` con `msg.eventId` (o el valor de la
/// variable `msg.conditionId`, que lleva el EventId) y `msg.comment`.
pub async fn acknowledge(session: &Session, msg: &Msg) -> Result<Acknowledged> {
    let topic = msg
        .get("topic")
        .and_then(Variant::as_str)
        .unwrap_or_default();
    if topic.is_empty() {
        bail!("falta en msg.topic el NodeId de la alarma");
    }
    let condition = resolve_node_id(session, topic).await?;
    let given = |key: &str| msg.get(key).filter(|v| !v.is_null());
    let event_id = match (given("eventId"), given("conditionId")) {
        (Some(id), _) => event_id(id)?,
        (None, Some(id)) => {
            let text = id
                .as_str()
                .with_context(|| format!("msg.conditionId debe ser un NodeId, no {id}"))?;
            let node_id = resolve_node_id(session, text).await?;
            match read_value(session, &node_id).await? {
                Some(Ua::ByteString(bytes)) if !bytes.is_null_or_empty() => {
                    bytes.value.unwrap_or_default()
                }
                other => bail!("{node_id} no tiene un EventId, sino {other:?}"),
            }
        }
        (None, None) => bail!("falta el EventId: en msg.eventId o en msg.conditionId"),
    };
    if already_acknowledged(session, &condition).await {
        return Ok(Acknowledged::Already);
    }
    let comment = match given("comment") {
        None => LocalizedText::new("", ""),
        Some(v @ Variant::Object(_)) => LocalizedText::new(
            v.get("locale").and_then(Variant::as_str).unwrap_or(""),
            &v.get("text").map(to_js_string).unwrap_or_default(),
        ),
        Some(other) => LocalizedText::new("", &to_js_string(other)),
    };
    let [method] = methods(
        session,
        &condition,
        [(
            "Acknowledge",
            MethodId::AcknowledgeableConditionType_Acknowledge,
        )],
    )
    .await?;
    let inputs = vec![
        Ua::ByteString(ByteString::from(event_id)),
        Ua::LocalizedText(Box::new(comment)),
    ];
    call(session, &condition, &method, inputs)
        .await
        .with_context(|| format!("no se pudo reconocer la alarma {condition}"))?;
    Ok(Acknowledged::Now)
}
