//! Usuarios y contraseñas de la API de administración, como `adminAuth` de
//! Node-RED con `type: "credentials"`.
//!
//! Los usuarios salen de un fichero JSON con ese mismo objeto. Se entra con
//! `POST /auth/token` (usuario y contraseña a cambio de un token) y el resto
//! de peticiones llevan el token en `Authorization: Bearer`; `/comms` lo pide
//! en su primer mensaje. [`access`] dice qué permiso necesita cada ruta. Lo
//! que no es de la API (los `http in`) no pasa por aquí.
//!
//! Las sesiones viven solo en memoria: al reiniciar hay que volver a entrar.

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::net::IpAddr;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http_body_util::{BodyExt, Limited};
use hyper::body::Incoming;
use hyper::header::{
    AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, HeaderMap, HeaderValue, WWW_AUTHENTICATE,
};
use hyper::{Method, Request, StatusCode};
use serde_json::{Map, Value, json};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

use super::{empty_response, json_response};
use crate::nodes::http::HttpResponse;

/// Lo que dura una sesión si el fichero no dice otra cosa: una semana.
const SESSION_TIME: Duration = Duration::from_secs(7 * 24 * 3600);
const MAX_SESSION_TIME: Duration = Duration::from_secs(366 * 24 * 3600);
/// Sesiones abiertas de un mismo usuario; al pasarse, se cierra la más vieja.
const MAX_SESSIONS: usize = 100;

/// Los límites de intentos fallidos de Node-RED: por dirección y usuario y,
/// más alto, por usuario desde cualquier sitio, en una ventana de 10 minutos.
const LOGIN_WINDOW: Duration = Duration::from_secs(600);
const MAX_CLIENT_ATTEMPTS: u32 = 5;
const MAX_USER_ATTEMPTS: u32 = 50;
const MAX_TRACKED: usize = 10_000;

/// Contraseñas que se comprueban a la vez: bcrypt es lento a propósito y
/// cualquiera puede pedirlo, así que no debe ocupar toda la máquina.
const MAX_HASHING: usize = 2;

/// Tamaño del cuerpo de `/auth/*` y tiempo para recibirlo: son peticiones de
/// quien todavía no ha entrado.
const MAX_AUTH_BODY: usize = 8 * 1024;
const BODY_TIMEOUT: Duration = Duration::from_secs(10);
/// Un nombre más largo no es de nadie, y se guarda al contar los intentos.
const MAX_USERNAME: usize = 256;

/// Los clientes de la API que conoce Node-RED, con su «secreto» público.
const CLIENTS: &[&str] = &["node-red-editor", "node-red-admin"];
const CLIENT_SECRET: &str = "not_available";

/// Quién puede entrar en la API de administración y las sesiones abiertas.
pub struct AdminAuth {
    /// A qué se entra, para el log.
    realm: &'static str,
    users: Vec<Arc<User>>,
    session_time: Duration,
    sessions: Mutex<HashMap<String, Session>>,
    attempts: Mutex<Attempts>,
    hashing: Arc<Semaphore>,
    decoy: RandomState,
}

struct User {
    name: String,
    hash: String,
    permissions: Vec<String>,
}

/// Una sesión abierta. Se clona para quien la usa mientras dura (`/comms`).
#[derive(Clone)]
pub struct Session {
    user: Arc<User>,
    /// A qué da permiso: lo del usuario o la parte que pidió al entrar.
    scope: Arc<Vec<String>>,
    expires: Instant,
    revoked: CancellationToken,
}

impl Session {
    /// El nombre del usuario.
    pub fn username(&self) -> &str {
        &self.user.name
    }

    /// El usuario como lo espera el editor en `/settings`.
    pub fn describe(&self) -> Value {
        json!({"username": self.user.name, "permissions": self.user.permissions})
    }

    /// Tiene un permiso como `flows.write`.
    pub fn can(&self, permission: &str) -> bool {
        self.scope.iter().any(|s| allows(s, permission))
    }

    /// Espera a que la sesión caduque o se cierre.
    pub async fn ended(&self) {
        tokio::select! {
            _ = self.revoked.cancelled() => {}
            _ = tokio::time::sleep_until(self.expires.into()) => {}
        }
    }
}

/// `scope` (`*`, `read`, `flows.read`…) da el permiso pedido. El permiso
/// vacío lo tiene cualquiera que haya entrado.
fn allows(scope: &str, permission: &str) -> bool {
    if permission.is_empty() || scope == "*" || scope == permission {
        return true;
    }
    match scope {
        "read" | "*.read" => permission == "read" || permission.ends_with(".read"),
        "write" | "*.write" => permission == "write" || permission.ends_with(".write"),
        _ => false,
    }
}

/// Qué hace falta para usar una ruta de la API.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Access {
    /// Nada: la página del editor, sus ficheros y la pantalla de acceso.
    Public,
    /// Haber entrado con un usuario que tenga este permiso.
    Needs(&'static str),
}

/// El permiso de cada ruta, los mismos que en Node-RED. `None` es que la ruta
/// no es de la API: la atienden los `http in` y nunca llega a ella.
pub fn access(method: &Method, parts: &[&str]) -> Option<Access> {
    use Access::{Needs, Public};
    let get = method == Method::GET || method == Method::HEAD;
    let post = method == Method::POST;
    let delete = method == Method::DELETE;
    Some(match parts {
        ["auth", "login"] if get => Public,
        ["auth", "token"] if post => Public,
        ["auth", "revoke"] if post => Needs(""),
        // El token va en el primer mensaje del WebSocket.
        ["comms"] if get => Public,
        // El navegador los pide sin la cabecera `Authorization`.
        ["" | "theme"] | ["locales", _] if get => Public,
        ["red" | "vendor" | "types" | "favicon.ico" | "resources", ..] if get => Public,
        ["disenador", "nodos"] if get => Needs("nodes.read"),
        ["disenador", ..] if get => Public,
        ["icons", _, _] | ["icons", _, _, _] | ["debug", "view", ..] if get => Public,
        ["flows"] | ["flows", "state"] if get => Needs("flows.read"),
        ["flows"] if post => Needs("flows.write"),
        ["settings"] | ["settings", "user"] if get => Needs("settings.read"),
        ["settings", "user"] if post => Needs("settings.write"),
        ["nodes"] | ["nodes", "messages"] | ["icons"] if get => Needs("nodes.read"),
        ["plugins"] | ["plugins", "messages"] if get => Needs("plugins.read"),
        ["credentials", _, _] if get => Needs("credentials.read"),
        ["context", ..] if get => Needs("context.read"),
        ["context", ..] if delete => Needs("context.write"),
        ["inject", _] if post => Needs("inject.write"),
        ["debug", _] | ["debug", _, _] if post => Needs("debug.write"),
        _ => return None,
    })
}

impl std::fmt::Debug for AdminAuth {
    /// Sin usuarios, contraseñas ni sesiones.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminAuth")
            .field("realm", &self.realm)
            .finish_non_exhaustive()
    }
}

impl AdminAuth {
    /// Lee los usuarios de un fichero JSON: `{"type": "credentials", "users":
    /// [{"username", "password", "permissions"}], "sessionExpiryTime": s}`.
    pub fn from_file(path: &Path) -> Result<AdminAuth> {
        std::fs::read_to_string(path)
            .context("no se pudo leer")
            .and_then(|text| Self::from_json(&text))
            .with_context(|| format!("usuarios de la API ({})", path.display()))
    }

    /// Como [`from_file`](Self::from_file), con el contenido ya leído. Los
    /// errores nunca incluyen las contraseñas.
    pub fn from_json(text: &str) -> Result<AdminAuth> {
        let config: Value = serde_json::from_str(text).context("JSON no válido")?;
        let config = config
            .as_object()
            .context("se esperaba un objeto como «adminAuth» de Node-RED")?;
        for key in config.keys() {
            match key.as_str() {
                "type" | "users" | "sessionExpiryTime" => {}
                "default" => bail!(
                    "«default» (acceso anónimo) no está soportado: todos los usuarios tienen que entrar con contraseña"
                ),
                "strategy" | "module" | "tokens" | "tokenHeader" | "authenticate" => {
                    bail!("«{key}» no está soportado: solo usuarios con contraseña")
                }
                other => bail!("campo desconocido «{other}»"),
            }
        }
        match config.get("type").and_then(Value::as_str) {
            Some("credentials") => {}
            Some(other) => bail!("«type» «{other}» no está soportado: solo «credentials»"),
            None => bail!("falta «type»: \"credentials\""),
        }
        let session_time = match config.get("sessionExpiryTime") {
            None => SESSION_TIME,
            Some(value) => value
                .as_u64()
                .map(Duration::from_secs)
                .filter(|t| !t.is_zero() && *t <= MAX_SESSION_TIME)
                .context(
                    "«sessionExpiryTime» deben ser segundos: un entero desde 1 hasta un año",
                )?,
        };
        // Node-RED admite también un solo usuario sin array.
        let entries = match config.get("users") {
            Some(Value::Array(users)) => users.as_slice(),
            Some(user @ Value::Object(_)) => std::slice::from_ref(user),
            _ => bail!("falta «users», la lista de usuarios"),
        };
        let mut users: Vec<Arc<User>> = Vec::new();
        for (i, entry) in entries.iter().enumerate() {
            let user = parse_user(entry).with_context(|| format!("usuario nº {}", i + 1))?;
            if users.iter().any(|u| u.name == user.name) {
                bail!("el usuario «{}» está repetido", user.name);
            }
            users.push(Arc::new(user));
        }
        if users.is_empty() {
            bail!("«users» está vacío: nadie podría entrar");
        }
        Ok(AdminAuth {
            realm: "API de administración",
            users,
            session_time,
            sessions: Mutex::default(),
            attempts: Mutex::default(),
            hashing: Arc::new(Semaphore::new(MAX_HASHING)),
            decoy: RandomState::new(),
        })
    }

    /// Los mismos usuarios, pero para entrar en otro sitio: cambia lo que dice
    /// el log.
    pub fn for_realm(mut self, realm: &'static str) -> AdminAuth {
        self.realm = realm;
        self
    }

    fn sessions(&self) -> MutexGuard<'_, HashMap<String, Session>> {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn attempts(&self) -> MutexGuard<'_, Attempts> {
        self.attempts.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// La sesión de un token, si es válido y no ha caducado.
    pub fn session(&self, token: &str) -> Option<Session> {
        let sessions = self.sessions();
        let session = sessions.get(token)?;
        (session.expires > Instant::now()).then(|| session.clone())
    }

    /// La sesión de una petición, si tiene el permiso; si no, la respuesta
    /// con la que se rechaza (401 en los dos casos, como Node-RED).
    pub fn authorize(
        &self,
        headers: &HeaderMap,
        permission: &str,
    ) -> Result<Session, Box<HttpResponse>> {
        let token = headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, token)| token.trim());
        let Some(session) = token.and_then(|t| self.session(t)) else {
            let mut response = empty_response(StatusCode::UNAUTHORIZED);
            let challenge = match token {
                Some(_) => "Bearer realm=\"ferrored\", error=\"invalid_token\"",
                None => "Bearer realm=\"ferrored\"",
            };
            response
                .headers_mut()
                .insert(WWW_AUTHENTICATE, HeaderValue::from_static(challenge));
            return Err(Box::new(response));
        };
        if !session.can(permission) {
            debug!(
                "{}: «{}» no tiene el permiso {permission}",
                self.realm,
                session.username()
            );
            return Err(Box::new(empty_response(StatusCode::UNAUTHORIZED)));
        }
        Ok(session)
    }

    // -----------------------------------------------------------------------
    // Rutas `/auth/*`

    /// `GET /auth/login`: qué tiene que preguntar la pantalla de acceso.
    pub fn login_prompts(&self) -> HttpResponse {
        let prompts = json!([
            {"id": "username", "type": "text", "label": "user.username"},
            {"id": "password", "type": "password", "label": "user.password"},
        ]);
        json_response(
            StatusCode::OK,
            json!({"type": "credentials", "prompts": prompts}),
        )
    }

    /// `POST /auth/token`: usuario y contraseña a cambio de un token.
    pub async fn token(&self, req: Request<Incoming>, ip: IpAddr) -> HttpResponse {
        let fields = match read_fields(req).await {
            Ok(fields) => fields,
            Err(response) => return *response,
        };
        let field = |name: &str| fields.get(name).map(String::as_str).unwrap_or_default();
        let secret = Some(field("client_secret")).filter(|s| !s.is_empty());
        if !CLIENTS.contains(&field("client_id"))
            || secret.unwrap_or(CLIENT_SECRET) != CLIENT_SECRET
        {
            return empty_response(StatusCode::UNAUTHORIZED);
        }
        if field("grant_type") != "password" {
            return oauth_error(
                StatusCode::NOT_IMPLEMENTED,
                "unsupported_grant_type",
                "solo se admite grant_type=password",
            );
        }
        let (username, password) = (field("username"), field("password"));
        if username.is_empty() || password.is_empty() || username.len() > MAX_USERNAME {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "falta el usuario o la contraseña, o no son válidos",
            );
        }
        match self.login(ip, username, password, field("scope")).await {
            Ok(token) => {
                let mut response = json_response(
                    StatusCode::OK,
                    json!({
                        "access_token": token,
                        "expires_in": self.session_time.as_secs(),
                        "token_type": "Bearer",
                    }),
                );
                response
                    .headers_mut()
                    .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
                response
            }
            Err(LoginError::TooMany) => oauth_error(
                StatusCode::TOO_MANY_REQUESTS,
                "invalid_request",
                "demasiados intentos: espera 10 minutos y vuelve a probar",
            ),
            Err(LoginError::Denied) => oauth_error(
                StatusCode::FORBIDDEN,
                "invalid_grant",
                "usuario o contraseña incorrectos",
            ),
            Err(LoginError::Internal(e)) => {
                error!("{}: no se pudo comprobar un acceso: {e:#}", self.realm);
                oauth_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "server_error",
                    "no se pudo comprobar el acceso",
                )
            }
        }
    }

    /// `POST /auth/revoke`: cierra la sesión del token que va en el cuerpo.
    pub async fn revoke(&self, req: Request<Incoming>) -> HttpResponse {
        let fields = match read_fields(req).await {
            Ok(fields) => fields,
            Err(response) => return *response,
        };
        let token = fields.get("token").map(String::as_str).unwrap_or_default();
        let session = self.sessions().remove(token);
        if let Some(session) = session {
            session.revoked.cancel();
            info!(
                "{}: «{}» ha cerrado su sesión",
                self.realm,
                session.username()
            );
        }
        empty_response(StatusCode::OK)
    }

    /// Comprueba la contraseña y abre una sesión. Devuelve su token.
    async fn login(
        &self,
        ip: IpAddr,
        username: &str,
        password: &str,
        scope: &str,
    ) -> Result<String, LoginError> {
        // Se cuenta antes de comprobar: si no, muchas peticiones a la vez
        // pasarían todas antes de que fallara la primera.
        if !self.attempts().record(ip, username, Instant::now()) {
            debug!(
                "{}: acceso bloqueado desde {ip} por demasiados intentos",
                self.realm
            );
            return Err(LoginError::TooMany);
        }

        // Si el usuario no existe se comprueba igualmente contra el hash de
        // otro (siempre el mismo para cada nombre), y así lo que se tarda en
        // contestar no dice qué usuarios existen.
        let user = self.users.iter().find(|u| u.name == username);
        let decoy = self.decoy.hash_one(username) as usize % self.users.len();
        let hash = user.unwrap_or(&self.users[decoy]).hash.clone();
        let password = password.to_string();
        let permit = self.hashing.clone().acquire_owned().await;
        let permit = permit.map_err(|e| LoginError::Internal(e.into()))?;
        let matches = tokio::task::spawn_blocking(move || {
            // Hasta que termine, aunque quien preguntaba se haya ido.
            let _permit = permit;
            bcrypt::verify(password, &hash)
        })
        .await
        .map_err(|e| LoginError::Internal(e.into()))?
        .map_err(|e| LoginError::Internal(anyhow!("{e}")))?;

        let Some(user) = user else {
            // Sin el nombre: hay quien escribe ahí la contraseña.
            warn!(
                "{}: acceso fallido desde {ip} con un usuario que no existe",
                self.realm
            );
            return Err(LoginError::Denied);
        };
        let scope: Vec<String> = match scope.trim() {
            "" => user.permissions.clone(),
            asked => asked.split_whitespace().map(str::to_string).collect(),
        };
        let within = |s: &String| user.permissions.iter().any(|p| allows(p, s));
        if !matches || !scope.iter().all(within) {
            warn!(
                "{}: acceso fallido de «{}» desde {ip}",
                self.realm,
                user.name
            );
            return Err(LoginError::Denied);
        }
        let token = self.open_session(user, scope)?;
        self.attempts().succeeded(ip, username);
        info!(
            "{}: ha entrado «{}» desde {ip}",
            self.realm,
            user.name
        );
        Ok(token)
    }

    fn open_session(&self, user: &Arc<User>, scope: Vec<String>) -> Result<String, LoginError> {
        let mut random = [0u8; 32];
        getrandom::fill(&mut random)
            .map_err(|e| LoginError::Internal(anyhow!("sin números aleatorios: {e}")))?;
        let token = URL_SAFE_NO_PAD.encode(random);

        let now = Instant::now();
        let mut sessions = self.sessions();
        sessions.retain(|_, s| s.expires > now);
        let own = sessions.iter().filter(|(_, s)| Arc::ptr_eq(&s.user, user));
        if own.clone().count() >= MAX_SESSIONS
            && let Some(oldest) = own.min_by_key(|(_, s)| s.expires).map(|(t, _)| t.clone())
            && let Some(session) = sessions.remove(&oldest)
        {
            session.revoked.cancel();
        }
        sessions.insert(
            token.clone(),
            Session {
                user: user.clone(),
                scope: Arc::new(scope),
                expires: now + self.session_time,
                revoked: CancellationToken::new(),
            },
        );
        Ok(token)
    }
}

/// Por qué no se ha podido entrar.
enum LoginError {
    TooMany,
    Denied,
    Internal(anyhow::Error),
}

fn parse_user(entry: &Value) -> Result<User> {
    let entry = entry
        .as_object()
        .context("se esperaba un objeto con «username», «password» y «permissions»")?;
    for key in entry.keys() {
        if !["username", "password", "permissions"].contains(&key.as_str()) {
            bail!("campo no soportado «{key}»");
        }
    }
    let text = |key: &str| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .with_context(|| format!("falta «{key}»"))
    };
    let name = text("username")?.to_string();
    if name.len() > MAX_USERNAME {
        bail!("«username» es demasiado largo");
    }
    let hash = text("password")?.to_string();
    let cost = bcrypt::HashParts::from_str(&hash)
        .ok()
        .map(|h| h.get_cost());
    // `$2x$` es de una versión con errores que Node-RED tampoco comprueba.
    if hash.starts_with("$2x$") || !cost.is_some_and(|c| (4..=31).contains(&c)) {
        bail!(
            "«password» de «{name}» no es un hash bcrypt: se genera con «node-red admin hash-pw»"
        );
    }
    let permissions = match entry.get("permissions") {
        Some(Value::Array(list)) if !list.is_empty() => list.iter().collect(),
        Some(one @ Value::String(_)) => vec![one],
        _ => bail!("falta «permissions» de «{name}»: \"*\" o \"read\""),
    };
    let permissions = permissions
        .into_iter()
        .map(|p| match p.as_str() {
            Some(p @ ("*" | "read")) => Ok(p.to_string()),
            _ => bail!("permiso no soportado de «{name}»: {p} (solo \"*\" o \"read\")"),
        })
        .collect::<Result<_>>()?;
    Ok(User {
        name,
        hash,
        permissions,
    })
}

/// Un error de OAuth 2 como los da Node-RED en `/auth/token`.
fn oauth_error(status: StatusCode, code: &str, description: &str) -> HttpResponse {
    json_response(
        status,
        json!({"error": code, "error_description": description}),
    )
}

/// Los campos de un cuerpo de formulario o JSON. Solo admite textos.
async fn read_fields(req: Request<Incoming>) -> Result<HashMap<String, String>, Box<HttpResponse>> {
    let is_json = req
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim_start().starts_with("application/json"));
    let body = Limited::new(req.into_body(), MAX_AUTH_BODY).collect();
    let body = match tokio::time::timeout(BODY_TIMEOUT, body).await {
        Ok(Ok(body)) => body.to_bytes(),
        Ok(Err(_)) => return Err(Box::new(empty_response(StatusCode::PAYLOAD_TOO_LARGE))),
        Err(_) => return Err(Box::new(empty_response(StatusCode::REQUEST_TIMEOUT))),
    };
    if !is_json {
        return Ok(form_urlencoded::parse(&body).into_owned().collect());
    }
    let fields: Option<Map<String, Value>> = serde_json::from_slice(&body).ok();
    fields
        .and_then(|fields| {
            fields
                .into_iter()
                .map(|(key, value)| Some((key, value.as_str()?.to_string())))
                .collect()
        })
        .ok_or_else(|| {
            Box::new(oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "se esperaba un objeto JSON con textos",
            ))
        })
}

/// Los intentos de entrar de los últimos minutos, por dirección y usuario y
/// por usuario. Cuentan también los de usuarios que no existen.
#[derive(Default)]
struct Attempts(HashMap<(Option<IpAddr>, String), Attempt>);

struct Attempt {
    count: u32,
    start: Instant,
}

impl Attempts {
    /// Apunta un intento, o devuelve `false` si ya hay demasiados. Los
    /// rechazados no cuentan, para no alargar el bloqueo.
    fn record(&mut self, ip: IpAddr, username: &str, now: Instant) -> bool {
        let limits = [
            ((Some(ip), username.to_string()), MAX_CLIENT_ATTEMPTS),
            ((None, username.to_string()), MAX_USER_ATTEMPTS),
        ];
        let active = |a: &Attempt| now.duration_since(a.start) < LOGIN_WINDOW;
        if limits.iter().any(|(key, max)| {
            self.0
                .get(key)
                .is_some_and(|a| active(a) && a.count >= *max)
        }) {
            return false;
        }
        for (key, _) in limits {
            if !self.0.contains_key(&key) && self.0.len() >= MAX_TRACKED {
                self.make_room(now);
            }
            let attempt = self.0.entry(key).or_insert(Attempt {
                count: 0,
                start: now,
            });
            if !active(attempt) {
                *attempt = Attempt {
                    count: 0,
                    start: now,
                };
            }
            attempt.count += 1;
        }
        true
    }

    /// Quita los caducados y, si no basta, el más viejo.
    fn make_room(&mut self, now: Instant) {
        self.0
            .retain(|_, a| now.duration_since(a.start) < LOGIN_WINDOW);
        if self.0.len() >= MAX_TRACKED
            && let Some(oldest) = self
                .0
                .iter()
                .min_by_key(|(_, a)| a.start)
                .map(|(k, _)| k.clone())
        {
            self.0.remove(&oldest);
        }
    }

    /// Ha entrado: se olvidan los fallos desde esa dirección. Los del usuario
    /// desde cualquier sitio, no, para que entrar no ayude a quien prueba
    /// contraseñas desde otra parte.
    fn succeeded(&mut self, ip: IpAddr, username: &str) {
        self.0.remove(&(Some(ip), username.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// «secreto» con coste 4, en las tres variantes que se aceptan.
    fn hash(prefix: &str) -> String {
        bcrypt::hash("secreto", 4)
            .unwrap()
            .replacen("$2b$", prefix, 1)
    }

    fn config(users: Value) -> String {
        json!({"type": "credentials", "users": users}).to_string()
    }

    fn error(text: &str) -> String {
        format!(
            "{:#}",
            AdminAuth::from_json(text).expect_err("debería fallar")
        )
    }

    const IP: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

    #[test]
    fn permissions() {
        assert!(allows("*", "flows.write"));
        assert!(allows("read", "flows.read"));
        assert!(allows("read", "read"));
        assert!(allows("read", ""));
        assert!(!allows("read", "flows.write"));
        assert!(!allows("read", "*"));
        assert!(!allows("read", "spread"));
        assert!(allows("write", "flows.write") && !allows("write", "flows.read"));
        assert!(allows("flows.read", "flows.read"));
        assert!(!allows("flows.read", "context.read"));
    }

    #[test]
    fn unsupported_configurations_are_errors() {
        let user = json!({"username": "ana", "password": hash("$2b$"), "permissions": "*"});
        assert!(AdminAuth::from_json(&config(json!([user]))).is_ok());
        assert!(AdminAuth::from_json(&config(user.clone())).is_ok());

        let with = |key: &str, value: Value| {
            let mut config = json!({"type": "credentials", "users": [user.clone()]});
            config[key] = value;
            error(&config.to_string())
        };
        assert!(with("default", json!({"permissions": "read"})).contains("anónimo"));
        assert!(with("strategy", json!({})).contains("strategy"));
        assert!(with("tokens", json!([])).contains("tokens"));
        assert!(with("otro", json!(1)).contains("«otro»"));
        assert!(with("type", json!("strategy")).contains("strategy"));
        for bad in [json!(0), json!(-1), json!("60"), json!(u64::MAX)] {
            assert!(with("sessionExpiryTime", bad).contains("sessionExpiryTime"));
        }
        assert!(error("{}").contains("type"));
        assert!(error("[").contains("JSON"));
        assert!(error(&config(json!([]))).contains("vacío"));
        assert!(error(&config(json!([user, user]))).contains("repetido"));

        let with = |key: &str, value: Value| {
            let mut user = user.clone();
            user[key] = value;
            error(&config(json!([user])))
        };
        // Una contraseña en claro no se acepta ni aparece en el error.
        let message = with("password", json!("en-claro"));
        assert!(message.contains("hash-pw") && !message.contains("en-claro"));
        assert!(with("password", json!(hash("$2x$"))).contains("hash-pw"));
        assert!(with("permissions", json!("flows.write")).contains("flows.write"));
        assert!(with("permissions", json!([])).contains("permissions"));
        assert!(with("username", json!("")).contains("username"));
        assert!(with("token", json!("abc")).contains("«token»"));
    }

    #[tokio::test]
    async fn every_node_red_hash_prefix_works() {
        for prefix in ["$2a$", "$2b$", "$2y$"] {
            let users =
                json!([{"username": "ana", "password": hash(prefix), "permissions": "read"}]);
            let auth = AdminAuth::from_json(&config(users)).unwrap();
            let token = auth.login(IP, "ana", "secreto", "").await.ok().unwrap();
            let session = auth.session(&token).unwrap();
            assert_eq!(session.username(), "ana");
            assert!(session.can("flows.read") && !session.can("flows.write"));
            assert!(auth.login(IP, "ana", "Secreto", "").await.is_err());
            assert!(auth.login(IP, "eva", "secreto", "").await.is_err());
            // Pedir más de lo que tiene el usuario, tampoco.
            assert!(auth.login(IP, "ana", "secreto", "*").await.is_err());
        }
    }

    /// Un hash hecho con el módulo que usa `node-red admin hash-pw`.
    #[test]
    fn verifies_a_real_node_red_hash() {
        let hash = "$2y$08$82rPSWzrDe7IQMMUrPoG3.iawqJAFLHQKUrpe2p6ils8StiHeISeu";
        assert!(bcrypt::verify("contraseña", hash).unwrap());
        assert!(!bcrypt::verify("contrasena", hash).unwrap());
    }

    #[tokio::test]
    async fn sessions_expire_and_are_capped() {
        let users = json!([{"username": "ana", "password": hash("$2b$"), "permissions": "*"}]);
        let auth = AdminAuth::from_json(&config(users)).unwrap();
        let user = auth.users[0].clone();
        let open = || auth.open_session(&user, vec!["*".into()]).ok().unwrap();
        let first = open();
        let watched = auth.session(&first).unwrap();
        let tokens: Vec<String> = (0..MAX_SESSIONS).map(|_| open()).collect();
        assert!(auth.session(&first).is_none(), "la más vieja se cierra");
        watched.ended().await;
        assert!(tokens.iter().all(|t| auth.session(t).is_some()));

        auth.sessions().get_mut(&tokens[0]).unwrap().expires = Instant::now();
        assert!(auth.session(&tokens[0]).is_none());
        assert!(auth.session("").is_none());
    }

    #[test]
    fn attempts_are_limited_like_node_red() {
        let mut attempts = Attempts::default();
        let start = Instant::now();
        let ip = |n: u8| IpAddr::from([10, 0, 0, n]);
        for _ in 0..5 {
            assert!(attempts.record(ip(1), "ana", start));
        }
        assert!(!attempts.record(ip(1), "ana", start));
        // Otra dirección u otro usuario siguen pudiendo.
        assert!(attempts.record(ip(2), "ana", start));
        assert!(attempts.record(ip(1), "eva", start));
        // Pasada la ventana, vuelve a poder.
        assert!(attempts.record(ip(1), "ana", start + LOGIN_WINDOW));

        // El límite por usuario, desde muchas direcciones.
        let mut attempts = Attempts::default();
        for n in 0..50 {
            assert!(attempts.record(ip(n), "ana", start));
        }
        assert!(!attempts.record(ip(200), "ana", start));
        attempts.succeeded(ip(1), "ana");
        assert!(!attempts.record(ip(1), "ana", start));

        // La memoria de los intentos no crece sin límite.
        for n in 0..MAX_TRACKED / 2 + 100 {
            attempts.record(ip(1), &format!("u{n}"), start);
        }
        assert!(attempts.0.len() <= MAX_TRACKED);
    }

    #[test]
    fn routes_that_are_not_of_the_api() {
        let of =
            |method: Method, path: &str| access(&method, &path[1..].split('/').collect::<Vec<_>>());
        assert_eq!(of(Method::GET, "/hola"), None);
        assert_eq!(of(Method::PUT, "/flows"), None);
        assert_eq!(of(Method::GET, "/auth/callback"), None);
        assert_eq!(of(Method::GET, "/debug/view/x.js"), Some(Access::Public));
        assert_eq!(
            of(Method::POST, "/debug/view/enable"),
            Some(Access::Needs("debug.write"))
        );
    }
}
