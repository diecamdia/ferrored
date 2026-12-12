//! Nodos que escuchan a otros nodos en vez de recibir por cable: `catch`
//! (errores), `status` (cambios de estado) y `complete` (mensajes terminados).
//!
//! Aquí solo se decide quién escucha a quién, al desplegar. El envío lo hace
//! el runtime; los nodos en sí se limitan a reenviar lo que reciben.

use std::collections::HashMap;

use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::flow::{Flow, NodeConfig};
use crate::msg::Msg;

/// Los nodos que escuchan a un nodo concreto.
#[derive(Default)]
pub(crate) struct Listeners {
    /// Ordenados: primero los normales y al final los de «solo no capturados».
    pub catch: Vec<Catcher>,
    pub status: Vec<mpsc::Sender<Msg>>,
    pub complete: Vec<mpsc::Sender<Msg>>,
}

pub(crate) struct Catcher {
    pub tx: mpsc::Sender<Msg>,
    /// Solo recibe los errores que ningún otro `catch` ha recogido.
    pub uncaught: bool,
}

/// A qué nodos escucha un `catch`, `status` o `complete`.
enum Scope {
    /// Todos los de su pestaña.
    Flow,
    /// Los de su mismo grupo, incluidos los grupos anidados.
    Group,
    Nodes(Vec<String>),
}

fn scope_of(listener: &NodeConfig) -> Result<Scope> {
    match listener.props.get("scope") {
        // Un `complete` sin nodos elegidos no escucha a ninguno.
        None | Some(Value::Null) if listener.kind == "complete" => Ok(Scope::Nodes(Vec::new())),
        None | Some(Value::Null) => Ok(Scope::Flow),
        Some(Value::String(s)) if s == "group" => Ok(Scope::Group),
        Some(Value::Array(ids)) => ids
            .iter()
            .map(|id| id.as_str().map(str::to_string))
            .collect::<Option<_>>()
            .map(Scope::Nodes)
            .ok_or_else(|| anyhow!("la lista de nodos a escuchar debe contener ids")),
        Some(other) => bail!("ámbito no válido: {other}"),
    }
}

fn group_of(node: &NodeConfig) -> Option<&str> {
    node.props.get("g").and_then(Value::as_str)
}

/// Calcula, para cada nodo en marcha, quién le escucha.
pub(crate) fn resolve(
    flow: &Flow,
    running: &[&NodeConfig],
    inputs: &HashMap<String, mpsc::Sender<Msg>>,
) -> Result<HashMap<String, Listeners>> {
    let parents: HashMap<&str, Option<&str>> = flow
        .nodes
        .iter()
        .filter(|n| n.kind == "group")
        .map(|n| (n.id.as_str(), group_of(n)))
        .collect();
    let inside = |node: &NodeConfig, group: &str| {
        let mut current = group_of(node);
        // El tope evita dar vueltas si los grupos formaran un ciclo.
        for _ in 0..=parents.len() {
            match current {
                Some(g) if g == group => return true,
                Some(g) => current = parents.get(g).copied().flatten(),
                None => return false,
            }
        }
        false
    };

    let mut listeners: HashMap<String, Listeners> = HashMap::new();
    for listener in running {
        if !matches!(listener.kind.as_str(), "catch" | "status" | "complete") {
            continue;
        }
        let Some(tx) = inputs.get(&listener.id) else {
            continue;
        };
        let scope = scope_of(listener)
            .with_context(|| format!("nodo «{}» (id {})", listener.label(), listener.id))?;
        let uncaught = listener.props.get("uncaught") == Some(&Value::Bool(true));

        for target in running {
            let applies = target.id != listener.id
                && match &scope {
                    Scope::Nodes(ids) => ids.contains(&target.id),
                    Scope::Flow => target.z == listener.z,
                    Scope::Group => {
                        target.z == listener.z
                            && group_of(listener).is_some_and(|group| inside(target, group))
                    }
                };
            if !applies {
                continue;
            }
            let entry = listeners.entry(target.id.clone()).or_default();
            match listener.kind.as_str() {
                "catch" => entry.catch.push(Catcher { tx: tx.clone(), uncaught }),
                "status" => entry.status.push(tx.clone()),
                _ => entry.complete.push(tx.clone()),
            }
        }
    }
    for entry in listeners.values_mut() {
        entry.catch.sort_by_key(|catcher| catcher.uncaught);
    }
    Ok(listeners)
}
