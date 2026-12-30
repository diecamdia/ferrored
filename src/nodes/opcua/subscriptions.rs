//! Las suscripciones de un `OpcUa-Client`: qué ha pedido vigilar el flujo,
//! que se recuerda aquí y no solo en el servidor. En cada sesión nueva se
//! crean otra vez, y también si el servidor las borra; lo que el servidor rechace (un
//! PLC que aún no ha cargado sus variables) se reintenta hasta que lo acepte.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use opcua::client::{MonitoredItem, OnSubscriptionNotification, Session};
use opcua::types::{
    DataValue, MonitoredItemCreateRequest, MonitoringMode, MonitoringParameters, ReadValueId,
    StatusChangeNotification, StatusCode, TimestampsToReturn, Variant as Ua,
};
use tokio::sync::{Notify, mpsc};
use tokio::time::sleep;
use tracing::info;

use super::link::{Statuses, status};
use crate::msg::Msg;
use crate::runtime::NodeContext;
use crate::variant;
use crate::variant::Variant;

/// Elementos vigilados que se crean en cada petición al reponerlos.
const ITEMS_PER_CALL: usize = 500;
/// Espera máxima entre dos intentos de reponer lo que falta.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(15);
/// Cuántos elementos se nombran en un aviso.
const NAMED_ITEMS: usize = 10;

/// Lo que llega de una suscripción, con el identificador que le dimos al
/// elemento vigilado: un valor nuevo o los campos de un evento.
pub enum Notification {
    Data(u32, DataValue),
    Event(u32, Vec<Ua>),
}

/// Qué mensaje sale por cada aviso de un elemento vigilado.
#[derive(Clone)]
pub enum Delivery {
    /// Una copia de este mensaje con el valor, como en `read`.
    Value(Msg),
    /// `{topic, payload}` con el DataValue entero: `subscribe` con
    /// `msg.topic = "multiple"`.
    DataValue(String),
    /// Un mensaje con estos campos del evento.
    Event(Vec<String>),
}

/// Pasa lo que llega de la suscripción a la tarea que envía los mensajes.
struct Notifier {
    changes: mpsc::UnboundedSender<Notification>,
    doubt: Arc<Doubt>,
}

impl OnSubscriptionNotification for Notifier {
    fn on_subscription_status_change(&mut self, notification: StatusChangeNotification) {
        // El servidor la ha borrado (por ejemplo, porque ha caducado).
        if notification.status.is_bad() {
            self.doubt.raise();
        }
    }

    fn on_data_value(&mut self, dv: DataValue, item: &MonitoredItem) {
        // Hay servidores que aceptan vigilar una variable que no existe (o que
        // deja de existir) y lo dicen así, pero no avisan cuando aparece.
        if dv.status == Some(StatusCode::BadNodeIdUnknown) {
            self.doubt
                .absent
                .lock()
                .unwrap()
                .insert(item.client_handle());
            self.doubt.notify.notify_one();
        }
        let _ = self
            .changes
            .send(Notification::Data(item.client_handle(), dv));
    }

    fn on_event(&mut self, fields: Option<Vec<Ua>>, item: &MonitoredItem) {
        let fields = fields.unwrap_or_default();
        let _ = self
            .changes
            .send(Notification::Event(item.client_handle(), fields));
    }
}

/// Lo que hay que comprobar en el servidor.
#[derive(Default)]
struct Doubt {
    /// Que conserva la suscripción.
    raised: AtomicBool,
    /// Que existen las variables de estos elementos.
    absent: Mutex<HashSet<u32>>,
    notify: Notify,
}

impl Doubt {
    fn raise(&self) {
        self.raised.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }
}

pub struct Subscriptions {
    state: tokio::sync::Mutex<State>,
    /// Por cada elemento vigilado, qué hay que enviar cuando avise.
    deliveries: Mutex<HashMap<u32, Delivery>>,
    changes: mpsc::UnboundedSender<Notification>,
    doubt: Arc<Doubt>,
}

#[derive(Default)]
struct State {
    /// La suscripción del nodo, una para todo lo que vigila.
    current: Option<Subscription>,
    last_handle: u32,
}

struct Subscription {
    /// Su id en el servidor; `None` si hay que crearla otra vez.
    id: Option<u32>,
    publishing: Duration,
    /// Por NodeId.
    items: HashMap<String, Watched>,
    /// Una petición para crear elementos se quedó a medias: no se sabe qué
    /// hay en el servidor, así que se empieza con una suscripción nueva.
    uncertain: bool,
}

struct Watched {
    request: MonitoredItemCreateRequest,
    /// Su id en el servidor; `None` si falta por crear.
    id: Option<u32>,
    /// El servidor lo aceptó sin que existiera la variable: antes de crearlo
    /// otra vez se mira si ya está.
    absent: bool,
}

impl Watched {
    fn handle(&self) -> u32 {
        self.request.requested_parameters.client_handle
    }
}

impl Subscriptions {
    pub fn new(changes: mpsc::UnboundedSender<Notification>) -> Self {
        Subscriptions {
            state: Default::default(),
            deliveries: Default::default(),
            changes,
            doubt: Default::default(),
        }
    }

    pub fn delivery(&self, handle: u32) -> Option<Delivery> {
        self.deliveries.lock().unwrap().get(&handle).cloned()
    }

    /// Pide que se compruebe que el servidor conserva la suscripción.
    pub fn check(&self) {
        self.doubt.raise();
    }

    /// Se asegura de que haya suscripción. Si es la primera vez, la crea y
    /// devuelve su id.
    pub async fn ensure(&self, session: &Session, publishing_ms: f64) -> Result<Option<u32>> {
        let mut state = self.state.lock().await;
        if state.current.is_some() {
            // Lo que siga faltando ya lo reintenta y lo cuenta `keep`.
            self.restore(session, &mut state).await?;
            return Ok(None);
        }
        let publishing = Duration::try_from_secs_f64(publishing_ms / 1000.0)
            .unwrap_or(Duration::from_millis(100));
        let id = self.create(session, publishing).await?;
        state.current = Some(Subscription {
            id: Some(id),
            publishing,
            items: HashMap::new(),
            uncertain: false,
        });
        Ok(Some(id))
    }

    async fn create(&self, session: &Session, publishing: Duration) -> Result<u32> {
        let notifier = Notifier {
            changes: self.changes.clone(),
            doubt: self.doubt.clone(),
        };
        session
            .create_subscription(publishing, 60, 10, 0, 0, true, notifier)
            .await
            .map_err(|e| anyhow!("no se pudo crear la suscripción: {e}"))
    }

    /// Vigila un nodo en la suscripción (que ya tiene que existir). Si ya se
    /// vigilaba con esa clave, no hace nada.
    pub async fn watch(
        &self,
        session: &Session,
        key: String,
        item: ReadValueId,
        mut parameters: MonitoringParameters,
        delivery: Delivery,
    ) -> Result<()> {
        let mut state = self.state.lock().await;
        let handle = state.last_handle + 1;
        let subscription = state
            .current
            .as_mut()
            .context("no hay ninguna suscripción")?;
        if subscription.items.contains_key(&key) {
            return Ok(());
        }
        let id = subscription.id.context("no hay ninguna suscripción")?;
        parameters.client_handle = handle;
        let request = MonitoredItemCreateRequest::new(item, MonitoringMode::Reporting, parameters);
        // Se apunta antes de crearlo: el primer valor puede llegar enseguida.
        self.deliveries.lock().unwrap().insert(handle, delivery);
        subscription.uncertain = true;
        let created = session
            .create_monitored_items(id, TimestampsToReturn::Both, vec![request.clone()])
            .await;
        let created = match created {
            Ok(items) => {
                subscription.uncertain = false;
                items
                    .into_iter()
                    .next()
                    .context("respuesta vacía")
                    .and_then(|item| {
                        let result = item.result;
                        if result.status_code.is_bad() {
                            bail!("no se pudo suscribir a {key}: {}", result.status_code);
                        }
                        Ok(result.monitored_item_id)
                    })
            }
            Err(e) => {
                self.check();
                Err(anyhow!("no se pudo suscribir a {key}: {e}"))
            }
        };
        match created {
            Ok(id) => {
                let item = Watched {
                    request,
                    id: Some(id),
                    absent: false,
                };
                subscription.items.insert(key, item);
                state.last_handle = handle;
                Ok(())
            }
            Err(e) => {
                self.deliveries.lock().unwrap().remove(&handle);
                // No se reutiliza: podría llegar todavía algo con él.
                state.last_handle = handle;
                Err(e)
            }
        }
    }

    pub async fn unwatch(&self, session: &Session, key: &str) -> Result<()> {
        let mut state = self.state.lock().await;
        let subscription = state
            .current
            .as_mut()
            .context("no hay ninguna suscripción")?;
        let item = subscription
            .items
            .remove(key)
            .with_context(|| format!("{key} no está suscrito"))?;
        self.deliveries.lock().unwrap().remove(&item.handle());
        if let (Some(id), Some(item)) = (subscription.id, item.id) {
            session
                .delete_monitored_items(id, &[item])
                .await
                .map_err(|e| anyhow!("no se pudo anular la suscripción a {key}: {e}"))?;
        }
        Ok(())
    }

    pub async fn delete(&self, session: &Session) -> Result<()> {
        let mut state = self.state.lock().await;
        let subscription = state.current.take().context("no hay ninguna suscripción")?;
        self.deliveries.lock().unwrap().clear();
        if let Some(id) = subscription.id {
            session
                .delete_subscription(id)
                .await
                .map_err(|e| anyhow!("no se pudo borrar la suscripción: {e}"))?;
        }
        Ok(())
    }

    /// Olvida lo que se vigilaba, sin decírselo al servidor.
    pub async fn clear(&self) {
        self.state.lock().await.current = None;
        self.deliveries.lock().unwrap().clear();
    }

    /// Repone lo que falte en el servidor. Devuelve lo que ha rechazado.
    async fn restore(
        &self,
        session: &Session,
        state: &mut State,
    ) -> Result<Vec<(String, StatusCode)>> {
        let doubt = self.doubt.raised.swap(false, Ordering::SeqCst);
        let result = self.restore_current(session, state, doubt).await;
        if result.is_err() {
            self.doubt.raised.store(true, Ordering::SeqCst);
        }
        result
    }

    async fn restore_current(
        &self,
        session: &Session,
        state: &mut State,
        doubt: bool,
    ) -> Result<Vec<(String, StatusCode)>> {
        let Some(subscription) = state.current.as_mut() else {
            return Ok(Vec::new());
        };
        // Si la sesión es otra, no la conoce.
        let known = subscription
            .id
            .filter(|id| session.subscription_state().lock().subscription_exists(*id));
        if doubt || subscription.uncertain || known.is_none() {
            let alive = match known {
                // Activarla no cambia nada, pero falla si ya no está.
                Some(id) if !subscription.uncertain => session
                    .set_publishing_mode(&[id], true)
                    .await
                    .is_ok_and(|r| r.first().is_some_and(|code| code.is_good())),
                _ => false,
            };
            if !alive {
                if let Some(id) = known {
                    // Por si el servidor aún la tiene; si no, da igual.
                    let _ = session.delete_subscriptions(&[id]).await;
                }
                subscription.id = None;
                for item in subscription.items.values_mut() {
                    item.id = None;
                }
                subscription.id = Some(self.create(session, subscription.publishing).await?);
                subscription.uncertain = false;
            }
        }
        let id = subscription.id.context("no hay ninguna suscripción")?;
        let absent = std::mem::take(&mut *self.doubt.absent.lock().unwrap());
        let mut ghosts = Vec::new();
        for item in subscription.items.values_mut() {
            if absent.contains(&item.handle()) {
                ghosts.extend(item.id.take());
                item.absent = true;
            }
        }
        if !ghosts.is_empty() {
            let _ = session.delete_monitored_items(id, &ghosts).await;
        }
        let mut rejected = Vec::new();
        let mut absent: Vec<_> = subscription
            .items
            .iter_mut()
            .filter(|(_, item)| item.id.is_none() && item.absent)
            .collect();
        for chunk in absent.chunks_mut(ITEMS_PER_CALL) {
            let reads: Vec<_> = chunk
                .iter()
                .map(|(_, item)| item.request.item_to_monitor.clone())
                .collect();
            let values = session
                .read(&reads, TimestampsToReturn::Neither, 0.0)
                .await
                .map_err(|e| anyhow!("no se pudieron recuperar las suscripciones: {e}"))?;
            for ((key, item), value) in chunk.iter_mut().zip(values) {
                item.absent = value.status == Some(StatusCode::BadNodeIdUnknown);
                if item.absent {
                    rejected.push((key.to_string(), StatusCode::BadNodeIdUnknown));
                }
            }
        }
        let missing: Vec<_> = subscription
            .items
            .iter()
            .filter(|(_, item)| item.id.is_none() && !item.absent)
            .map(|(key, item)| (key.clone(), item.request.clone()))
            .collect();
        for chunk in missing.chunks(ITEMS_PER_CALL) {
            let requests = chunk.iter().map(|(_, request)| request.clone()).collect();
            subscription.uncertain = true;
            let created = session
                .create_monitored_items(id, TimestampsToReturn::Both, requests)
                .await
                .map_err(|e| anyhow!("no se pudieron recuperar las suscripciones: {e}"))?;
            subscription.uncertain = false;
            let mut created = created.into_iter();
            for (key, _) in chunk {
                match created.next().map(|c| c.result) {
                    Some(result) if !result.status_code.is_bad() => {
                        if let Some(item) = subscription.items.get_mut(key) {
                            item.id = Some(result.monitored_item_id);
                        }
                    }
                    result => {
                        let code = result.map_or(StatusCode::BadUnexpectedError, |r| r.status_code);
                        rejected.push((key.clone(), code));
                    }
                }
            }
        }
        Ok(rejected)
    }

    /// Con la conexión recién abierta, repone lo que falte, y luego otra vez
    /// cada vez que haya dudas. Si algo no se puede reponer avisa una vez, por
    /// la salida de errores y a los `catch`, y lo sigue intentando.
    pub async fn keep(
        &self,
        session: &Session,
        ctx: &NodeContext,
        url: &str,
        statuses: &Statuses,
    ) -> Infallible {
        loop {
            let mut delay = Duration::from_secs(1);
            let mut reported = false;
            loop {
                let (problem, missing) = {
                    let mut state = self.state.lock().await;
                    match self.restore(session, &mut state).await {
                        Ok(rejected) if rejected.is_empty() => break,
                        Ok(rejected) => (describe(&rejected), rejected.len()),
                        Err(e) => {
                            let items = state.current.as_ref().map_or(0, |s| s.items.len());
                            (format!("{e:#}"), items)
                        }
                    }
                };
                let plural = if missing == 1 { "" } else { "s" };
                let text = format!("connected ({missing} subscription{plural} pending)");
                let _ = statuses.send(status("yellow", "dot", &text));
                if !reported {
                    reported = true;
                    let error = variant!({"error": problem.as_str(), "endpoint": url, "status": "connected"});
                    if let Variant::Object(map) = error {
                        let msg = Msg::from_object(map);
                        ctx.send_to(1, msg.clone()).await;
                        ctx.error(&problem, Some(msg)).await;
                    }
                }
                sleep(delay).await;
                delay = (delay * 2).min(MAX_RETRY_DELAY);
            }
            if reported {
                info!("[{}] suscripciones OPC UA recuperadas", ctx.label());
                let _ = statuses.send(status("green", "dot", "connected"));
            }
            // Un respiro, por si el servidor se contradice y da siempre dudas.
            sleep(Duration::from_secs(1)).await;
            self.doubt.notify.notified().await;
        }
    }
}

fn describe(rejected: &[(String, StatusCode)]) -> String {
    let mut names: Vec<_> = rejected
        .iter()
        .take(NAMED_ITEMS)
        .map(|(key, code)| format!("{key} ({code})"))
        .collect();
    if rejected.len() > NAMED_ITEMS {
        names.push(format!("y {} más", rejected.len() - NAMED_ITEMS));
    }
    format!(
        "no se pudo recuperar la suscripción a {}; se sigue intentando",
        names.join(", ")
    )
}
