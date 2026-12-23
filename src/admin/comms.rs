//! `/comms`: el WebSocket por el que el editor recibe lo que pasa en el
//! runtime (despliegues, estado de los nodos, barra de depuración).
//!
//! El protocolo es el de Node-RED: el editor manda `{"subscribe": tema}` (con
//! comodines `+` y `#` como en MQTT) y recibe arrays de `{"topic", "data"}`.
//! Algunos temas se recuerdan y se envían a quien se suscribe después
//! (el último despliegue, el estado de cada nodo).
//!
//! Si la API tiene usuarios, el primer mensaje tiene que ser `{"auth": token}`.
//! Se contesta `{"auth": "ok"}` y, si el token no vale o la sesión se acaba,
//! `{"auth": "fail"}` y se cierra. Hasta entonces no se envía nada más.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use base64::Engine as _;
use hyper::upgrade::Upgraded;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use tracing::debug;

use super::auth::{AdminAuth, Session};

/// Cada cuánto se manda el latido (`hb`) para que el editor sepa que seguimos.
const HEARTBEAT: Duration = Duration::from_secs(15);

/// Tamaño máximo de un mensaje del editor (solo manda suscripciones).
const MAX_FRAME: u64 = 64 * 1024;

/// Tiempo para mandar el token antes de cerrar la conexión.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(30);

/// Mensajes que se pueden acumular para un editor lento antes de perderlos.
const BACKLOG: usize = 1024;

/// Reparte los eventos entre los editores conectados.
pub struct Hub {
    tx: broadcast::Sender<Arc<(String, Value)>>,
    retained: Mutex<BTreeMap<String, Value>>,
}

impl Default for Hub {
    fn default() -> Self {
        Hub {
            tx: broadcast::channel(BACKLOG).0,
            retained: Mutex::default(),
        }
    }
}

impl Hub {
    /// Envía un evento a los editores conectados ahora.
    pub fn publish(&self, topic: &str, data: Value) {
        let _ = self.tx.send(Arc::new((topic.to_string(), data)));
    }

    /// Como [`publish`](Self::publish), y además lo recuerda para quien se
    /// suscriba después. Un objeto vacío lo olvida.
    pub fn publish_retained(&self, topic: &str, data: Value) {
        {
            let mut retained = self.lock();
            if data.as_object().is_some_and(|o| o.is_empty()) {
                retained.remove(topic);
            } else {
                retained.insert(topic.to_string(), data.clone());
            }
        }
        self.publish(topic, data);
    }

    /// Olvida y borra en los editores el estado de todos los nodos.
    pub fn clear_statuses(&self) {
        let topics: Vec<String> = self
            .lock()
            .keys()
            .filter(|t| t.starts_with("status/"))
            .cloned()
            .collect();
        for topic in topics {
            self.publish_retained(&topic, json!({}));
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Value>> {
        self.retained.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Lo recordado que encaja con una suscripción nueva.
    fn retained_for(&self, filter: &str) -> Vec<Value> {
        self.lock()
            .iter()
            .filter(|(topic, _)| topic_matches(filter, topic))
            .map(|(topic, data)| json!({"topic": topic, "data": data}))
            .collect()
    }
}

/// `filter` encaja con `topic` con los comodines de MQTT: `+` es un nivel y
/// `#`, el resto.
fn topic_matches(filter: &str, topic: &str) -> bool {
    let mut levels = topic.split('/');
    for part in filter.split('/') {
        if part == "#" {
            return true;
        }
        match levels.next() {
            Some(level) if part == "+" || part == level => {}
            _ => return false,
        }
    }
    levels.next().is_none()
}

/// La cabecera `Sec-WebSocket-Accept` que corresponde a una clave del cliente.
pub fn accept_key(key: &str) -> String {
    const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    base64::engine::general_purpose::STANDARD.encode(sha1(format!("{key}{GUID}").as_bytes()))
}

/// Atiende una conexión ya convertida en WebSocket hasta que se cierra o se
/// para el servidor. Con `auth`, solo envía eventos a quien se identifica.
pub async fn serve(
    upgraded: Upgraded,
    hub: Arc<Hub>,
    cancel: CancellationToken,
    auth: Option<Arc<AdminAuth>>,
) {
    let (mut reader, mut writer) = tokio::io::split(TokioIo::new(upgraded));
    // Leer un mensaje no se puede interrumpir a medias: va en su propia tarea.
    let (frames_tx, mut frames) = mpsc::channel(16);
    let reading = tokio::spawn(async move {
        loop {
            let frame = read_frame(&mut reader).await;
            let end = !matches!(frame, Ok(Frame::Text(_) | Frame::Ping(_) | Frame::Other));
            if frames_tx.send(frame).await.is_err() || end {
                break;
            }
        }
    });

    let mut events = hub.tx.subscribe();
    let mut subscriptions: HashSet<String> = HashSet::new();
    let mut heartbeat = tokio::time::interval(HEARTBEAT);
    let mut session: Option<Session> = None;
    let login_deadline = tokio::time::Instant::now() + LOGIN_TIMEOUT;
    loop {
        let allowed = auth.is_none() || session.is_some();
        let outgoing = tokio::select! {
            _ = cancel.cancelled() => break,
            _ = session_over(auth.is_some(), session.as_ref(), login_deadline) => {
                let _ = write_auth(&mut writer, "fail").await;
                break;
            }
            frame = frames.recv() => match frame {
                Some(Ok(Frame::Text(text))) => {
                    if let Some(auth) = &auth {
                        match login(auth, &text, allowed) {
                            Login::NotAsked => {}
                            Login::Ignore => continue,
                            Login::Ok(new) => {
                                if !allowed {
                                    // Lo de antes de entrar no se envía.
                                    events = events.resubscribe();
                                }
                                session = Some(new);
                                if write_auth(&mut writer, "ok").await.is_err() {
                                    break;
                                }
                                continue;
                            }
                            Login::Fail => {
                                let _ = write_auth(&mut writer, "fail").await;
                                break;
                            }
                        }
                    }
                    let Some(topic) = subscription(&text) else { continue };
                    let retained = hub.retained_for(&topic);
                    subscriptions.insert(topic);
                    if retained.is_empty() {
                        continue;
                    }
                    Value::Array(retained)
                }
                Some(Ok(Frame::Ping(data))) => {
                    if write_frame(&mut writer, 0xA, &data).await.is_err() {
                        break;
                    }
                    continue;
                }
                Some(Ok(Frame::Other)) => continue,
                Some(Ok(Frame::Close) | Err(_)) | None => break,
            },
            event = events.recv(), if allowed => match event {
                Ok(event) => {
                    let (topic, data) = &*event;
                    if !subscriptions.iter().any(|f| topic_matches(f, topic)) {
                        continue;
                    }
                    json!([{"topic": topic, "data": data}])
                }
                Err(broadcast::error::RecvError::Lagged(lost)) => {
                    debug!("comms: el editor no da abasto, {lost} eventos perdidos");
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            _ = heartbeat.tick(), if allowed => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
                json!([{"topic": "hb", "data": now.as_millis() as u64}])
            }
        };
        if write_frame(&mut writer, 0x1, outgoing.to_string().as_bytes())
            .await
            .is_err()
        {
            break;
        }
    }
    let _ = write_frame(&mut writer, 0x8, &[]).await;
    reading.abort();
}

/// Lo que significa un mensaje cuando la API tiene usuarios.
enum Login {
    /// No es un `auth`, y ya había entrado.
    NotAsked,
    /// No es un objeto JSON.
    Ignore,
    Ok(Session),
    Fail,
}

/// Comprueba el `{"auth": token}` de un mensaje. Quien ya había entrado puede
/// mandar otro para cambiar de sesión; quien no, no puede mandar otra cosa.
fn login(auth: &AdminAuth, text: &str, allowed: bool) -> Login {
    let Ok(Value::Object(message)) = serde_json::from_str(text) else {
        return Login::Ignore;
    };
    match message.get("auth") {
        None if allowed => Login::NotAsked,
        None => Login::Fail,
        Some(token) => token
            .as_str()
            .and_then(|token| auth.session(token))
            .filter(|session| session.can("status.read"))
            .map_or(Login::Fail, Login::Ok),
    }
}

/// Espera a que haya que cortar: la sesión se ha acabado o ha pasado el tiempo
/// para entrar. Sin usuarios, nunca.
async fn session_over(
    needed: bool,
    session: Option<&Session>,
    login_deadline: tokio::time::Instant,
) {
    match session {
        Some(session) => session.ended().await,
        None if needed => tokio::time::sleep_until(login_deadline).await,
        None => std::future::pending().await,
    }
}

async fn write_auth<W: AsyncWriteExt + Unpin>(writer: &mut W, result: &str) -> Result<()> {
    write_frame(writer, 0x1, json!({"auth": result}).to_string().as_bytes()).await
}

/// El tema de un `{"subscribe": tema}`; el resto (`auth`…) se ignora.
fn subscription(text: &str) -> Option<String> {
    let value: Value = serde_json::from_str(text).ok()?;
    value.get("subscribe")?.as_str().map(str::to_string)
}

enum Frame {
    Text(String),
    Ping(Vec<u8>),
    Close,
    Other,
}

/// Lee un mensaje completo del cliente, juntando sus fragmentos.
async fn read_frame<R: AsyncReadExt + Unpin>(reader: &mut R) -> Result<Frame> {
    let mut message = Vec::new();
    let mut first_opcode = None;
    loop {
        let mut head = [0u8; 2];
        reader.read_exact(&mut head).await?;
        let fin = head[0] & 0x80 != 0;
        let opcode = head[0] & 0x0F;
        let masked = head[1] & 0x80 != 0;
        let len = match head[1] & 0x7F {
            126 => u64::from(reader.read_u16().await?),
            127 => reader.read_u64().await?,
            n => u64::from(n),
        };
        if len > MAX_FRAME || message.len() as u64 + len > MAX_FRAME {
            bail!("mensaje demasiado grande");
        }
        let mut mask = [0u8; 4];
        if masked {
            reader.read_exact(&mut mask).await?;
        }
        let mut payload = vec![0u8; len as usize];
        reader.read_exact(&mut payload).await?;
        if masked {
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[i % 4];
            }
        }
        match opcode {
            0x8 => return Ok(Frame::Close),
            0x9 => return Ok(Frame::Ping(payload)),
            0xA => return Ok(Frame::Other),
            0x0 if first_opcode.is_none() => bail!("fragmento de continuación sin principio"),
            0x0 => {}
            _ if first_opcode.is_some() => bail!("mensaje nuevo en mitad de otro fragmentado"),
            _ => first_opcode = Some(opcode),
        }
        message.extend_from_slice(&payload);
        if fin {
            return Ok(match first_opcode {
                Some(0x1) => Frame::Text(String::from_utf8_lossy(&message).into_owned()),
                _ => Frame::Other,
            });
        }
    }
}

/// Escribe un mensaje del servidor (sin máscara, en un solo fragmento).
async fn write_frame<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    opcode: u8,
    payload: &[u8],
) -> Result<()> {
    let mut frame = Vec::with_capacity(payload.len() + 10);
    frame.push(0x80 | opcode);
    match payload.len() {
        n if n < 126 => frame.push(n as u8),
        n if n <= usize::from(u16::MAX) => {
            frame.push(126);
            frame.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            frame.push(127);
            frame.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(payload);
    writer.write_all(&frame).await?;
    writer.flush().await?;
    Ok(())
}

/// SHA-1 (RFC 3174), solo para la clave del saludo de WebSocket (RFC 6455).
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        for (hi, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *hi = hi.wrapping_add(v);
        }
    }
    let mut out = [0u8; 20];
    for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        chunk.copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websocket_accept_key() {
        // El ejemplo de la RFC 6455, sección 1.3.
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn sha1_vectors() {
        let hex = |d: [u8; 20]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(
            hex(sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(hex(sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        let long = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        assert_eq!(hex(sha1(long)), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
    }

    #[test]
    fn topic_wildcards() {
        assert!(topic_matches("status/#", "status/abc"));
        assert!(topic_matches(
            "notification/#",
            "notification/runtime-deploy"
        ));
        assert!(topic_matches("debug", "debug"));
        assert!(!topic_matches("debug", "debug/x"));
        assert!(topic_matches("a/+/c", "a/b/c"));
        assert!(!topic_matches("a/+/c", "a/b/d"));
        assert!(!topic_matches("status/#", "debug"));
    }
}
