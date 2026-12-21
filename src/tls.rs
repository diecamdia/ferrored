//! El nodo de configuración `tls-config` de Node-RED, que usan los nodos MQTT
//! y TCP (y `http request`, con la feature `https`) para cifrar sus
//! conexiones: certificado y clave propios, CA,
//! nombre del servidor, verificación del certificado del servidor y ALPN.
//!
//! Como en Node-RED, los certificados se leen de ficheros (`cert`, `key` y
//! `ca`, rutas en el propio nodo) o, si no hay ninguna ruta, de los
//! contenidos incrustados en `credentials` (`certdata`, `keydata` y
//! `cadata`), que es donde el editor guarda los ficheros subidos. Las
//! conexiones las cifra rustls con el proveedor criptográfico aws-lc-rs.

use std::io;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, ServerConfig, SignatureScheme};
use serde::Deserialize;
use tokio::net::TcpStream;
use tokio_rustls::{TlsAcceptor, TlsConnector, client};

use crate::flow::NodeConfig;
use crate::lenient;

/// La configuración de un nodo `tls-config`, ya leída y comprobada.
#[derive(Debug, Default)]
pub struct TlsConfig {
    /// Certificado propio (con su cadena, si la trae).
    certs: Vec<CertificateDer<'static>>,
    /// Clave privada del certificado propio.
    key: Option<PrivateKeyDer<'static>>,
    /// CA con la que verificar al otro extremo; vacía, las del sistema.
    ca: Vec<CertificateDer<'static>>,
    /// Nombre con el que se verifica el certificado del servidor (y SNI).
    servername: String,
    /// `verifyservercert`: si se comprueba el certificado del servidor. Si
    /// falta, como en Node.js, se comprueba (salvo que el nodo que lo usa
    /// diga otra cosa con [`TlsConfig::or_verify`]).
    verify: Option<bool>,
    /// `alpnprotocol`: protocolo ALPN que se ofrece.
    alpn: String,
}

#[derive(Deserialize)]
struct RawConfig {
    /// `files` (el único que había antes de que existiera el campo), `pfx`
    /// o `env`.
    #[serde(default, rename = "certType")]
    cert_type: Option<String>,
    #[serde(default)]
    cert: Option<String>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    ca: Option<String>,
    #[serde(default)]
    servername: Option<String>,
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    verifyservercert: Option<bool>,
    #[serde(default)]
    alpnprotocol: Option<String>,
    /// Node-RED guarda aparte (flows_cred.json) los ficheros subidos desde
    /// el editor y la frase de paso, pero se aceptan aquí si vienen en el
    /// propio nodo.
    #[serde(default)]
    credentials: Option<RawCredentials>,
}

#[derive(Deserialize, Default)]
struct RawCredentials {
    #[serde(default)]
    certdata: Option<String>,
    #[serde(default)]
    keydata: Option<String>,
    #[serde(default)]
    cadata: Option<String>,
}

impl TlsConfig {
    /// La configuración cuando se pide TLS sin `tls-config`: sin
    /// certificado propio y con las CA del sistema.
    pub fn system() -> Self {
        TlsConfig::default()
    }

    /// Fija si se verifica el certificado del servidor cuando el
    /// `tls-config` no lo dice (el `mqtt-broker` tiene su propio
    /// `verifyservercert` para ese caso).
    pub fn or_verify(mut self, verify: bool) -> Self {
        self.verify.get_or_insert(verify);
        self
    }

    /// Busca y lee el `tls-config` con id `id` al que hace referencia `cfg`.
    pub fn resolve(cfg: &NodeConfig, id: &str) -> Result<Self> {
        let node = cfg
            .config_node(id)
            .ok_or_else(|| anyhow!("no existe la configuración TLS «{id}»"))?;
        if node.kind != "tls-config" {
            bail!("el nodo «{id}» no es un tls-config sino un «{}»", node.kind);
        }
        Self::from_node(node).with_context(|| format!("configuración TLS «{}»", node.label()))
    }

    fn from_node(node: &NodeConfig) -> Result<Self> {
        let raw: RawConfig = node.parse()?;
        match raw.cert_type.as_deref().map(str::trim).unwrap_or_default() {
            "" | "files" => {}
            other => bail!(
                "el tipo de certificado «{other}» no está soportado todavía (solo ficheros PEM)"
            ),
        }
        let path = |p: &Option<String>| p.as_deref().map(str::trim).unwrap_or_default().to_string();
        let (cert_path, key_path, ca_path) = (path(&raw.cert), path(&raw.key), path(&raw.ca));
        // Como en Node-RED: si hay alguna ruta, mandan los ficheros; si no,
        // los contenidos incrustados.
        let (cert, key, ca) =
            if !cert_path.is_empty() || !key_path.is_empty() || !ca_path.is_empty() {
                if cert_path.is_empty() != key_path.is_empty() {
                    bail!("hay que indicar a la vez el certificado y la clave privada");
                }
                (
                    read_file(&cert_path)?,
                    read_file(&key_path)?,
                    read_file(&ca_path)?,
                )
            } else {
                let creds = raw.credentials.unwrap_or_default();
                let data = |d: Option<String>| d.unwrap_or_default().into_bytes();
                let (cert, key) = (data(creds.certdata), data(creds.keydata));
                if cert.is_empty() != key.is_empty() {
                    bail!("hay que indicar a la vez el certificado y la clave privada");
                }
                (cert, key, data(creds.cadata))
            };

        let certs = certificates(&cert, "el certificado")?;
        let key = if key.is_empty() {
            None
        } else {
            if String::from_utf8_lossy(&key).contains("ENCRYPTED") {
                bail!("las claves privadas cifradas con frase de paso no están soportadas todavía");
            }
            Some(
                PrivateKeyDer::from_pem_slice(&key)
                    .map_err(|e| anyhow!("la clave privada no es válida: {e}"))?,
            )
        };
        Ok(TlsConfig {
            certs,
            key,
            ca: certificates(&ca, "la CA")?,
            servername: raw.servername.unwrap_or_default().trim().to_string(),
            verify: raw.verifyservercert,
            alpn: raw.alpnprotocol.unwrap_or_default().trim().to_string(),
        })
    }

    /// La configuración de rustls para conectarse como cliente.
    pub fn client_config(&self) -> Result<Arc<ClientConfig>> {
        let provider = provider();
        let verifier: Arc<dyn ServerCertVerifier> = if self.verify.unwrap_or(true) {
            let mut roots = RootCertStore::empty();
            if self.ca.is_empty() {
                // Una sola vez al desplegar, como la lectura de los ficheros.
                let native = rustls_native_certs::load_native_certs();
                roots.add_parsable_certificates(native.certs);
                if roots.is_empty() {
                    bail!(
                        "no se encontraron certificados raíz en el sistema; indica una CA en el tls-config"
                    );
                }
            } else {
                for ca in &self.ca {
                    roots
                        .add(ca.clone())
                        .map_err(|e| anyhow!("la CA no es válida: {e}"))?;
                }
            }
            let webpki =
                WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
                    .build()
                    .map_err(|e| anyhow!("la CA no es válida: {e}"))?;
            match self.servername.is_empty() {
                true => webpki,
                false => Arc::new(Renamed {
                    inner: webpki,
                    name: server_name(&self.servername)?,
                }),
            }
        } else {
            Arc::new(AcceptAny(provider.clone()))
        };
        let builder = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(verifier);
        let mut config = match &self.key {
            Some(key) => builder
                .with_client_auth_cert(self.certs.clone(), key.clone_key())
                .map_err(|e| anyhow!("el certificado o la clave no son válidos: {e}"))?,
            None => builder.with_no_client_auth(),
        };
        if !self.alpn.is_empty() {
            config.alpn_protocols = vec![self.alpn.clone().into_bytes()];
        }
        Ok(Arc::new(config))
    }

    /// Un conector TLS para los clientes TCP.
    pub fn connector(&self) -> Result<Connector> {
        let servername = match self.servername.is_empty() {
            true => None,
            false => Some(server_name(&self.servername)?),
        };
        Ok(Connector {
            inner: TlsConnector::from(self.client_config()?),
            servername,
        })
    }

    /// Un aceptador TLS para los servidores TCP. Como en Node-RED, no se
    /// pide certificado a los clientes.
    pub fn acceptor(&self) -> Result<TlsAcceptor> {
        let Some(key) = &self.key else {
            bail!("un servidor TLS necesita certificado y clave privada");
        };
        let mut config = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(self.certs.clone(), key.clone_key())
            .map_err(|e| anyhow!("el certificado o la clave no son válidos: {e}"))?;
        if !self.alpn.is_empty() {
            config.alpn_protocols = vec![self.alpn.clone().into_bytes()];
        }
        Ok(TlsAcceptor::from(Arc::new(config)))
    }
}

/// Abre conexiones TLS de cliente sobre un `TcpStream` ya conectado.
#[derive(Clone)]
pub struct Connector {
    inner: TlsConnector,
    /// `servername` del tls-config; si no hay, se usa el host.
    servername: Option<ServerName<'static>>,
}

impl Connector {
    /// Hace el saludo TLS con `host` por la conexión `tcp`.
    pub async fn connect(
        &self,
        host: &str,
        tcp: TcpStream,
    ) -> io::Result<client::TlsStream<TcpStream>> {
        let name = match &self.servername {
            Some(name) => name.clone(),
            None => server_name(host)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?,
        };
        self.inner.connect(name, tcp).await
    }
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn server_name(name: &str) -> Result<ServerName<'static>> {
    ServerName::try_from(name.to_string())
        .map_err(|_| anyhow!("nombre de servidor no válido: «{name}»"))
}

/// El contenido de un fichero, o nada si la ruta está vacía. Se lee al
/// desplegar, una sola vez, como hace Node-RED.
fn read_file(path: &str) -> Result<Vec<u8>> {
    if path.is_empty() {
        return Ok(Vec::new());
    }
    std::fs::read(path).with_context(|| format!("no se pudo leer «{path}»"))
}

/// Los certificados PEM de `data` (vacío si no hay datos).
fn certificates(data: &[u8], what: &str) -> Result<Vec<CertificateDer<'static>>> {
    if data.iter().all(u8::is_ascii_whitespace) {
        return Ok(Vec::new());
    }
    let certs = CertificateDer::pem_slice_iter(data)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| anyhow!("{what} no es un certificado PEM válido: {e}"))?;
    if certs.is_empty() {
        bail!("{what} no es un certificado PEM válido");
    }
    Ok(certs)
}

/// Verificador para `verifyservercert` desactivado: acepta cualquier
/// certificado, pero comprueba las firmas del saludo.
#[derive(Debug)]
struct AcceptAny(Arc<CryptoProvider>);

impl ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Verificador que comprueba el certificado con el `servername` del
/// tls-config en vez de con el host al que se conecta (el cliente MQTT
/// siempre pasa el host).
#[derive(Debug)]
struct Renamed {
    inner: Arc<WebPkiServerVerifier>,
    name: ServerName<'static>,
}

impl ServerCertVerifier for Renamed {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.inner
            .verify_server_cert(end_entity, intermediates, &self.name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}
