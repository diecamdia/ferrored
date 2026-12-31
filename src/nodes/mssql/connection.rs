//! `MSSQL-CN`: la conexión a SQL Server, con un pool que comparten todos los
//! nodos `MSSQL` que la usan.

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::Deserialize;
use serde_json::Value;
use tiberius::error::Error as SqlError;
use tiberius::{AuthMethod, Client, Config, EncryptionLevel, SqlBrowser};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

use crate::flow::NodeConfig;
use crate::lenient;
use crate::runtime::NodeContext;
use crate::subflow::Env;

/// Opciones de la conexión que usan los nodos `MSSQL`.
#[derive(Clone)]
pub struct Settings {
    pub id: String,
    /// `servidor:puerto/base`, para los mensajes.
    pub label: String,
    config: Config,
    pub pool_size: u32,
    connect_timeout: Duration,
    pub use_utc: bool,
    pub parse_json: bool,
    pub camel_case: bool,
    arith_abort: bool,
}

#[derive(Deserialize)]
struct ConnectionConfig {
    #[serde(default)]
    server: String,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    port: Option<f64>,
    #[serde(default)]
    database: String,
    /// Así, con la errata, se llama en node-red-contrib-mssql-plus.
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    encyption: Option<bool>,
    #[serde(
        default,
        rename = "trustServerCertificate",
        deserialize_with = "lenient::opt_bool"
    )]
    trust_server_certificate: Option<bool>,
    #[serde(default, rename = "useUTC", deserialize_with = "lenient::opt_bool")]
    use_utc: Option<bool>,
    #[serde(
        default,
        rename = "connectTimeout",
        deserialize_with = "lenient::opt_f64"
    )]
    connect_timeout: Option<f64>,
    #[serde(
        default,
        rename = "requestTimeout",
        deserialize_with = "lenient::opt_f64"
    )]
    request_timeout: Option<f64>,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    pool: Option<f64>,
    #[serde(default, rename = "parseJSON", deserialize_with = "lenient::opt_bool")]
    parse_json: Option<bool>,
    #[serde(
        default,
        rename = "enableArithAbort",
        deserialize_with = "lenient::opt_bool"
    )]
    enable_arith_abort: Option<bool>,
    #[serde(
        default,
        rename = "readOnlyIntent",
        deserialize_with = "lenient::opt_bool"
    )]
    read_only_intent: Option<bool>,
    #[serde(
        default,
        rename = "camelCaseColumns",
        deserialize_with = "lenient::opt_bool"
    )]
    camel_case_columns: Option<bool>,
    /// Node-RED guarda usuario y contraseña aparte (flows_cred.json), pero
    /// se aceptan aquí si vienen en el propio nodo.
    #[serde(default)]
    credentials: Option<Credentials>,
}

#[derive(Deserialize, Default)]
struct Credentials {
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    domain: String,
}

/// Un número entero no negativo de la configuración (`what` es su nombre).
fn whole(value: Option<f64>, what: &str) -> Result<Option<u64>> {
    match value {
        None => Ok(None),
        Some(f) if f >= 0.0 && f.fract() == 0.0 && f < 1e15 => Ok(Some(f as u64)),
        Some(f) => bail!("{what} no válido: {f}"),
    }
}

/// Sustituye `{{VARIABLE}}` por variables de entorno, como hace
/// node-red-contrib-mssql-plus con la configuración y las credenciales.
fn env_template(text: &str, env: &Env) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let closed = match after.strip_prefix('{') {
            Some(triple) => triple.find("}}}").map(|end| (&triple[..end], end + 4)),
            None => after.find("}}").map(|end| (&after[..end], end + 2)),
        };
        // Una etiqueta sin cerrar se queda como está.
        let Some((inner, len)) = closed else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = inner.trim().trim_start_matches('&').trim();
        out.push_str(&env.text(name));
        rest = &after[len..];
    }
    out.push_str(rest);
    out
}

fn expand_env(value: &mut Value, env: &Env) {
    match value {
        Value::String(s) if s.contains("{{") => *s = env_template(s, env),
        Value::Array(items) => items.iter_mut().for_each(|v| expand_env(v, env)),
        Value::Object(map) => map.values_mut().for_each(|v| expand_env(v, env)),
        _ => {}
    }
}

pub fn settings(cfg: &NodeConfig) -> Result<Settings> {
    let mut props = Value::Object(cfg.props.clone());
    expand_env(&mut props, cfg.env());
    let c: ConnectionConfig = serde_json::from_value(props)?;

    // `servidor`, `servidor\instancia` o `servidor,puerto`, como en ADO.NET.
    let mut server = c.server.trim().to_string();
    let mut port = whole(c.port, "puerto")?;
    let mut port_in_server = false;
    if let Some((host, p)) = server.split_once(',') {
        port_in_server = true;
        port = Some(
            p.trim()
                .parse()
                .map_err(|_| anyhow!("puerto no válido en «{}»", c.server))?,
        );
        server = host.trim().to_string();
    }
    let instance = match server.split_once('\\') {
        Some((host, instance)) => {
            let instance = instance.to_string();
            server = host.to_string();
            Some(instance)
        }
        None => None,
    };
    if server.is_empty() {
        bail!("falta el servidor");
    }
    let port = match port {
        None | Some(0) => 1433,
        Some(p) => u16::try_from(p).map_err(|_| anyhow!("puerto no válido: {p}"))?,
    };

    let mut config = Config::new();
    config.host(&server);
    // El puerto de una instancia lo da SQL Browser (UDP 1434), así que, como el
    // original, no se usa el del nodo: con él, tiberius buscaría ahí a SQL
    // Browser. Un puerto en el servidor (`host\instancia,puerto`) sí manda.
    match &instance {
        Some(instance) if !port_in_server => config.instance_name(instance),
        _ => config.port(port),
    }
    if !c.database.trim().is_empty() {
        config.database(c.database.trim());
    }
    config.application_name("ferrored");
    config.encryption(if c.encyption.unwrap_or(true) {
        EncryptionLevel::Required
    } else {
        EncryptionLevel::Off
    });
    if c.trust_server_certificate.unwrap_or(true) {
        config.trust_cert();
    }
    config.readonly(c.read_only_intent.unwrap_or(false));
    let connect_timeout = Duration::from_millis(
        whole(c.connect_timeout, "connectTimeout")?
            .unwrap_or(15_000)
            .max(1),
    );
    config.handshake_timeout(Some(connect_timeout));
    // Cero o vacío en requestTimeout: sin límite.
    let request_timeout = whole(c.request_timeout, "requestTimeout")?.unwrap_or(15_000);
    config.command_timeout((request_timeout > 0).then(|| Duration::from_millis(request_timeout)));

    let credentials = c.credentials.unwrap_or_default();
    if credentials.username.is_empty() {
        bail!("falta el usuario: solo se admite la autenticación de SQL Server");
    }
    if !credentials.domain.trim().is_empty() {
        bail!("la autenticación de Windows (dominio) no está soportada todavía");
    }
    config.authentication(AuthMethod::sql_server(
        &credentials.username,
        &credentials.password,
    ));

    let database = if c.database.trim().is_empty() {
        ""
    } else {
        c.database.trim()
    };
    Ok(Settings {
        id: cfg.id.clone(),
        label: match &instance {
            Some(i) => format!("{server}\\{i}/{database}"),
            None => format!("{server}:{port}/{database}"),
        },
        config,
        pool_size: whole(c.pool, "tamaño del pool")?
            .unwrap_or(5)
            .clamp(1, 1000) as u32,
        connect_timeout,
        use_utc: c.use_utc.unwrap_or(true),
        parse_json: c.parse_json.unwrap_or(false),
        camel_case: c.camel_case_columns.unwrap_or(false),
        arith_abort: c.enable_arith_abort.unwrap_or(true),
    })
}

/// Busca y valida la conexión a la que apunta un nodo `MSSQL`.
pub fn resolve(cfg: &NodeConfig, id: &str) -> Result<Settings> {
    if id.is_empty() {
        bail!("falta la conexión (mssqlCN)");
    }
    let node = cfg
        .config_node(id)
        .ok_or_else(|| anyhow!("no existe la conexión «{id}»"))?;
    if node.kind != "MSSQL-CN" {
        bail!("el nodo «{id}» no es un MSSQL-CN sino un «{}»", node.kind);
    }
    settings(node).map_err(|e| anyhow!("conexión «{}»: {e:#}", node.label()))
}

// ---------------------------------------------------------------------------
// Pool

pub type SqlClient = Client<Compat<TcpStream>>;

/// Una conexión del pool.
pub struct Connection {
    pub client: SqlClient,
    /// Se pone a `true` mientras hay una petición en marcha y vuelve a `false`
    /// si termina bien o con un error del servidor. Si se queda en `true`
    /// (tiempo agotado, error de red, petición cancelada), la conexión puede
    /// estar a medio leer y el pool la descarta.
    pub busy: bool,
}

pub struct Manager {
    config: Config,
    arith_abort: bool,
}

async fn open(config: Config) -> Result<SqlClient, SqlError> {
    let tcp = TcpStream::connect_named(&config).await?;
    tcp.set_nodelay(true)?;
    Client::connect(config, tcp.compat_write()).await
}

impl bb8::ManageConnection for Manager {
    type Connection = Connection;
    type Error = SqlError;

    async fn connect(&self) -> Result<Connection, SqlError> {
        let mut client = match open(self.config.clone()).await {
            // Azure SQL y los grupos de disponibilidad pueden redirigir.
            Err(SqlError::Routing { host, port }) => {
                let mut config = self.config.clone();
                config.host(host);
                config.port(port);
                open(config).await?
            }
            other => other?,
        };
        if self.arith_abort {
            client
                .simple_query("SET ARITHABORT ON")
                .await?
                .into_results()
                .await?;
        }
        Ok(Connection {
            client,
            busy: false,
        })
    }

    async fn is_valid(&self, conn: &mut Connection) -> Result<(), SqlError> {
        conn.client
            .simple_query("SELECT 1")
            .await?
            .into_row()
            .await?;
        Ok(())
    }

    fn has_broken(&self, conn: &mut Connection) -> bool {
        conn.busy
    }
}

/// Recoge los errores al abrir conexiones, que bb8 se guarda para sí: quien
/// espera una conexión los ve en cuanto ocurren.
#[derive(Debug, Clone)]
struct ErrorSink(watch::Sender<Option<SqlError>>);

impl bb8::ErrorSink<SqlError> for ErrorSink {
    fn sink(&self, error: SqlError) {
        self.0.send_replace(Some(error));
    }

    fn boxed_clone(&self) -> Box<dyn bb8::ErrorSink<SqlError>> {
        Box::new(self.clone())
    }
}

pub struct Pool {
    pool: bb8::Pool<Manager>,
    errors: watch::Sender<Option<SqlError>>,
}

impl Pool {
    /// Una conexión libre. Si mientras se espera falla un intento de abrir
    /// una nueva (contraseña, red…), devuelve ese error sin esperar más.
    pub async fn get(&self) -> Result<bb8::PooledConnection<'_, Manager>, bb8::RunError<SqlError>> {
        let mut errors = self.errors.subscribe();
        errors.mark_unchanged();
        tokio::select! {
            conn = self.pool.get() => conn,
            Ok(()) = errors.changed() => {
                let error = errors.borrow_and_update().clone();
                Err(error.map_or(bb8::RunError::TimedOut, bb8::RunError::User))
            }
        }
    }
}

/// El pool de una conexión, compartido por los nodos del despliegue. No
/// conecta hasta la primera petición.
pub fn pool(ctx: &NodeContext, settings: &Settings) -> std::sync::Arc<Pool> {
    ctx.shared(&format!("mssql-cn:{}", settings.id), || {
        let manager = Manager {
            config: settings.config.clone(),
            arith_abort: settings.arith_abort,
        };
        let (errors, _) = watch::channel(None);
        let pool = bb8::Pool::builder()
            .max_size(settings.pool_size)
            .min_idle(None)
            .connection_timeout(settings.connect_timeout)
            .idle_timeout(Some(Duration::from_secs(30)))
            // Una conexión rota se detecta al usarla (ver `Connection::busy`);
            // comprobarla antes de cada petición costaría un viaje más.
            .test_on_check_out(false)
            // Un fallo al conectar (contraseña, red…) se devuelve tal cual en
            // vez de reintentar en silencio hasta agotar el tiempo.
            .retry_connection(false)
            .error_sink(Box::new(ErrorSink(errors.clone())))
            .build_unchecked(manager);
        Pool { pool, errors }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::Flow;
    use serde_json::json;

    fn parse(cn: Value) -> Result<Settings> {
        let mut cn = cn;
        cn["id"] = json!("cn");
        cn["type"] = json!("MSSQL-CN");
        let flow = Flow::from_json(&json!([cn]).to_string()).unwrap();
        settings(&flow.nodes[0])
    }

    #[test]
    fn reads_connection_settings() {
        let s = parse(json!({
            "server": "db.local", "port": "1444", "database": "planta",
            "pool": "3", "useUTC": false, "encyption": false,
            "credentials": {"username": "sa", "password": "x"}
        }))
        .unwrap();
        assert_eq!(s.label, "db.local:1444/planta");
        assert_eq!(s.pool_size, 3);
        assert!(!s.use_utc);
        assert_eq!(s.config.get_addr(), "db.local:1444");

        let s =
            parse(json!({"server": "srv\\SQLEXPRESS", "credentials": {"username": "u"}})).unwrap();
        assert_eq!(s.label, "srv\\SQLEXPRESS/");
        assert_eq!(s.config.get_addr(), "srv:1434");
        // El editor guarda el puerto 1433 aunque haya instancia.
        let s = parse(json!({"server": "srv\\NOMBRE", "port": "1433",
                             "credentials": {"username": "u"}}))
        .unwrap();
        assert_eq!(s.config.get_addr(), "srv:1434");
        let s = parse(json!({"server": "srv\\NOMBRE,1500", "credentials": {"username": "u"}}))
            .unwrap();
        assert_eq!(s.config.get_addr(), "srv:1500");
        let s = parse(json!({"server": "srv, 1500", "credentials": {"username": "u"}})).unwrap();
        assert_eq!(s.label, "srv:1500/");

        assert!(parse(json!({"server": "", "credentials": {"username": "u"}})).is_err());
        assert!(parse(json!({"server": "srv"})).is_err());
        assert!(
            parse(json!({"server": "srv", "pool": "-1", "credentials": {"username": "u"}}))
                .is_err()
        );
        assert!(
            parse(json!({"server": "srv", "credentials": {"username": "u", "domain": "EMPRESA"}}))
                .is_err()
        );
    }

    #[test]
    fn expands_environment_variables() {
        let path = std::env::var("PATH").unwrap_or_default();
        assert_eq!(
            env_template("a{{PATH}}b{{{ PATH }}}c", &Env::default()),
            format!("a{path}b{path}c")
        );
        assert_eq!(env_template("x{{NO_EXISTE_FERRORED}}y", &Env::default()), "xy");
        assert_eq!(env_template("sin cerrar {{PATH", &Env::default()), "sin cerrar {{PATH");
    }
}
