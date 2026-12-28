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

use anyhow::Result;
use hyper::upgrade::Upgraded;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use tracing::debug;

use super::auth::{AdminAuth, Session};
use crate::ws::{Frame, read_frame, write_frame};

/// Cada cuánto se manda el latido (`hb`) para que el editor sepa que seguimos.
const HEARTBEAT: Duration = Duration::from_secs(15);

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

#[cfg(test)]
mod tests {
    use super::*;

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
