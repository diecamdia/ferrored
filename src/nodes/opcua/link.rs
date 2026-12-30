//! La conexión de un `OpcUa-Client`, siempre vigilada: la abre, nota cuándo
//! se pierde (también si nadie la cierra), abre otra y dice en el estado del
//! nodo cómo está de verdad.
//!
//! La biblioteca sabe reconectar por su cuenta, pero no se usa: no da por
//! muerta una conexión muda, y al recuperar la misma sesión el servidor puede
//! mandar los primeros cambios a la conexión vieja, donde se pierden. Tras un
//! corte se empieza siempre con una sesión nueva.

use std::convert::Infallible;
use std::future::pending;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use opcua::client::transport::{Connector, TransportPollResult};
use opcua::client::{
    Session, SessionActivity, SessionEventLoop, SessionPollResult, SubscriptionActivity,
};
use opcua::types::StatusCode;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep, sleep_until};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use super::endpoint::{ClientOptions, Endpoint};
use super::subscriptions::Subscriptions;
use crate::runtime::NodeContext;
use crate::variant;
use crate::variant::Variant;

/// Sin recibir nada en este tiempo, la conexión se da por muerta. El cliente
/// pregunta por el estado del servidor cada `endpoint::KEEP_ALIVE`, así que
/// en una conexión sana siempre llega algo mucho antes.
const SILENCE_LIMIT: Duration = Duration::from_secs(20);
/// Lo que tiene el servidor para abrir la sesión.
const CONNECT_LIMIT: Duration = Duration::from_secs(20);
/// Espera máxima entre dos intentos de conectar.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(15);

/// Cómo está la conexión.
#[derive(Clone)]
pub enum Link {
    /// Cerrada: no se ha abierto o lo ha pedido el flujo.
    Closed,
    /// Abriéndose por primera vez.
    Starting,
    Up(Arc<Session>),
    /// Se ha perdido y se está recuperando.
    Down,
}

impl Link {
    pub fn session(&self) -> Option<Arc<Session>> {
        match self {
            Link::Up(session) => Some(session.clone()),
            _ => None,
        }
    }
}

/// Lo que hace falta para mantener la conexión de un nodo.
pub struct Keeper {
    pub endpoint: Arc<Endpoint>,
    pub options: Arc<ClientOptions>,
    pub link: Arc<watch::Sender<Link>>,
    pub subscriptions: Arc<Subscriptions>,
    pub ctx: NodeContext,
    /// Se cancela cuando el nodo cierra la conexión o empieza otra.
    pub cancel: CancellationToken,
}

impl Keeper {
    /// Mantiene la conexión hasta que el nodo la cierre.
    pub async fn run(self) {
        // Los estados salen por su cuenta: si el flujo que los recibe se
        // atasca, la conexión tiene que seguir atendida.
        let (statuses, mut rx) = mpsc::unbounded_channel();
        let forward = async {
            while let Some(status) = rx.recv().await {
                self.ctx.status(status).await;
            }
        };
        tokio::select! {
            _ = self.cancel.cancelled() => {}
            _ = async { tokio::join!(self.keep(statuses), forward) } => {}
        }
    }

    async fn keep(&self, statuses: Statuses) {
        let label = self.ctx.label();
        let mut delay = Duration::from_secs(1);
        loop {
            let _ = statuses.send(status("yellow", "ring", "connecting"));
            let problem = match self.endpoint.connect(&self.options).await {
                Ok((session, event_loop)) => {
                    let end = self.drive(&session, event_loop, &statuses).await;
                    if self.link.borrow().session().is_some() {
                        self.set(Link::Down);
                        delay = Duration::from_secs(1);
                    }
                    end
                }
                Err(e) => format!("{e:#}"),
            };
            if matches!(*self.link.borrow(), Link::Closed) {
                return;
            }
            warn!("[{label}] {problem}; reintento en {} s", delay.as_secs());
            let _ = statuses.send(status("red", "ring", "disconnected"));
            sleep(delay).await;
            delay = (delay * 2).min(MAX_RETRY_DELAY);
        }
    }

    /// Abre la sesión y la atiende hasta que se pierde o deja de servir.
    /// Devuelve por qué. Al soltar el bucle de la biblioteca se cierra la
    /// conexión, y lo que estuviera a medias falla en el momento.
    async fn drive<T: Connector + Send + Sync + 'static>(
        &self,
        session: &Arc<Session>,
        event_loop: SessionEventLoop<T>,
        statuses: &Statuses,
    ) -> String {
        let url = &self.endpoint.url;
        let events = event_loop.enter();
        tokio::pin!(events);
        // Mientras hay conexión, quien repone las suscripciones.
        let mut restorer: Option<BoxFuture<'_, Infallible>> = None;
        let mut deadline = Instant::now() + CONNECT_LIMIT;
        loop {
            let restoring = async {
                match restorer.as_mut() {
                    Some(restorer) => restorer.await,
                    None => pending().await,
                }
            };
            // Primero los sucesos: si algo ha llegado, la conexión no está
            // muda; y si se ha perdido, ya no hay nada que reponer.
            let event = tokio::select! {
                biased;
                event = events.next() => event,
                _ = sleep_until(deadline) => return format!("{url} no contesta"),
                never = restoring => match never {},
            };
            match event {
                Some(Ok(SessionPollResult::Transport(TransportPollResult::IncomingMessage)))
                    if restorer.is_some() =>
                {
                    deadline = Instant::now() + SILENCE_LIMIT;
                }
                Some(Ok(SessionPollResult::Reconnected(_))) => {
                    deadline = Instant::now() + SILENCE_LIMIT;
                    // Primero la sesión y luego el estado: quien vea
                    // «connected» ya puede usarla.
                    self.set(Link::Up(session.clone()));
                    let _ = statuses.send(status("green", "dot", "connected"));
                    let keep = self.subscriptions.keep(session, &self.ctx, url, statuses);
                    restorer = Some(Box::pin(keep));
                }
                Some(Ok(SessionPollResult::ConnectionLost(code))) => {
                    return format!("se ha perdido la conexión con {url}: {code}");
                }
                Some(Ok(SessionPollResult::ReconnectFailed(code))) | Some(Err(code)) => {
                    return format!("no hay sesión con {url}: {code}");
                }
                Some(Ok(SessionPollResult::SessionActivity(SessionActivity::KeepAliveFailed(
                    code,
                )))) if session_is_gone(code) => {
                    return format!("{url} ya no reconoce la sesión: {code}");
                }
                Some(Ok(SessionPollResult::Subscription(SubscriptionActivity::PublishFailed(
                    StatusCode::BadNoSubscription | StatusCode::BadSubscriptionIdInvalid,
                )))) => self.subscriptions.check(),
                Some(Ok(_)) => {}
                None => return format!("sesión con {url} terminada"),
            }
        }
    }

    /// Cambia el estado de la conexión, salvo que el nodo ya la haya cerrado.
    fn set(&self, link: Link) {
        self.link.send_if_modified(|current| {
            let ours = !matches!(current, Link::Closed) && !self.cancel.is_cancelled();
            if ours {
                *current = link;
            }
            ours
        });
    }
}

/// Por dónde salen los estados del nodo.
pub type Statuses = mpsc::UnboundedSender<Variant>;

/// Un estado como los de Node-RED.
pub fn status(fill: &str, shape: &str, text: &str) -> Variant {
    variant!({"fill": fill, "shape": shape, "text": text})
}

/// Si, según la respuesta a la pregunta periódica, la sesión ya no sirve
/// aunque la conexión siga abierta. Otros fallos (que el servidor diga que no
/// está en marcha, o que no deje leer su estado) no se arreglan reconectando.
fn session_is_gone(code: StatusCode) -> bool {
    matches!(
        code,
        StatusCode::BadSessionIdInvalid
            | StatusCode::BadSessionClosed
            | StatusCode::BadSessionNotActivated
            | StatusCode::BadSecureChannelIdInvalid
            | StatusCode::BadSecureChannelClosed
            | StatusCode::BadTimeout
    )
}
