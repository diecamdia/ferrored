//! Defensa de la API de administración frente a páginas web ajenas.
//!
//! Sin usuarios (ver [`auth`](super::auth)), quien llegue a la API puede
//! desplegar flujos (y con un nodo `file`, escribir cualquier fichero). Aunque
//! escuche solo en `127.0.0.1`, el navegador de quien la usa también llega,
//! así que una página cualquiera podría:
//!
//! - mandar un `POST /flows` «simple» (`Content-Type: text/plain`, sin
//!   preflight de CORS) y desplegar lo que quiera (CSRF);
//! - abrir el WebSocket `/comms` y leer la barra de depuración (los
//!   WebSocket no siguen la política del mismo origen);
//! - con DNS rebinding, hacer que su dominio apunte a `127.0.0.1` y leer la
//!   API como si fuera suya.
//!
//! Contra lo primero y lo segundo, las peticiones que cambian algo y el
//! WebSocket tienen que venir del mismo origen que el servidor (cabecera
//! `Origin`, que los navegadores ponen siempre en esos casos). Contra el
//! rebinding, la cabecera `Host` tiene que ser una IP, `localhost` o uno de
//! los nombres permitidos (`--admin-host`). Con usuarios se comprueba igual.

/// `host` (de la cabecera `Host`) es aceptable: una IP, `localhost`, un nombre
/// mDNS (`.local`, que una web ajena no puede hacer resolver) o uno de los
/// nombres permitidos.
pub fn host_allowed(host: &str, allowed: &[String]) -> bool {
    let name = hostname(host);
    if name.is_empty() {
        return false;
    }
    let name = name.to_ascii_lowercase();
    name.parse::<std::net::IpAddr>().is_ok()
        || name == "localhost"
        || name.ends_with(".localhost")
        || name.ends_with(".local")
        || allowed.iter().any(|a| a.eq_ignore_ascii_case(&name))
}

/// La petición viene del mismo sitio: sin `Origin` (curl, scripts; un
/// navegador la pone siempre en un POST entre sitios y en un WebSocket) o con
/// un `Origin` cuyo `host[:puerto]` es el de `Host` o un nombre permitido.
pub fn origin_allowed(origin: Option<&str>, host: Option<&str>, allowed: &[String]) -> bool {
    let Some(origin) = origin else {
        return true;
    };
    // `null`: iframes con sandbox, file://, redirecciones… nunca es el editor.
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    let origin_authority = normalize(scheme, authority);
    if let Some(host) = host
        && origin_authority == normalize(scheme, host)
    {
        return true;
    }
    // Detrás de un proxy inverso, `Host` puede no ser el nombre público.
    let name = hostname(&origin_authority);
    allowed.iter().any(|a| a.eq_ignore_ascii_case(name))
}

/// `host[:puerto]` en minúsculas y sin el puerto por defecto del esquema.
fn normalize(scheme: &str, authority: &str) -> String {
    let authority = authority.trim_end_matches('/').to_ascii_lowercase();
    let default = match scheme.to_ascii_lowercase().as_str() {
        "https" | "wss" => ":443",
        _ => ":80",
    };
    authority
        .strip_suffix(default)
        .map(str::to_string)
        .unwrap_or(authority)
}

/// El nombre de `host[:puerto]`, también con IPv6 entre corchetes.
fn hostname(authority: &str) -> &str {
    if let Some(rest) = authority.strip_prefix('[') {
        return rest.split(']').next().unwrap_or_default();
    }
    match authority.rsplit_once(':') {
        Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => name,
        _ => authority,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        let none: &[String] = &[];
        assert!(host_allowed("127.0.0.1:1880", none));
        assert!(host_allowed("[::1]:1880", none));
        assert!(host_allowed("192.168.1.20:1880", none));
        assert!(host_allowed("localhost:1880", none));
        assert!(host_allowed("raspberrypi.local:1880", none));
        assert!(!host_allowed("evil.example:1880", none));
        assert!(!host_allowed("", none));
        assert!(host_allowed("nodered.casa:1880", &["NodeRed.casa".into()]));
    }

    #[test]
    fn origins() {
        let none: &[String] = &[];
        let host = Some("127.0.0.1:1880");
        assert!(origin_allowed(None, host, none));
        assert!(origin_allowed(Some("http://127.0.0.1:1880"), host, none));
        assert!(!origin_allowed(Some("http://evil.example"), host, none));
        assert!(!origin_allowed(Some("http://127.0.0.1:9999"), host, none));
        assert!(!origin_allowed(Some("null"), host, none));
        assert!(origin_allowed(
            Some("http://localhost"),
            Some("localhost:80"),
            none
        ));
        assert!(origin_allowed(
            Some("https://nodered.casa"),
            Some("127.0.0.1:1880"),
            &["nodered.casa".into()]
        ));
    }
}
