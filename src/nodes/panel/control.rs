//! Lo común a los widgets que mandan (`ui-button`, `ui-switch`, `ui-slider`,
//! los de `choices`, `inputs` y `form`): cómo llega una orden del navegador al flujo.
//!
//! Una orden vale [`ORDER_TIMEOUT`]. Si no se puede entregar en ese tiempo se
//! descarta y quien la dio se entera: nunca sale tarde.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Result, bail};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, timeout_at};
use tracing::{info, warn};

use super::layout::text;
use super::store::Store;
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::NodeContext;
use crate::value::TypedValue;
use crate::variant;
use crate::variant::{Object, Variant};

/// Lo que puede tardar una orden en llegar al flujo.
pub const ORDER_TIMEOUT: Duration = Duration::from_secs(2);
/// Órdenes que esperan a un widget, como mucho.
const MAX_QUEUED: usize = 32;
/// Lo que se apunta en el registro del valor de una orden, como mucho.
const MAX_LOGGED: usize = 200;

/// Una orden que ha llegado de un navegador.
pub struct Order {
    /// Lo que manda la página; cada widget lo comprueba.
    pub args: Value,
    /// Quién la da, para el registro.
    pub from: String,
    /// Lo que va en `msg._client`; `null` si el panel no lo incluye.
    pub client: Variant,
    pub expires: Instant,
    /// El resultado, o por qué no ha salido.
    pub done: oneshot::Sender<Result<(), String>>,
}

/// Los widgets de un despliegue que aceptan órdenes, por id.
#[derive(Default)]
pub struct Controls(Mutex<HashMap<String, mpsc::Sender<Order>>>);

impl Controls {
    pub fn of(ctx: &NodeContext) -> Arc<Controls> {
        ctx.shared("panel:controls", Controls::default)
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, mpsc::Sender<Order>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Deja la orden en su widget; si no puede ser, dice por qué.
    pub fn give(&self, id: &str, order: Order) -> Result<(), String> {
        let sender = self.lock().get(id).cloned();
        match sender {
            Some(sender) => sender
                .try_send(order)
                .map_err(|_| "hay demasiadas órdenes en espera".to_string()),
            None => Err("este widget no acepta órdenes".to_string()),
        }
    }
}

/// Lo que hace una orden, ya comprobada.
pub struct Command {
    pub payload: Variant,
    /// `msg._event`, si lo lleva.
    pub event: Option<Variant>,
    /// Lo que enseñará el widget; `None` si no cambia por mandar.
    pub state: Option<Value>,
}

/// Un widget que manda.
pub trait Control: Send + Sync + 'static {
    fn common(&self) -> &Common;

    /// Comprueba lo que manda la página y dice qué hacer. No puede fiarse de
    /// nada: quien llega al WebSocket puede escribir lo que quiera.
    fn command(&self, args: &Value, ctx: &NodeContext) -> Result<Command>;

    /// El estado del nodo en el editor cuando enseña `state`.
    fn status(&self, _state: &Value) -> Option<Variant> {
        None
    }

    /// Lo que se apunta en el registro de lo que se ha mandado: todo, salvo lo
    /// que se escribe en un campo de contraseña.
    fn logged(&self, payload: &Variant) -> String {
        payload.to_json().to_string()
    }

    /// Si `msg.topic` sale del último mensaje que ha llegado, y no del que se
    /// manda.
    fn topic_from_last(&self) -> bool {
        false
    }
}

/// Lo que tienen todos los que mandan.
pub struct Common {
    pub store: Arc<Store>,
    topic: Option<TypedValue>,
    /// El último mensaje, sin su payload: como en Dashboard 2, lo que se manda
    /// lleva sus demás propiedades.
    last: Mutex<Object>,
}

impl Common {
    pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Common> {
        super::check_place(cfg)?;
        let topic = match (text(cfg, "topic"), text(cfg, "topicType")) {
            ("", "") => None,
            (topic, "") => Some(TypedValue::parse(&json!(topic), "str")?),
            (topic, kind) => Some(TypedValue::parse(&json!(topic), kind)?),
        };
        Ok(Common {
            store: store.clone(),
            topic,
            last: Mutex::default(),
        })
    }

    pub fn set_topic(&self, msg: &mut Msg, ctx: &NodeContext) -> Result<()> {
        self.set_topic_from(msg, None, ctx)
    }

    /// Igual, pero si el tema es una propiedad de un mensaje, la de `source`.
    fn set_topic_from(&self, msg: &mut Msg, source: Option<&Msg>, ctx: &NodeContext) -> Result<()> {
        if let Some(topic) = &self.topic {
            let topic = match topic.eval(source.unwrap_or(msg), ctx.scopes())? {
                Variant::Null => Variant::from(""),
                topic => topic,
            };
            msg.set("topic", topic)?;
        }
        Ok(())
    }

    /// Guarda las propiedades de `msg` para la próxima orden.
    pub fn remember(&self, msg: &Msg) {
        let mut last = msg.as_object().clone();
        for own in ["_msgid", "_client", "payload"] {
            last.shift_remove(own);
        }
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = last;
    }

    /// Cambia lo que enseña el widget, y su estado en el editor.
    pub async fn show(&self, control: &impl Control, state: Value, ctx: &NodeContext) {
        let status = control.status(&state);
        self.store.set(ctx.id(), "value", state);
        if let Some(status) = status {
            ctx.status(status).await;
        }
    }
}

/// Atiende las órdenes de un widget hasta que se para el despliegue.
pub fn serve(control: Arc<impl Control>, ctx: &NodeContext) {
    let (sender, mut orders) = mpsc::channel(MAX_QUEUED);
    Controls::of(ctx)
        .lock()
        .insert(ctx.id().to_string(), sender);
    let own = ctx.clone();
    ctx.spawn(async move {
        while let Some(order) = orders.recv().await {
            let result = carry_out(&*control, &order, &own).await;
            if let Err(reason) = &result {
                warn!(
                    "panel: {} no ha podido mandar en «{}»: {reason}",
                    order.from,
                    own.label()
                );
            }
            // Si quien la dio ya se ha ido, no hay a quién decírselo.
            let _ = order.done.send(result);
        }
    });
}

async fn carry_out(control: &impl Control, order: &Order, ctx: &NodeContext) -> Result<(), String> {
    if Instant::now() >= order.expires {
        return Err("ha llegado tarde".into());
    }
    let common = control.common();
    let command = control
        .command(&order.args, ctx)
        .map_err(|e| format!("{e:#}"))?;
    let last = || {
        let last = common.last.lock().unwrap_or_else(|e| e.into_inner());
        Msg::from_object(last.clone())
    };
    let mut msg = match &command.event {
        // Un botón no guarda nada del mensaje anterior.
        Some(event) => {
            let mut msg = Msg::new();
            msg.set("_event", event.clone())
                .map_err(|e| e.to_string())?;
            msg
        }
        None => last(),
    };
    let topic_source = control.topic_from_last().then(last);
    let fill = |msg: &mut Msg| -> Result<()> {
        msg.set("payload", command.payload.clone())?;
        if order.client != Variant::Null {
            msg.set("_client", order.client.clone())?;
        }
        common.set_topic_from(msg, topic_source.as_ref(), ctx)
    };
    fill(&mut msg).map_err(|e| format!("{e:#}"))?;
    let mut value = control.logged(&command.payload);
    if let Some((end, _)) = value.char_indices().nth(MAX_LOGGED) {
        value.truncate(end);
        value.push('…');
    }

    // El estado cambia antes de enviar: si el flujo contesta enseguida con otro
    // valor, ese tiene que quedar encima.
    let undo = command.state.map(|state| {
        let before = common.store.get(ctx.id(), "value");
        let version = common.store.set(ctx.id(), "value", state.clone());
        (before, version, state)
    });
    if timeout_at(order.expires, ctx.send(msg.clone()))
        .await
        .is_err()
    {
        if let Some((before, version, _)) = undo {
            common.store.restore(ctx.id(), "value", before, version);
        }
        return Err("el flujo está saturado y no se sabe si le ha llegado".into());
    }
    info!("panel: {} manda {value} en «{}»", order.from, ctx.label());
    if let Some((_, _, state)) = undo {
        common.remember(&msg);
        if let Some(status) = control.status(&state) {
            ctx.status(status).await;
        }
    }
    Ok(())
}

/// Lo que todos los widgets hacen con un mensaje que llega: quitar lo que es de
/// una petición HTTP y atender a `msg.enabled` y `msg.visible`.
pub fn receive(msg: &mut Msg, store: &Store, ctx: &NodeContext) {
    msg.remove("req");
    msg.remove("res");
    for key in ["enabled", "visible"] {
        if let Some(value) = msg.get(key) {
            store.set(ctx.id(), key, Value::Bool(is_on(value)));
        }
    }
    if msg.get("ui_update").is_some() {
        tell(ctx, "msg.ui_update no está soportado todavía");
    }
}

/// `false`, 0, nada y el texto «false» apagan; lo demás enciende.
fn is_on(value: &Variant) -> bool {
    match value {
        Variant::Bool(value) => *value,
        Variant::Null => false,
        Variant::String(text) => !text.is_empty() && text != "false",
        Variant::Number(n) => n.as_f64() != Some(0.0),
        _ => true,
    }
}

/// Un aviso, como `node.warn()`: al registro y a la barra de depuración, sin
/// pasar por los `catch`.
pub fn tell(ctx: &NodeContext, text: &str) {
    warn!("[{}] {text}", ctx.label());
    ctx.publish(
        "debug",
        || variant!({"id": ctx.id(), "name": ctx.name(), "level": 30, "msg": text}),
    );
}

/// Un valor de los que manda un widget: todos los tipos menos los que salen de
/// un mensaje, que aquí no hay.
pub fn sendable(cfg: &NodeConfig, name: &str, default: Value) -> Result<TypedValue> {
    let kind = text(cfg, &format!("{name}Type"));
    let raw = cfg.props.get(name).unwrap_or(&default);
    let kind = match (kind, raw) {
        ("", Value::Bool(_)) => "bool",
        ("", Value::Number(_)) => "num",
        ("", _) => "str",
        ("msg", _) => bail!("«{name}» no puede salir de un mensaje"),
        ("navigate" | "popup" | "modal", _) => {
            bail!("«{name}»: abrir páginas o diálogos no está soportado todavía")
        }
        (kind, _) => kind,
    };
    TypedValue::parse(raw, kind)
}
