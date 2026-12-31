//! `http request`: hace una petición HTTP por cada mensaje y envía la
//! respuesta, como el nodo del núcleo de Node-RED.
//!
//! Sigue las redirecciones a mano (para rellenar `msg.redirectList`) y, si
//! falla la petición, publica el error y además envía el mensaje con el error
//! en `msg.payload`, como hace Node-RED; con `senderr`, solo publica el error.
//! Una respuesta con un estado que no es 2xx no es un fallo: sale siempre por
//! la salida, con su `msg.statusCode`.
//!
//! Con la cabecera `content-type: multipart/form-data`, un objeto se envía como
//! un formulario con ficheros (ver el módulo `multipart`).
//!
//! El campo `tls` apunta a un nodo `tls-config` (CA, certificado y clave del
//! cliente, `servername`, `verifyservercert` y ALPN) para las URL https; hace
//! falta compilar con las features `https` y `tls`.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use bytes::Bytes;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, LOCATION, SET_COOKIE};
use reqwest::{Method, StatusCode, Url};
use serde::Deserialize;
use serde_json::Value;
use tracing::warn;

use super::{HttpSettings, REQUEST_NODE_HEADER, headers_hash, msg_headers};
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::value::to_js_string;
use crate::variant;
use crate::variant::{Object, Variant};

/// Redirecciones que se siguen como mucho, las mismas que Node-RED.
const MAX_REDIRECTS: usize = 21;

#[derive(Deserialize)]
struct HeaderSpec {
    #[serde(default, rename = "keyType")]
    key_type: String,
    #[serde(default, rename = "keyValue")]
    key_value: String,
    #[serde(default, rename = "valueType")]
    value_type: String,
    #[serde(default, rename = "valueValue")]
    value_value: String,
}

#[derive(Deserialize)]
struct HttpRequestConfig {
    #[serde(default)]
    method: String,
    #[serde(default)]
    ret: String,
    #[serde(default)]
    paytoqs: Value,
    #[serde(default)]
    url: String,
    #[serde(default)]
    tls: String,
    #[serde(default)]
    proxy: String,
    #[serde(
        default,
        rename = "insecureHTTPParser",
        deserialize_with = "crate::lenient::opt_bool"
    )]
    insecure_parser: Option<bool>,
    #[serde(default, rename = "authType")]
    auth_type: String,
    #[serde(default, deserialize_with = "crate::lenient::opt_bool")]
    senderr: Option<bool>,
    #[serde(default)]
    headers: Option<Vec<HeaderSpec>>,
}

/// Qué hacer con `msg.payload` en un GET.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PayToQs {
    Ignore,
    Query,
    Body,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Ret {
    Text,
    Binary,
    Json,
}

/// El valor de una cabecera fija del nodo.
enum HeaderValueSpec {
    Fixed(String),
    /// Una propiedad del mensaje.
    Msg(String),
}

struct HttpRequest {
    /// `None` para «según msg.method».
    method: Option<Method>,
    url: String,
    ret: Ret,
    paytoqs: PayToQs,
    /// Si la petición falla, avisar solo a los `catch`.
    senderr: bool,
    headers: Vec<(String, HeaderValueSpec)>,
    timeout: Duration,
    client: reqwest::Client,
    /// Cliente que no comprueba certificados, para `msg.rejectUnauthorized = false`.
    #[cfg(feature = "https")]
    insecure: Option<reqwest::Client>,
    /// Si el nodo tiene un `tls-config`: entonces, como en Node-RED, las URL
    /// sin esquema son https y `msg.rejectUnauthorized` no cuenta.
    with_tls: bool,
}

/// Un constructor de clientes HTTP con lo que comparten todos los del nodo.
fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none())
}

/// El cliente HTTP con la configuración del `tls-config` con id `id`.
#[cfg(all(feature = "https", feature = "tls"))]
fn tls_client(cfg: &NodeConfig, id: &str) -> Result<reqwest::Client> {
    let tls = crate::tls::TlsConfig::resolve(cfg, id)?;
    let mut config = std::sync::Arc::unwrap_or_clone(tls.client_config()?);
    if config.alpn_protocols.is_empty() {
        // Lo que ofrece reqwest con su propia configuración (solo HTTP/1.1).
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
    }
    Ok(client_builder().tls_backend_preconfigured(config).build()?)
}

/// Sin las features `https` y `tls` no hay `tls-config`: falla al desplegar.
#[cfg(not(all(feature = "https", feature = "tls")))]
fn tls_client(_cfg: &NodeConfig, _id: &str) -> Result<reqwest::Client> {
    bail!(
        "la configuración TLS (tls-config) del nodo http request necesita compilar ferrored \
         con las features «https» y «tls» (cargo build --features https,tls)"
    )
}

pub(super) fn build(cfg: &NodeConfig, settings: &HttpSettings) -> Result<Box<dyn Node>> {
    let c: HttpRequestConfig = cfg.parse()?;
    let method = match c.method.trim().to_ascii_uppercase().as_str() {
        "" | "GET" => Some(Method::GET),
        "USE" => None,
        m @ ("POST" | "PUT" | "DELETE" | "PATCH" | "HEAD" | "OPTIONS") => {
            Some(Method::from_bytes(m.as_bytes())?)
        }
        other => bail!("método HTTP no soportado: «{other}»"),
    };
    let ret = match c.ret.as_str() {
        "" | "txt" => Ret::Text,
        "bin" => Ret::Binary,
        "obj" => Ret::Json,
        other => bail!("tipo de respuesta desconocido «{other}»"),
    };
    let paytoqs = match &c.paytoqs {
        Value::Null | Value::Bool(false) => PayToQs::Ignore,
        Value::Bool(true) => PayToQs::Query,
        Value::String(s) => match s.as_str() {
            "" | "ignore" | "false" => PayToQs::Ignore,
            "query" | "true" => PayToQs::Query,
            "body" => PayToQs::Body,
            other => bail!("valor de paytoqs desconocido «{other}»"),
        },
        other => bail!("valor de paytoqs no válido: {other}"),
    };
    if !c.proxy.trim().is_empty() {
        bail!("el nodo http proxy no está soportado todavía");
    }
    if c.insecure_parser == Some(true) {
        bail!("el analizador HTTP permisivo (insecureHTTPParser) no está soportado todavía");
    }
    if !c.auth_type.trim().is_empty() {
        bail!(
            "la autenticación «{}» no está soportada todavía (las credenciales no viajan en flows.json); \
             pon la cabecera Authorization a mano o el usuario en la URL",
            c.auth_type
        );
    }
    let mut headers = Vec::new();
    for spec in c.headers.unwrap_or_default() {
        let name = if spec.key_type == "other" {
            spec.key_value
        } else {
            spec.key_type
        };
        if name.trim().is_empty() {
            continue;
        }
        HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| anyhow!("cabecera no válida: «{name}»"))?;
        let value = match spec.value_type.as_str() {
            "other" => HeaderValueSpec::Fixed(spec.value_value),
            "msg" => HeaderValueSpec::Msg(spec.value_value),
            fixed => HeaderValueSpec::Fixed(fixed.to_string()),
        };
        headers.push((name, value));
    }

    let tls = c.tls.trim();
    let client = match tls.is_empty() {
        true => client_builder().build()?,
        false => tls_client(cfg, tls)?,
    };
    Ok(Box::new(HttpRequest {
        method,
        url: c.url.trim().to_string(),
        ret,
        paytoqs,
        senderr: c.senderr == Some(true),
        headers,
        timeout: settings.request_timeout,
        client,
        #[cfg(feature = "https")]
        insecure: None,
        with_tls: !tls.is_empty(),
    }))
}

/// Las plantillas `{{prop}}` y `{{{prop}}}` de la URL, con las propiedades
/// del mensaje, como el mustache de Node-RED: con dos llaves el valor se
/// escapa como HTML y con tres va tal cual. Lo que no existe queda vacío.
fn render(template: &str, msg: &Msg) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let (raw, open, close) = if after.starts_with("{{{") {
            (true, 3, "}}}")
        } else {
            (false, 2, "}}")
        };
        let Some(end) = after[open..].find(close) else {
            out.push_str(after);
            return out;
        };
        let name = after[open..open + end].trim();
        let (raw, name) = match name.strip_prefix('&') {
            Some(name) => (true, name.trim()),
            None => (raw, name),
        };
        let value = msg.get(name).map(to_js_string).unwrap_or_default();
        if raw {
            out.push_str(&value);
        } else {
            for c in value.chars() {
                match c {
                    '&' => out.push_str("&amp;"),
                    '<' => out.push_str("&lt;"),
                    '>' => out.push_str("&gt;"),
                    '"' => out.push_str("&quot;"),
                    '\'' => out.push_str("&#39;"),
                    '/' => out.push_str("&#x2F;"),
                    '`' => out.push_str("&#x60;"),
                    '=' => out.push_str("&#x3D;"),
                    c => out.push(c),
                }
            }
        }
        rest = &after[open + end + close.len()..];
    }
    out.push_str(rest);
    out
}

/// Pares clave-valor de un objeto, para una consulta o un formulario; los
/// arrays repiten la clave.
fn form_pairs(object: &Object) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for (key, value) in object {
        match value {
            Variant::Array(items) => {
                pairs.extend(items.iter().map(|v| (key.clone(), to_js_string(v))))
            }
            Variant::Null => pairs.push((key.clone(), String::new())),
            other => pairs.push((key.clone(), to_js_string(other))),
        }
    }
    pairs
}

/// El código tipo Node.js (`ECONNREFUSED`…) de un error de red.
fn error_code(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        return "ETIMEDOUT";
    }
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(e) = source {
        if let Some(io) = e.downcast_ref::<std::io::Error>() {
            return match io.kind() {
                std::io::ErrorKind::ConnectionRefused => "ECONNREFUSED",
                std::io::ErrorKind::ConnectionReset => "ECONNRESET",
                std::io::ErrorKind::TimedOut => "ETIMEDOUT",
                std::io::ErrorKind::HostUnreachable | std::io::ErrorKind::NetworkUnreachable => {
                    "EHOSTUNREACH"
                }
                _ => "EIO",
            };
        }
        source = e.source();
    }
    if error.is_connect() {
        "ENOTFOUND"
    } else {
        "EIO"
    }
}

/// Un fallo de la petición, con el código que va a `msg.statusCode`.
struct Failure {
    text: String,
    code: Option<&'static str>,
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Failure {
            text: format!("{e:#}"),
            code: None,
        }
    }
}

impl From<reqwest::Error> for Failure {
    fn from(e: reqwest::Error) -> Self {
        let code = error_code(&e);
        // La causa más profunda es la que explica algo («Connection refused…»).
        let mut text = e.to_string();
        let mut source = std::error::Error::source(&e);
        while let Some(inner) = source {
            text = inner.to_string();
            source = inner.source();
        }
        Failure {
            text,
            code: Some(code),
        }
    }
}

struct Received {
    status: StatusCode,
    headers: HeaderMap,
    url: Url,
    redirects: Vec<Variant>,
    body: Bytes,
}

/// Las cookies de las cabeceras `Set-Cookie`, como `{nombre: {value, path…}}`.
fn response_cookies(headers: &HeaderMap) -> Object {
    let mut cookies = Object::new();
    for header in headers.get_all(SET_COOKIE) {
        let text = String::from_utf8_lossy(header.as_bytes());
        let mut parts = text.split(';');
        let Some((name, value)) = parts.next().and_then(|p| p.split_once('=')) else {
            continue;
        };
        let mut cookie = Object::new();
        cookie.insert("value".into(), Variant::String(value.trim().to_string()));
        for attr in parts {
            let (key, value) = attr.split_once('=').unwrap_or((attr, ""));
            let key = key.trim().to_ascii_lowercase();
            if !key.is_empty() {
                let value = if value.is_empty() {
                    Variant::Bool(true)
                } else {
                    Variant::String(value.trim().to_string())
                };
                cookie.insert(key, value);
            }
        }
        cookies.insert(name.trim().to_string(), Variant::Object(cookie));
    }
    cookies
}

impl HttpRequest {
    fn client(&mut self, _msg: &Msg) -> Result<reqwest::Client> {
        // Con un `tls-config` manda su `verifyservercert`, como en Node-RED.
        #[cfg(feature = "https")]
        if !self.with_tls
            && _msg.get("rejectUnauthorized").and_then(Variant::as_bool) == Some(false)
        {
            if self.insecure.is_none() {
                self.insecure = Some(
                    client_builder()
                        .tls_danger_accept_invalid_certs(true)
                        .build()?,
                );
            }
            if let Some(client) = &self.insecure {
                return Ok(client.clone());
            }
        }
        Ok(self.client.clone())
    }

    /// La URL final, sin enviar nada todavía.
    fn url(&self, msg: &Msg) -> Result<String> {
        let url = if self.url.is_empty() {
            msg.get("url").map(to_js_string).unwrap_or_default()
        } else if self.url.contains("{{") {
            render(&self.url, msg)
        } else {
            self.url.clone()
        };
        let url = url.trim();
        if url.is_empty() {
            bail!("no se ha indicado la URL (ni en el nodo ni en msg.url)");
        }
        let lower = url.to_ascii_lowercase();
        Ok(
            if lower.starts_with("http://") || lower.starts_with("https://") {
                url.to_string()
            } else if self.with_tls {
                format!("https://{url}")
            } else {
                format!("http://{url}")
            },
        )
    }

    async fn execute(&mut self, msg: &Msg, url: &str) -> std::result::Result<Received, Failure> {
        let mut method = match &self.method {
            Some(method) => method.clone(),
            None => match msg.get("method").and_then(Variant::as_str) {
                Some(m) if !m.trim().is_empty() => {
                    Method::from_bytes(m.trim().to_ascii_uppercase().as_bytes())
                        .map_err(|_| anyhow!("método HTTP no válido en msg.method: «{m}»"))?
                }
                _ => Method::GET,
            },
        };
        let mut url = Url::parse(url).map_err(|e| anyhow!("URL no válida «{url}»: {e}"))?;
        if url.scheme() == "https" && !cfg!(feature = "https") {
            return Err(anyhow!(
                "las URL https necesitan ferrored compilado con la feature «https»"
            )
            .into());
        }

        // Primero `msg.headers`; las cabeceras del nodo mandan sobre ellas.
        let mut headers: Vec<(String, String)> = msg_headers(msg.get("headers"))
            .into_iter()
            .flat_map(|(k, v)| match v {
                Variant::Array(items) => items
                    .iter()
                    .map(|i| (k.clone(), to_js_string(i)))
                    .collect::<Vec<_>>(),
                other => vec![(k, to_js_string(&other))],
            })
            .collect();
        for (name, spec) in &self.headers {
            let value = match spec {
                HeaderValueSpec::Fixed(v) => v.clone(),
                HeaderValueSpec::Msg(path) => msg.get(path).map(to_js_string).unwrap_or_default(),
            };
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
            headers.push((name.clone(), value));
        }
        if let Some(Variant::Object(cookies)) = msg.get("cookies") {
            let pairs: Vec<String> = cookies
                .iter()
                .filter_map(|(name, value)| {
                    let value = match value {
                        Variant::Object(o) => o.get("value")?.clone(),
                        other => other.clone(),
                    };
                    (!value.is_null()).then(|| format!("{name}={}", to_js_string(&value)))
                })
                .collect();
            if !pairs.is_empty() {
                headers.push(("cookie".into(), pairs.join("; ")));
            }
        }
        let content_type = |headers: &[(String, String)]| {
            headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                .map(|(_, v)| v.to_ascii_lowercase())
        };

        let mut body: Option<Bytes> = None;
        let payload = msg.get("payload");
        let with_body =
            (method != Method::GET && method != Method::HEAD) || self.paytoqs == PayToQs::Body;
        if method == Method::GET
            && self.paytoqs == PayToQs::Query
            && let Some(Variant::Object(object)) = payload
        {
            url.query_pairs_mut().extend_pairs(form_pairs(object));
        } else if method != Method::GET
            && method != Method::HEAD
            && content_type(&headers).as_deref().map(str::trim) == Some("multipart/form-data")
            && let Some(form @ (Variant::Object(_) | Variant::Array(_) | Variant::Null)) = payload
        {
            // La cabecera del mensaje o del nodo no lleva el separador, y si
            // trae el tamaño es el de otro cuerpo.
            let form = super::multipart::encode(form)?;
            headers.retain(|(k, _)| {
                !k.eq_ignore_ascii_case("content-type") && !k.eq_ignore_ascii_case("content-length")
            });
            headers.push(("content-type".into(), form.content_type));
            body = Some(Bytes::from(form.body));
        } else if with_body && let Some(payload) = payload {
            body = Some(match payload {
                Variant::String(s) => Bytes::from(s.clone()),
                Variant::Bytes(b) => b.clone(),
                number @ Variant::Number(_) => Bytes::from(to_js_string(number)),
                Variant::Object(object)
                    if content_type(&headers).as_deref()
                        == Some("application/x-www-form-urlencoded") =>
                {
                    let mut form = form_urlencoded::Serializer::new(String::new());
                    form.extend_pairs(form_pairs(object));
                    Bytes::from(form.finish())
                }
                other => {
                    if content_type(&headers).is_none() {
                        headers.push(("content-type".into(), "application/json".into()));
                    }
                    Bytes::from(other.to_json().to_string())
                }
            });
        }

        let mut header_map = HeaderMap::new();
        for (name, value) in &headers {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| anyhow!("cabecera no válida: «{name}»"))?;
            let value = HeaderValue::from_str(value)
                .map_err(|_| anyhow!("valor no válido en la cabecera «{name}»"))?;
            header_map.append(name, value);
        }

        let follow = msg.get("followRedirects").and_then(Variant::as_bool) != Some(false);
        let client = self.client(msg)?;
        let mut redirects = Vec::new();
        for _ in 0..=MAX_REDIRECTS {
            let mut request = client
                .request(method.clone(), url.clone())
                .headers(header_map.clone());
            if let Some(body) = &body {
                request = request.body(body.clone());
            }
            let response = request.send().await?;
            let status = response.status();
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|l| l.to_str().ok())
                .map(str::to_string);
            if follow
                && status.is_redirection()
                && let Some(location) = location
            {
                let next = url
                    .join(&location)
                    .map_err(|e| anyhow!("redirección no válida «{location}»: {e}"))?;
                redirects.push(variant!({"location": next.as_str()}));
                if let Some(Variant::Object(entry)) = redirects.last_mut() {
                    entry.insert(
                        "cookies".into(),
                        Variant::Object(response_cookies(response.headers())),
                    );
                }
                // 303, y 301/302 tras un POST, siguen con un GET sin cuerpo.
                if status == StatusCode::SEE_OTHER
                    || (matches!(status, StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND)
                        && method == Method::POST)
                {
                    method = Method::GET;
                    body = None;
                    header_map.remove(CONTENT_TYPE);
                }
                url = next;
                continue;
            }
            let headers = response.headers().clone();
            let final_url = response.url().clone();
            let body = response.bytes().await?;
            return Ok(Received {
                status,
                headers,
                url: final_url,
                redirects,
                body,
            });
        }
        Err(anyhow!("demasiadas redirecciones (más de {MAX_REDIRECTS})").into())
    }

    fn fill(&self, msg: &mut Msg, received: Received) -> Result<()> {
        let mut headers: BTreeMap<String, Variant> = BTreeMap::new();
        for (name, value) in &received.headers {
            let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
            match headers.get_mut(name.as_str()) {
                Some(Variant::Array(items)) => items.push(Variant::String(value)),
                Some(Variant::String(prev)) => {
                    prev.push_str(", ");
                    prev.push_str(&value);
                }
                _ if name == SET_COOKIE => {
                    headers.insert(
                        name.to_string(),
                        Variant::Array(vec![Variant::String(value)]),
                    );
                }
                _ => {
                    headers.insert(name.to_string(), Variant::String(value));
                }
            }
        }
        let hash = headers_hash(&headers);
        let mut header_object: Object = headers.into_iter().collect();
        header_object.insert(REQUEST_NODE_HEADER.into(), Variant::String(hash));

        let payload = match self.ret {
            Ret::Binary => Variant::bytes(received.body),
            Ret::Text => Variant::String(String::from_utf8_lossy(&received.body).into_owned()),
            Ret::Json if received.status == StatusCode::NO_CONTENT => {
                Variant::Object(Object::new())
            }
            Ret::Json => match serde_json::from_slice::<Value>(&received.body) {
                Ok(json) => json.into(),
                Err(_) => {
                    warn!("http request: la respuesta no es JSON válido; se deja como texto");
                    Variant::String(String::from_utf8_lossy(&received.body).into_owned())
                }
            },
        };
        let cookies = response_cookies(&received.headers);

        msg.set("statusCode", u64::from(received.status.as_u16()))?;
        msg.set("headers", Variant::Object(header_object))?;
        msg.set("responseUrl", received.url.as_str())?;
        msg.set("redirectList", Variant::Array(received.redirects))?;
        if !cookies.is_empty() {
            msg.set("responseCookies", Variant::Object(cookies))?;
        }
        msg.set("payload", payload)?;
        Ok(())
    }
}

#[async_trait]
impl Node for HttpRequest {
    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let url = self.url(&msg)?;
        let timeout = match msg.get("requestTimeout").and_then(Variant::as_f64) {
            Some(ms) if ms > 0.0 => Duration::from_secs_f64(ms / 1000.0),
            _ => self.timeout,
        };

        ctx.status(variant!({"fill": "blue", "shape": "dot", "text": "requesting"}))
            .await;
        let result = match tokio::time::timeout(timeout, self.execute(&msg, &url)).await {
            Ok(result) => result,
            Err(_) => Err(Failure {
                text: "sin respuesta del servidor".into(),
                code: Some("ETIMEDOUT"),
            }),
        };
        match result {
            Ok(received) => {
                ctx.status(Variant::Null).await;
                // Un 4xx o un 5xx también es una respuesta: sale como las demás.
                self.fill(&mut msg, received)?;
                ctx.send(msg).await;
            }
            Err(failure) => {
                let code = failure.code.unwrap_or("ERROR");
                ctx.status(variant!({"fill": "red", "shape": "ring", "text": code}))
                    .await;
                // Como Node-RED: a los `catch` va el mensaje tal como llegó
                // (sirve para reintentar) y por la salida, salvo con
                // `senderr`, el mismo con el error en el payload.
                if self.senderr {
                    ctx.error(&failure.text, Some(msg)).await;
                    return Ok(());
                }
                ctx.error(&failure.text, Some(msg.clone())).await;
                msg.set("payload", format!("{} : {url}", failure.text))?;
                if let Some(code) = failure.code {
                    msg.set("statusCode", code)?;
                }
                ctx.send(msg).await;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_templates_use_msg_properties() {
        let mut msg = Msg::new();
        msg.set("id", 7).unwrap();
        msg.set("q", "a&b").unwrap();
        msg.set("p.x", "/x").unwrap();
        assert_eq!(
            render("http://h/{{id}}?q={{q}}", &msg),
            "http://h/7?q=a&amp;b"
        );
        assert_eq!(
            render("http://h{{{p.x}}}/{{&q}}/{{nada}}", &msg),
            "http://h/x/a&b/"
        );
        assert_eq!(render("sin {{cerrar", &msg), "sin {{cerrar");
    }
}
