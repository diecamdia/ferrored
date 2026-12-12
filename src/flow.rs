//! Lectura del formato `flows.json` de Node-RED.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// Una entrada de flows.json: los campos comunes a todos los nodos y, en
/// `props`, el resto de la configuración propia de cada tipo.
#[derive(Debug, Clone, Deserialize)]
pub struct NodeConfig {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    /// Pestaña (o subflujo) a la que pertenece.
    #[serde(default)]
    pub z: Option<String>,
    /// Un array de ids de destino por cada puerto de salida.
    #[serde(default)]
    pub wires: Vec<Vec<String>>,
    /// Nodo deshabilitado en el editor.
    #[serde(default)]
    pub d: bool,
    #[serde(flatten)]
    pub props: Map<String, Value>,
}

impl NodeConfig {
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            format!("{}:{}", self.kind, self.id)
        } else {
            self.name.clone()
        }
    }

    /// Deserializa la configuración propia del tipo de nodo.
    pub fn parse<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_value(Value::Object(self.props.clone()))
            .context("configuración no válida")
    }
}

/// Entradas que organizan el editor pero no se ejecutan.
const STRUCTURAL: &[&str] = &["tab", "group", "comment", "subflow", "global-config"];

#[derive(Debug, Clone)]
pub struct Flow {
    pub nodes: Vec<NodeConfig>,
}

impl Flow {
    pub fn from_json(json: &str) -> Result<Self> {
        let entries: Vec<Value> =
            serde_json::from_str(json).context("flows.json debe ser un array JSON de nodos")?;
        let nodes = entries
            .into_iter()
            .enumerate()
            .map(|(i, entry)| {
                serde_json::from_value(entry).with_context(|| format!("entrada nº {i} de flows.json"))
            })
            .collect::<Result<_>>()?;
        Ok(Flow { nodes })
    }

    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let json = std::fs::read_to_string(path)
            .with_context(|| format!("no se pudo leer {}", path.display()))?;
        Self::from_json(&json).with_context(|| format!("no se pudo interpretar {}", path.display()))
    }

    /// Los nodos que hay que poner en marcha: fuera pestañas, grupos y
    /// comentarios, lo deshabilitado y el interior de las plantillas de subflujo.
    pub fn runnable(&self) -> Vec<&NodeConfig> {
        let off: HashSet<&str> = self
            .nodes
            .iter()
            .filter(|n| {
                n.kind == "subflow"
                    || (n.kind == "tab" && n.props.get("disabled") == Some(&Value::Bool(true)))
            })
            .map(|n| n.id.as_str())
            .collect();
        self.nodes
            .iter()
            .filter(|n| !STRUCTURAL.contains(&n.kind.as_str()))
            .filter(|n| !n.d)
            .filter(|n| !n.z.as_deref().is_some_and(|z| off.contains(z)))
            .collect()
    }
}
