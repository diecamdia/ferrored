//! Lectura del formato `flows.json` de Node-RED.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::subflow::{Env, Role};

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
    /// Todos los nodos del flujo, para resolver nodos de configuración.
    #[serde(skip)]
    all: Arc<HashMap<String, NodeConfig>>,
    /// El id en la plantilla de un nodo que sale de un subflujo.
    #[serde(skip)]
    pub(crate) alias: Option<String>,
    /// Las variables que ve: las de sus subflujos, su pestaña y el proceso.
    #[serde(skip)]
    pub(crate) env: Env,
    #[serde(skip)]
    pub(crate) role: Role,
}

impl NodeConfig {
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            format!("{}:{}", self.kind, self.id)
        } else {
            self.name.clone()
        }
    }

    /// Otro nodo del mismo flujo, normalmente uno de configuración
    /// (`mqtt-broker`, `tls-config`…) al que este hace referencia por id.
    pub fn config_node(&self, id: &str) -> Option<&NodeConfig> {
        self.all.get(id)
    }

    /// Todos los nodos del mismo flows.json, también los deshabilitados.
    pub fn flow_nodes(&self) -> impl Iterator<Item = &NodeConfig> {
        self.all.values()
    }

    /// Las variables de entorno como las ve el nodo: las de los subflujos en los
    /// que está, las de su pestaña y las del proceso.
    pub fn env(&self) -> &Env {
        &self.env
    }

    /// Deserializa la configuración propia del tipo de nodo.
    pub fn parse<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_value(Value::Object(self.props.clone()))
            .context("configuración no válida")
    }
}

/// Entradas que organizan el editor pero no se ejecutan.
pub(crate) const STRUCTURAL: &[&str] = &["tab", "group", "comment", "subflow", "global-config"];

/// Pone los enlaces de los `link out` como cables hacia sus `link in`, que es
/// lo que hace Node-RED al cargar los flujos. El enlace está normalmente en los
/// dos extremos, pero basta con que esté en uno.
fn connect_links(nodes: &mut [NodeConfig]) {
    let mut links: HashMap<String, Vec<String>> = HashMap::new();
    for node in nodes.iter() {
        let ends = node.props.get("links").and_then(Value::as_array);
        for end in ends.into_iter().flatten().filter_map(Value::as_str) {
            let (out, target) = match node.kind.as_str() {
                "link out" => (node.id.as_str(), end),
                "link in" => (end, node.id.as_str()),
                _ => continue,
            };
            let targets = links.entry(out.to_string()).or_default();
            if !targets.iter().any(|known| known == target) {
                targets.push(target.to_string());
            }
        }
    }
    for node in nodes.iter_mut().filter(|n| n.kind == "link out") {
        node.wires = vec![links.remove(&node.id).unwrap_or_default()];
    }
}

#[derive(Debug, Clone)]
pub struct Flow {
    pub nodes: Vec<NodeConfig>,
}

impl Flow {
    pub fn from_json(json: &str) -> Result<Self> {
        let entries: Vec<Value> =
            serde_json::from_str(json).context("flows.json debe ser un array JSON de nodos")?;
        let mut nodes: Vec<NodeConfig> = entries
            .into_iter()
            .enumerate()
            .map(|(i, entry)| {
                serde_json::from_value(entry).with_context(|| format!("entrada nº {i} de flows.json"))
            })
            .collect::<Result<_>>()?;
        connect_links(&mut nodes);
        Ok(Self::linked(nodes))
    }

    /// Un flujo en el que cada nodo conoce a los demás.
    pub(crate) fn linked(mut nodes: Vec<NodeConfig>) -> Self {
        for node in &mut nodes {
            node.all = Arc::default();
        }
        let all: Arc<HashMap<String, NodeConfig>> =
            Arc::new(nodes.iter().map(|n| (n.id.clone(), n.clone())).collect());
        for node in &mut nodes {
            node.all = all.clone();
        }
        Flow { nodes }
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
