//! `OpcUa-Endpoint`: el nodo de configuración con la dirección del servidor,
//! la seguridad y la identidad. Aquí se lee y se abre la sesión.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use opcua::client::transport::TcpConnector;
use opcua::client::{ClientBuilder, ClientEndpoint, IdentityToken, Session, SessionEventLoop};
use opcua::crypto::SecurityPolicy;
use opcua::types::MessageSecurityMode;
use serde::Deserialize;

use crate::flow::NodeConfig;

#[derive(Deserialize)]
struct Config {
    endpoint: String,
    #[serde(default = "none")]
    secpol: String,
    #[serde(default = "none")]
    secmode: String,
    /// Identidad anónima.
    #[serde(default = "yes")]
    none: bool,
    /// Usuario y contraseña.
    #[serde(default)]
    login: bool,
    /// Certificado de usuario.
    #[serde(default)]
    usercert: bool,
    /// Node-RED guarda las credenciales aparte, en `flows_cred.json` cifrado,
    /// y no las exporta: aquí se pueden poner a mano en el propio nodo.
    #[serde(default)]
    credentials: Option<Credentials>,
}

#[derive(Deserialize)]
struct Credentials {
    #[serde(default)]
    user: String,
    #[serde(default)]
    password: String,
}

fn none() -> String {
    "None".to_string()
}

fn yes() -> bool {
    true
}

/// Lo necesario para conectar a un servidor.
pub struct Endpoint {
    pub url: String,
    policy: SecurityPolicy,
    mode: MessageSecurityMode,
    user: Option<(String, String)>,
}

/// Directorio de certificados del cliente, relativo al directorio de trabajo.
const PKI_DIR: &str = "pki";

/// Los clientes se crean de uno en uno: el primero genera el certificado y
/// los demás lo leen, en vez de escribirlo todos a la vez.
static CREATING_CLIENT: Mutex<()> = Mutex::new(());

impl Endpoint {
    /// Lee el OpcUa-Endpoint de id `id` al que apunta el nodo `cfg`.
    pub fn from_flow(cfg: &NodeConfig, id: &str) -> Result<Self> {
        let node = cfg
            .config_node(id)
            .ok_or_else(|| anyhow!("no existe el OpcUa-Endpoint «{id}»"))?;
        if node.kind != "OpcUa-Endpoint" {
            bail!("el nodo «{id}» es de tipo {}, no OpcUa-Endpoint", node.kind);
        }
        Self::parse(node).with_context(|| format!("OpcUa-Endpoint «{}»", node.label()))
    }

    fn parse(node: &NodeConfig) -> Result<Self> {
        let c: Config = node.parse()?;
        if !c.endpoint.starts_with("opc.tcp://") {
            bail!("el endpoint debe empezar por opc.tcp://: «{}»", c.endpoint);
        }
        let policy = parse_policy(&c.secpol)?;
        let mode = match c.secmode.to_ascii_lowercase().as_str() {
            "none" => MessageSecurityMode::None,
            "sign" => MessageSecurityMode::Sign,
            "signandencrypt" => MessageSecurityMode::SignAndEncrypt,
            other => bail!("modo de seguridad desconocido: «{other}»"),
        };
        if (policy == SecurityPolicy::None) != (mode == MessageSecurityMode::None) {
            bail!("la política {} no casa con el modo {}", c.secpol, c.secmode);
        }
        let user = if c.none {
            None
        } else if c.login {
            let cred = c.credentials.filter(|cr| !cr.user.is_empty()).context(
                "falta el usuario: añade \"credentials\": {\"user\", \"password\"} al nodo",
            )?;
            Some((cred.user, cred.password))
        } else if c.usercert {
            bail!("la identidad por certificado de usuario no está soportada todavía");
        } else {
            None
        };
        Ok(Endpoint {
            url: c.endpoint,
            policy,
            mode,
            user,
        })
    }

    /// Prepara la sesión. No conecta todavía: eso pasa al hacer correr el
    /// bucle de eventos que se devuelve, que además reconecta si se cae.
    pub async fn connect(
        &self,
        application_name: &str,
    ) -> Result<(Arc<Session>, SessionEventLoop<TcpConnector>)> {
        let builder = ClientBuilder::new()
            .application_name(if application_name.is_empty() {
                "ferrored"
            } else {
                application_name
            })
            .application_uri("urn:ferrored")
            .product_uri("urn:ferrored")
            .pki_dir(PathBuf::from(PKI_DIR))
            // Aunque la conexión no vaya cifrada, la biblioteca quiere su
            // certificado: se genera la primera vez y se reutiliza.
            .create_sample_keypair(true)
            .endpoint("ferrored", ClientEndpoint::new(self.url.as_str()))
            // Como node-red-contrib-opcua, que acepta certificados desconocidos.
            .trust_server_certs(true)
            .session_retry_limit(-1)
            .session_retry_initial(Duration::from_millis(500))
            .session_retry_max(Duration::from_secs(30));
        // Crear el cliente puede generar un par de claves RSA: tarda.
        let mut client = tokio::task::spawn_blocking(move || {
            let _one_at_a_time = CREATING_CLIENT.lock().unwrap_or_else(|e| e.into_inner());
            builder.client()
        })
        .await?
        .map_err(|errors| anyhow!("configuración de cliente no válida: {}", errors.join("; ")))?;
        let identity = match &self.user {
            Some((user, password)) => {
                IdentityToken::new_user_name(user.as_str(), password.as_str())
            }
            None => IdentityToken::Anonymous,
        };
        let endpoint = (self.url.as_str(), self.policy.to_str(), self.mode);
        client
            .connect_to_matching_endpoint(endpoint, identity)
            .await
            .map_err(|e| anyhow!("no se pudo conectar a {}: {e}", self.url))
    }
}

/// Los nombres de política de node-red-contrib-opcua.
fn parse_policy(name: &str) -> Result<SecurityPolicy> {
    Ok(match name {
        "None" | "" => SecurityPolicy::None,
        "Basic128" | "Basic128Rsa15" => SecurityPolicy::Basic128Rsa15,
        "Basic256" => SecurityPolicy::Basic256,
        "Basic256Sha256" => SecurityPolicy::Basic256Sha256,
        "Aes128_Sha256_RsaOaep" | "Aes128-Sha256-RsaOaep" => SecurityPolicy::Aes128Sha256RsaOaep,
        "Aes256_Sha256_RsaPss" | "Aes256-Sha256-RsaPss" => SecurityPolicy::Aes256Sha256RsaPss,
        other => bail!("política de seguridad no soportada: «{other}»"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Flow;
    use serde_json::json;

    fn endpoint(extra: serde_json::Value) -> Result<Endpoint> {
        let mut ep =
            json!({"id": "ep", "type": "OpcUa-Endpoint", "endpoint": "opc.tcp://localhost:4840"});
        ep.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let client = json!({"id": "c", "type": "OpcUa-Client", "endpoint": "ep"});
        let flow = Flow::from_json(&json!([ep, client]).to_string()).unwrap();
        Endpoint::from_flow(&flow.nodes[1], "ep")
    }

    #[test]
    fn reads_the_config_node() {
        let ep = endpoint(json!({})).unwrap();
        assert_eq!(ep.url, "opc.tcp://localhost:4840");
        assert_eq!(ep.policy, SecurityPolicy::None);
        assert!(ep.user.is_none());

        let ep = endpoint(
            json!({"secpol": "Basic256Sha256", "secmode": "SIGNANDENCRYPT",
            "none": false, "login": true, "credentials": {"user": "u", "password": "p"}}),
        )
        .unwrap();
        assert_eq!(
            (ep.policy, ep.mode),
            (
                SecurityPolicy::Basic256Sha256,
                MessageSecurityMode::SignAndEncrypt
            )
        );
        assert_eq!(ep.user, Some(("u".into(), "p".into())));
    }

    #[test]
    fn rejects_what_it_cannot_do() {
        assert!(endpoint(json!({"endpoint": "http://x"})).is_err());
        assert!(endpoint(json!({"secpol": "Basic256"})).is_err());
        assert!(endpoint(json!({"none": false, "login": true})).is_err());
        assert!(endpoint(json!({"none": false, "usercert": true})).is_err());
    }
}
