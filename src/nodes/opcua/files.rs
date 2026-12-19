//! `readfile` y `writefile`: leer y escribir un fichero de un servidor OPC UA
//! (un objeto de tipo FileType) con sus métodos Open, Read, Write y Close.

use anyhow::{Context, Result, anyhow, bail};
use opcua::client::Session;
use opcua::types::{
    BrowsePath, ByteString, CallMethodRequest, MethodId, NodeId, QualifiedName, RelativePath,
    RelativePathElement, Variant as Ua,
};

/// Lo que se lee o se escribe en cada llamada. Cabe con holgura en los
/// mensajes de cualquier servidor.
const CHUNK: usize = 32 * 1024;

/// Modos de Open (OPC UA, parte 20): solo lectura y solo escritura. Como
/// node-red-contrib-opcua, se escribe sin borrar antes el contenido.
const READ: u8 = 1;
const WRITE: u8 = 2;

const HIERARCHICAL_REFERENCES: u32 = 33;

/// Los NodeId de los métodos de `object` con esos nombres (en el espacio 0):
/// los de la instancia si se encuentran y, si no, los del tipo, que también
/// se pueden llamar sobre la instancia.
pub async fn methods<const N: usize>(
    session: &Session,
    object: &NodeId,
    names: [(&str, MethodId); N],
) -> Result<[NodeId; N]> {
    let paths: Vec<BrowsePath> = names
        .iter()
        .map(|(name, _)| BrowsePath {
            starting_node: object.clone(),
            relative_path: RelativePath {
                elements: Some(vec![RelativePathElement {
                    reference_type_id: NodeId::new(0, HIERARCHICAL_REFERENCES),
                    is_inverse: false,
                    include_subtypes: true,
                    target_name: QualifiedName::new(0, *name),
                }]),
            },
        })
        .collect();
    let results = session
        .translate_browse_paths_to_node_ids(&paths)
        .await
        .map_err(|e| anyhow!("no se pudieron buscar los métodos de {object}: {e}"))?;
    let mut ids = names.map(|(_, global)| NodeId::from(global));
    for (id, result) in ids.iter_mut().zip(results) {
        if result.status_code.is_good()
            && let Some(target) = result.targets.into_iter().flatten().next()
        {
            *id = target.target_id.node_id;
        }
    }
    Ok(ids)
}

/// Llama a un método y devuelve sus argumentos de salida.
pub async fn call(
    session: &Session,
    object: &NodeId,
    method: &NodeId,
    inputs: Vec<Ua>,
) -> Result<Vec<Ua>> {
    let request = CallMethodRequest {
        object_id: object.clone(),
        method_id: method.clone(),
        input_arguments: Some(inputs),
    };
    let result = session
        .call(vec![request])
        .await
        .map_err(|e| anyhow!("no se pudo llamar al método {method}: {e}"))?
        .into_iter()
        .next()
        .context("respuesta vacía")?;
    if result.status_code.is_bad() {
        bail!("el método {method} devolvió {}", result.status_code);
    }
    Ok(result.output_arguments.unwrap_or_default())
}

struct File<'a> {
    session: &'a Session,
    node: &'a NodeId,
    open: NodeId,
    close: NodeId,
    read: NodeId,
    write: NodeId,
}

impl<'a> File<'a> {
    async fn new(session: &'a Session, node: &'a NodeId) -> Result<Self> {
        let [open, close, read, write] = methods(
            session,
            node,
            [
                ("Open", MethodId::FileType_Open),
                ("Close", MethodId::FileType_Close),
                ("Read", MethodId::FileType_Read),
                ("Write", MethodId::FileType_Write),
            ],
        )
        .await?;
        Ok(File {
            session,
            node,
            open,
            close,
            read,
            write,
        })
    }

    async fn open(&self, mode: u8) -> Result<u32> {
        let outputs = call(self.session, self.node, &self.open, vec![Ua::Byte(mode)])
            .await
            .with_context(|| format!("no se pudo abrir el fichero {}", self.node))?;
        match outputs.first() {
            Some(Ua::UInt32(handle)) => Ok(*handle),
            other => bail!("Open devolvió {other:?} en vez de un UInt32"),
        }
    }

    async fn close(&self, handle: u32) -> Result<()> {
        call(
            self.session,
            self.node,
            &self.close,
            vec![Ua::UInt32(handle)],
        )
        .await
        .with_context(|| format!("no se pudo cerrar el fichero {}", self.node))?;
        Ok(())
    }

    /// Lee hasta que el servidor devuelve un bloque vacío: el final.
    async fn read_all(&self, handle: u32) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        loop {
            let inputs = vec![Ua::UInt32(handle), Ua::Int32(CHUNK as i32)];
            let outputs = call(self.session, self.node, &self.read, inputs)
                .await
                .with_context(|| format!("no se pudo leer el fichero {}", self.node))?;
            let chunk = match outputs.into_iter().next() {
                Some(Ua::ByteString(bytes)) => bytes.value.unwrap_or_default(),
                other => bail!("Read devolvió {other:?} en vez de un ByteString"),
            };
            if chunk.is_empty() {
                return Ok(data);
            }
            data.extend(chunk);
        }
    }

    async fn write_all(&self, handle: u32, data: &[u8]) -> Result<()> {
        for chunk in data.chunks(CHUNK) {
            let inputs = vec![
                Ua::UInt32(handle),
                Ua::ByteString(ByteString::from(chunk.to_vec())),
            ];
            call(self.session, self.node, &self.write, inputs)
                .await
                .with_context(|| format!("no se pudo escribir el fichero {}", self.node))?;
        }
        Ok(())
    }
}

/// `readfile`: el contenido entero del fichero.
pub async fn read_file(session: &Session, node: &NodeId) -> Result<Vec<u8>> {
    let file = File::new(session, node).await?;
    let handle = file.open(READ).await?;
    let data = file.read_all(handle).await;
    let closed = file.close(handle).await;
    let data = data?;
    closed?;
    Ok(data)
}

/// `writefile`: escribe `data` desde el principio del fichero.
pub async fn write_file(session: &Session, node: &NodeId, data: &[u8]) -> Result<()> {
    let file = File::new(session, node).await?;
    let handle = file.open(WRITE).await?;
    let written = file.write_all(handle, data).await;
    let closed = file.close(handle).await;
    written?;
    closed
}
