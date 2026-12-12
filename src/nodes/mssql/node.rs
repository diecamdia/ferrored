//! `MSSQL`: ejecuta una consulta o un procedimiento almacenado por cada
//! mensaje, con los mismos campos y la misma salida que
//! node-red-contrib-mssql-plus.

use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use futures_util::TryStreamExt;
use serde::Deserialize;
use serde_json::Value;
use tiberius::error::Error as SqlError;
use tiberius::{ColumnData, Command, CommandItem, Row, Uuid};
use tokio::sync::Semaphore;

use super::connection::{self, Pool, Settings, SqlClient};
use super::mustache;
use super::types::{SqlType, infer, to_variant};
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::{TypedValue, to_js_string};
use crate::variant;
use crate::variant::{Object, Variant};

/// Columna con la que SQL Server trocea la salida de `FOR JSON`.
const JSON_COLUMN: &str = "JSON_F52E2B61-18A1-11d1-B105-00805F49916B";
/// Y la de `FOR XML`.
const XML_COLUMN: &str = "XML_F52E2B61-18A1-11d1-B105-00805F49916B";

#[derive(Deserialize)]
struct MssqlConfig {
    #[serde(default, rename = "mssqlCN")]
    cn: String,
    #[serde(default, rename = "outField")]
    out_field: String,
    #[serde(default, rename = "returnType")]
    return_type: Value,
    #[serde(default, rename = "throwErrors")]
    throw_errors: Value,
    #[serde(default)]
    query: String,
    #[serde(default, rename = "modeOpt")]
    mode_opt: Value,
    #[serde(default, rename = "modeOptType")]
    mode_opt_type: String,
    #[serde(default, rename = "queryOpt")]
    query_opt: Value,
    #[serde(default, rename = "queryOptType")]
    query_opt_type: String,
    #[serde(default, rename = "paramsOpt")]
    params_opt: Value,
    #[serde(default, rename = "paramsOptType")]
    params_opt_type: String,
    #[serde(default)]
    params: Vec<EditorParamConfig>,
    #[serde(default, rename = "parseMustache")]
    parse_mustache: Option<Value>,
}

#[derive(Deserialize)]
struct EditorParamConfig {
    #[serde(default)]
    output: Value,
    #[serde(default)]
    name: String,
    #[serde(default, rename = "type")]
    ty: Value,
    #[serde(default, rename = "valueType")]
    value_type: String,
    #[serde(default)]
    value: Value,
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty() && s != "0" && s != "false",
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        _ => false,
    }
}

fn truthy_variant(value: &Variant) -> bool {
    match value {
        Variant::Bool(b) => *b,
        Variant::String(s) => !s.is_empty() && s != "false",
        Variant::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Variant::Null => false,
        _ => true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Query,
    Execute,
}

impl Mode {
    fn parse(text: &str) -> Result<Mode, String> {
        match text {
            "query" => Ok(Mode::Query),
            "execute" => Ok(Mode::Execute),
            "bulk" => Err("el modo «bulk» no está soportado todavía".into()),
            other => Err(format!(
                "modo de consulta no válido: «{other}» (se admiten query y execute)"
            )),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Mode::Query => "query",
            Mode::Execute => "execute",
        }
    }
}

enum ModeSource {
    Fixed(Mode),
    Typed(TypedValue),
}

enum QuerySource {
    /// La del editor o, si está vacía, `msg.payload`.
    Editor(String),
    Typed(TypedValue),
}

/// El valor de un parámetro definido en el editor.
enum ParamValue {
    Typed(TypedValue),
    JsEpoch,
    UnixEpoch,
    DateTime,
    UuidV4,
}

struct EditorParam {
    name: String,
    ty: Value,
    output: bool,
    value: ParamValue,
}

enum ParamsSource {
    None,
    Editor(Vec<EditorParam>),
    Typed(TypedValue),
}

/// Lo que comparten las tareas que atienden las peticiones del nodo.
struct Shared {
    settings: Settings,
    out_field: String,
    driver_output: bool,
    throw_errors: bool,
}

struct Mssql {
    shared: Arc<Shared>,
    mode: ModeSource,
    query: QuerySource,
    params: ParamsSource,
    parse_mustache: bool,
    pool: Option<Arc<Pool>>,
    /// Peticiones en marcha a la vez: tantas como conexiones tiene el pool.
    permits: Arc<Semaphore>,
}

pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: MssqlConfig = cfg.parse()?;
    let settings = connection::resolve(cfg, &c.cn)?;

    let mode = match c.mode_opt_type.as_str() {
        "" | "query" => ModeSource::Fixed(Mode::Query),
        "execute" => ModeSource::Fixed(Mode::Execute),
        "bulk" => bail!("el modo «bulk» no está soportado todavía"),
        kind => ModeSource::Typed(TypedValue::parse(&c.mode_opt, kind)?),
    };
    let query = match c.query_opt_type.as_str() {
        "" | "editor" => QuerySource::Editor(c.query),
        kind => QuerySource::Typed(TypedValue::parse(&c.query_opt, kind)?),
    };
    let params = match c.params_opt_type.as_str() {
        "" | "none" => ParamsSource::None,
        "editor" => ParamsSource::Editor(
            c.params
                .into_iter()
                .enumerate()
                .map(|(i, p)| {
                    let value = match p.value_type.as_str() {
                        "jsEpoch" => ParamValue::JsEpoch,
                        "unixEpoch" => ParamValue::UnixEpoch,
                        "datetime" => ParamValue::DateTime,
                        "uuidv4" => ParamValue::UuidV4,
                        "" => ParamValue::Typed(TypedValue::Const(Variant::from(p.value))),
                        kind => ParamValue::Typed(
                            TypedValue::parse(&p.value, kind)
                                .map_err(|e| anyhow!("parámetro nº {i} «{}»: {e:#}", p.name))?,
                        ),
                    };
                    Ok(EditorParam {
                        name: p.name,
                        ty: p.ty,
                        output: truthy(&p.output),
                        value,
                    })
                })
                .collect::<Result<_>>()?,
        ),
        kind => ParamsSource::Typed(TypedValue::parse(&c.params_opt, kind)?),
    };

    let permits = Arc::new(Semaphore::new(settings.pool_size as usize));
    Ok(Box::new(Mssql {
        shared: Arc::new(Shared {
            settings,
            out_field: if c.out_field.trim().is_empty() {
                "payload".into()
            } else {
                c.out_field
            },
            driver_output: matches!(&c.return_type, Value::Number(n) if n.as_u64() == Some(1))
                || c.return_type == "1",
            throw_errors: truthy(&c.throw_errors),
        }),
        mode,
        query,
        params,
        parse_mustache: c
            .parse_mustache
            .as_ref()
            .is_none_or(|v| !matches!(v, Value::Bool(false)) && v != "false"),
        pool: None,
        permits,
    }))
}

/// Un parámetro listo para enviar.
#[derive(Debug)]
struct Param {
    name: String,
    ty: Option<SqlType>,
    output: bool,
    value: Variant,
}

/// Una petición ya preparada a partir de un mensaje.
struct Request {
    mode: Mode,
    query: String,
    params: Vec<Param>,
}

/// Lo que devuelve SQL Server.
#[derive(Debug, Default)]
struct Outcome {
    recordsets: Vec<Variant>,
    output: Object,
    rows_affected: Vec<u64>,
    return_value: Option<i64>,
}

/// Un error, con los datos que node-red-contrib-mssql-plus deja en `msg.error`.
struct Failure {
    message: String,
    /// `None` para los errores de preparación, que van como texto.
    details: Option<Variant>,
}

impl Failure {
    fn plain(message: impl Into<String>) -> Self {
        Failure {
            message: message.into(),
            details: None,
        }
    }

    /// `connecting`: el error salió al abrir la conexión, no en la petición.
    fn from_sql(err: &SqlError, connecting: bool) -> Self {
        let (name, code) = match err {
            SqlError::Server(_) if connecting => ("ConnectionError", "ELOGIN"),
            SqlError::Server(_) => ("RequestError", "EREQUEST"),
            SqlError::Io {
                kind: std::io::ErrorKind::TimedOut,
                ..
            } => ("RequestError", "ETIMEOUT"),
            SqlError::Io { .. } => ("ConnectionError", "ESOCKET"),
            SqlError::Tls(_) => ("ConnectionError", "ETLS"),
            _ => ("RequestError", "EREQUEST"),
        };
        let mut details = variant!({"code": code, "name": name});
        let map = details.as_object_mut().expect("es un objeto");
        let message = match err {
            SqlError::Server(e) => {
                map.insert("class".into(), Variant::from(u32::from(e.class())));
                map.insert("lineNumber".into(), Variant::from(e.line()));
                map.insert("number".into(), Variant::from(e.code()));
                map.insert("procName".into(), Variant::from(e.procedure()));
                map.insert("serverName".into(), Variant::from(e.server()));
                map.insert("state".into(), Variant::from(u32::from(e.state())));
                e.message().to_string()
            }
            other => other.to_string(),
        };
        map.insert("message".into(), Variant::from(message.as_str()));
        map.insert("details".into(), Variant::from(message.as_str()));
        Failure {
            message,
            details: Some(details),
        }
    }
}

impl Mssql {
    /// Lee del mensaje el modo, la consulta y los parámetros y los deja
    /// también en `msg.queryMode`, `msg.query` y `msg.queryParams`.
    fn prepare(&self, msg: &mut Msg, ctx: &NodeContext) -> Result<Request, Failure> {
        let scopes = ctx.scopes();
        let eval = |v: &TypedValue, what: &str, msg: &Msg| {
            v.eval(msg, scopes)
                .map_err(|e| Failure::plain(format!("no se pudo evaluar {what}: {e:#}")))
        };
        let mode = match &self.mode {
            ModeSource::Fixed(mode) => *mode,
            ModeSource::Typed(v) => match eval(v, "el modo", msg)? {
                Variant::Null => Mode::Query,
                other => Mode::parse(&to_js_string(&other)).map_err(Failure::plain)?,
            },
        };
        let query = match &self.query {
            QuerySource::Editor(q) if !q.is_empty() => q.clone(),
            QuerySource::Editor(_) => msg.get("payload").map(to_js_string).unwrap_or_default(),
            QuerySource::Typed(v) => match eval(v, "la consulta", msg)? {
                Variant::Null => String::new(),
                other => to_js_string(&other),
            },
        };

        let mut raw_params: Vec<Variant> = match &self.params {
            ParamsSource::None => Vec::new(),
            ParamsSource::Editor(params) => params
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let mut obj = Object::new();
                    obj.insert("output".into(), Variant::Bool(p.output));
                    obj.insert("name".into(), Variant::from(p.name.as_str()));
                    obj.insert("type".into(), Variant::from(p.ty.clone()));
                    if !p.output {
                        let value = match &p.value {
                            ParamValue::JsEpoch => {
                                Variant::from(chrono::Utc::now().timestamp_millis())
                            }
                            ParamValue::UnixEpoch => Variant::from(chrono::Utc::now().timestamp()),
                            ParamValue::DateTime => Variant::from(
                                chrono::Utc::now()
                                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                            ),
                            ParamValue::UuidV4 => Variant::from(uuid_v4()),
                            ParamValue::Typed(v) => v.eval(msg, scopes).map_err(|e| {
                                Failure::plain(format!(
                                    "no se pudo evaluar el valor del parámetro nº {i} «{}»: {e:#}",
                                    p.name
                                ))
                            })?,
                        };
                        obj.insert("value".into(), value);
                    }
                    Ok(Variant::Object(obj))
                })
                .collect::<Result<_, Failure>>()?,
            ParamsSource::Typed(v) => match eval(v, "los parámetros", msg)? {
                Variant::Null => Vec::new(),
                Variant::Array(items) => items,
                _ => return Err(Failure::plain("los parámetros tienen que ser un array")),
            },
        };

        let mut params = Vec::with_capacity(raw_params.len());
        for (i, raw) in raw_params.iter_mut().enumerate() {
            let param = parse_param(raw)
                .map_err(|e| Failure::plain(format!("el parámetro nº {i} no es válido: {e:#}")))?;
            if let Some(map) = raw.as_object_mut() {
                map.shift_remove("valueType");
                if param.output {
                    map.shift_remove("value");
                }
            }
            params.push(param);
        }

        let _ = msg.set("query", query.as_str());
        let _ = msg.set("queryMode", mode.name());
        let _ = msg.set("queryParams", Variant::Array(raw_params));

        let query = if self.parse_mustache && mustache::has_tags(&query) {
            let rendered = mustache::render(&query, msg, scopes)
                .map_err(|e| Failure::plain(format!("{e:#}")))?;
            let _ = msg.set("query", rendered.as_str());
            rendered
        } else {
            query
        };
        if query.trim().is_empty() {
            return Err(Failure::plain("la consulta está vacía"));
        }
        Ok(Request {
            mode,
            query,
            params,
        })
    }
}

/// Un UUID versión 4 aleatorio.
fn uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    bytes.iter_mut().for_each(|b| *b = fastrand::u8(..));
    uuid_from_random(bytes).hyphenated().to_string()
}

fn uuid_from_random(mut bytes: [u8; 16]) -> Uuid {
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '#')
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '@' | '#' | '$'))
}

fn parse_param(raw: &Variant) -> Result<Param> {
    let map = raw.as_object().ok_or_else(|| anyhow!("no es un objeto"))?;
    let name = map
        .get("name")
        .and_then(Variant::as_str)
        .map(|n| n.trim().trim_start_matches('@'))
        .filter(|n| !n.is_empty())
        .ok_or_else(|| anyhow!("no tiene un nombre (name) válido"))?;
    if !valid_name(name) {
        bail!("«{name}» no es un nombre de parámetro válido");
    }
    let output = map.get("output").is_some_and(truthy_variant);
    let ty = match map.get("type") {
        None | Some(Variant::Null) => None,
        Some(Variant::String(s)) if s.trim().is_empty() => None,
        Some(Variant::String(s)) => Some(SqlType::parse(s)?),
        Some(other) => bail!("el tipo tiene que ser un texto, no {other}"),
    };
    if output && ty.is_none() {
        bail!("el parámetro de salida «{name}» necesita un tipo");
    }
    if !output && !map.contains_key("value") {
        bail!("el parámetro de entrada «{name}» no tiene valor (value)");
    }
    Ok(Param {
        name: name.to_string(),
        ty,
        output,
        value: map.get("value").cloned().unwrap_or(Variant::Null),
    })
}

/// La declaración de un parámetro para `sp_executesql` y su valor.
fn bind(param: &Param, use_utc: bool) -> Result<(String, ColumnData<'static>)> {
    let (decl, data) = match &param.ty {
        Some(ty) if param.output => (ty.decl().to_string(), ty.output_placeholder()),
        Some(ty) => (ty.decl().to_string(), ty.bind(&param.value, use_utc)?),
        None => {
            let (data, decl) = infer(&param.value);
            (decl.to_string(), data)
        }
    };
    let output = if param.output { " OUTPUT" } else { "" };
    Ok((format!("@{} {decl}{output}", param.name), data))
}

fn command(req: &Request, use_utc: bool) -> Result<Command<'static>> {
    let mut decls = Vec::with_capacity(req.params.len());
    let mut values = Vec::with_capacity(req.params.len());
    for p in &req.params {
        let (decl, data) =
            bind(p, use_utc).map_err(|e| anyhow!("parámetro «{}»: {e:#}", p.name))?;
        decls.push(decl);
        values.push((format!("@{}", p.name), p.output, data));
    }
    let mut cmd = match req.mode {
        Mode::Query => {
            let mut cmd = Command::new("sp_executesql");
            cmd.bind_param("@stmt", req.query.clone());
            if !decls.is_empty() {
                cmd.bind_param("@params", decls.join(", "));
            }
            cmd
        }
        Mode::Execute => Command::new(req.query.trim().to_string()),
    };
    for (name, output, data) in values {
        if output {
            cmd.bind_out_param(name, data);
        } else {
            cmd.bind_param(name, data);
        }
    }
    Ok(cmd)
}

/// Una fila como objeto. Si dos columnas se llaman igual, sus valores se
/// juntan en un array, como hace el paquete `mssql`.
fn row_object(row: &Row, settings: &Settings) -> Variant {
    let mut obj = Object::new();
    for (column, data) in row.cells() {
        let name = column_name(column.name(), settings.camel_case);
        let value = to_variant(data, settings.use_utc);
        match obj.get_mut(&name) {
            Some(Variant::Array(items)) => items.push(value),
            Some(existing) => *existing = Variant::Array(vec![existing.clone(), value]),
            None => {
                obj.insert(name, value);
            }
        }
    }
    Variant::Object(obj)
}

fn column_name(name: &str, camel_case: bool) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if camel_case => first.to_lowercase().chain(chars).collect(),
        _ => name.to_string(),
    }
}

/// Un conjunto de resultados mientras se lee.
struct ResultSet {
    columns: Vec<String>,
    rows: Vec<Variant>,
    /// Trozos de `FOR JSON` / `FOR XML`, que se juntan en un solo valor.
    chunks: Option<String>,
}

impl ResultSet {
    fn finish(self, settings: &Settings) -> Variant {
        let Some(chunks) = self.chunks else {
            return Variant::Array(self.rows);
        };
        let column = &self.columns[0];
        let value = if settings.parse_json && column == JSON_COLUMN {
            if chunks.is_empty() {
                Variant::Null
            } else {
                serde_json::from_str::<Value>(&chunks)
                    .map_or(Variant::String(chunks), Variant::from)
            }
        } else {
            let mut row = Object::new();
            row.insert(
                column_name(column, settings.camel_case),
                Variant::String(chunks),
            );
            Variant::Object(row)
        };
        Variant::Array(vec![value])
    }
}

async fn execute(
    client: &mut SqlClient,
    req: &Request,
    settings: &Settings,
) -> Result<Outcome, SqlError> {
    let cmd = command(req, settings.use_utc)
        .map_err(|e| SqlError::Conversion(format!("{e:#}").into()))?;
    let mut stream = cmd.exec(client).await?;
    let mut outcome = Outcome::default();
    let mut current: Option<ResultSet> = None;
    while let Some(item) = stream.try_next().await? {
        match item {
            CommandItem::Metadata(meta) => {
                if let Some(set) = current.take() {
                    outcome.recordsets.push(set.finish(settings));
                }
                let columns: Vec<String> = meta
                    .columns()
                    .iter()
                    .map(|c| c.name().to_string())
                    .collect();
                let chunked =
                    columns.len() == 1 && (columns[0] == JSON_COLUMN || columns[0] == XML_COLUMN);
                current = Some(ResultSet {
                    columns,
                    rows: Vec::new(),
                    chunks: chunked.then(String::new),
                });
            }
            CommandItem::Row(row) => {
                let Some(set) = current.as_mut() else {
                    continue;
                };
                match &mut set.chunks {
                    Some(chunks) => {
                        if let Some(Variant::String(s)) = row
                            .cells()
                            .next()
                            .map(|(_, d)| to_variant(d, settings.use_utc))
                        {
                            chunks.push_str(&s);
                        }
                    }
                    None => set.rows.push(row_object(&row, settings)),
                }
            }
            CommandItem::ReturnStatus(status) => {
                outcome.return_value = Some(i64::from(status as i32))
            }
            CommandItem::ReturnValue(rv) => {
                let name = rv.name().trim_start_matches('@').to_string();
                outcome
                    .output
                    .insert(name, to_variant(rv.data(), settings.use_utc));
            }
            CommandItem::RowsAffected(n) => outcome.rows_affected.push(n),
        }
    }
    if let Some(set) = current.take() {
        outcome.recordsets.push(set.finish(settings));
    }
    if req.mode == Mode::Query {
        outcome.return_value = None;
    }
    Ok(outcome)
}

/// Pide una conexión al pool y ejecuta la petición.
async fn run(pool: &Pool, req: &Request, settings: &Settings) -> Result<Outcome, Failure> {
    let mut conn = pool.get().await.map_err(|e| match e {
        bb8::RunError::User(e) => Failure::from_sql(&e, true),
        bb8::RunError::TimedOut => {
            let message = format!("no se pudo conectar con {} a tiempo", settings.label);
            let details =
                variant!({"code": "ETIMEOUT", "name": "ConnectionError", "message": message});
            Failure {
                message,
                details: Some(details),
            }
        }
    })?;
    conn.busy = true;
    let result = execute(&mut conn.client, req, settings).await;
    // Un error del servidor deja la conexión lista para la siguiente petición;
    // cualquier otro (red, tiempo agotado…), no.
    conn.busy =
        matches!(&result, Err(e) if !matches!(e, SqlError::Server(_) | SqlError::Conversion(_)));
    result.map_err(|e| Failure::from_sql(&e, false))
}

fn finish(mut msg: Msg, outcome: Outcome, shared: &Shared) -> Msg {
    let _ = msg.set("sqlInfo", Variant::Array(Vec::new()));
    if let Some(Variant::Array(params)) = msg.get("queryParams").cloned() {
        let params = params
            .into_iter()
            .map(|mut p| {
                if let Some(map) = p.as_object_mut()
                    && map.get("output").is_some_and(truthy_variant)
                    && let Some(name) = map.get("name").and_then(Variant::as_str)
                {
                    let name = name.trim().trim_start_matches('@').to_string();
                    let value = outcome.output.get(&name).cloned().unwrap_or(Variant::Null);
                    map.insert("value".into(), value);
                }
                p
            })
            .collect();
        let _ = msg.set("queryParams", Variant::Array(params));
    }
    let first = outcome.recordsets.first().cloned();
    let result = if shared.driver_output {
        let mut obj = Object::new();
        obj.insert("recordsets".into(), Variant::Array(outcome.recordsets));
        if let Some(first) = first {
            obj.insert("recordset".into(), first);
        }
        obj.insert("output".into(), Variant::Object(outcome.output));
        obj.insert(
            "rowsAffected".into(),
            Variant::Array(
                outcome
                    .rows_affected
                    .into_iter()
                    .map(Variant::from)
                    .collect(),
            ),
        );
        if let Some(rv) = outcome.return_value {
            obj.insert("returnValue".into(), Variant::from(rv));
        }
        Variant::Object(obj)
    } else {
        first.unwrap_or(Variant::Null)
    };
    if let Err(e) = msg.set(&shared.out_field, result) {
        tracing::warn!(
            "no se pudo escribir el resultado en «{}»: {e:#}",
            shared.out_field
        );
    }
    msg
}

async fn fail(mut msg: Msg, failure: Failure, shared: &Shared, ctx: &NodeContext) {
    let error = failure
        .details
        .unwrap_or_else(|| Variant::from(failure.message.as_str()));
    let _ = msg.set("error", error);
    ctx.status(variant!({"fill": "red", "shape": "ring", "text": failure.message}))
        .await;
    if shared.throw_errors {
        ctx.error(&failure.message, Some(msg)).await;
    } else {
        tracing::info!("[{}] {}", ctx.label(), failure.message);
        ctx.send(msg).await;
    }
}

#[async_trait]
impl Node for Mssql {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        self.pool = Some(connection::pool(ctx, &self.shared.settings));
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        ctx.status(variant!({})).await;
        msg.remove("error");
        let req = match self.prepare(&mut msg, ctx) {
            Ok(req) => req,
            Err(failure) => {
                fail(msg, failure, &self.shared, ctx).await;
                return Ok(());
            }
        };
        let pool = self
            .pool
            .clone()
            .ok_or_else(|| anyhow!("el nodo no ha arrancado"))?;
        // Hasta que no quede una conexión libre no se atiende el siguiente
        // mensaje: así la cola se queda en el cable y no en memoria.
        let permit = self.permits.clone().acquire_owned().await?;
        ctx.status(variant!({"fill": "blue", "shape": "dot", "text": "requesting"}))
            .await;
        let shared = self.shared.clone();
        let task_ctx = ctx.clone();
        ctx.spawn(async move {
            let _permit = permit;
            match run(&pool, &req, &shared.settings).await {
                Ok(outcome) => {
                    task_ctx
                        .status(variant!({"fill": "green", "shape": "dot", "text": "done"}))
                        .await;
                    task_ctx.send(finish(msg, outcome, &shared)).await;
                }
                Err(failure) => fail(msg, failure, &shared, &task_ctx).await,
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(v: Variant) -> Result<Param> {
        parse_param(&v)
    }

    #[test]
    fn validates_parameters() {
        let p = param(variant!({"name": "@id", "type": "int", "value": "5"})).unwrap();
        assert_eq!(p.name, "id");
        assert_eq!(
            bind(&p, true).unwrap(),
            ("@id int".to_string(), ColumnData::I32(Some(5)))
        );
        let p =
            param(variant!({"name": "total", "type": "decimal(10,2)", "output": true})).unwrap();
        assert_eq!(bind(&p, true).unwrap().0, "@total decimal(10,2) OUTPUT");
        let p = param(variant!({"name": "x", "value": "hola"})).unwrap();
        assert_eq!(bind(&p, true).unwrap().0, "@x nvarchar(max)");

        assert!(param(variant!({"name": "x"})).is_err(), "entrada sin valor");
        assert!(
            param(variant!({"name": "x", "output": true})).is_err(),
            "salida sin tipo"
        );
        assert!(param(variant!({"name": "x int; drop", "value": 1})).is_err());
        assert!(param(variant!({"value": 1})).is_err());
        assert!(param(variant!("x")).is_err());
    }

    #[test]
    fn random_uuids_are_version_4() {
        let id = uuid_v4();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
        assert_ne!(id, uuid_v4());
    }

    #[test]
    fn camel_case_columns() {
        assert_eq!(column_name("NombreCompleto", true), "nombreCompleto");
        assert_eq!(column_name("NombreCompleto", false), "NombreCompleto");
        assert_eq!(column_name("", true), "");
    }
}
