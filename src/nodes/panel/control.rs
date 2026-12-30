//! Lo común a los widgets que mandan (`ui-button`, `ui-switch`, `ui-slider`,
//! los de `choices`, `inputs`, `form` y `table`): cómo llega una orden del navegador al flujo.
//!
//! Una orden vale [`ORDER_TIMEOUT`]. Si no se puede entregar en ese tiempo se
//! descarta y quien la dio se entera: nunca sale tarde.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Result, bail};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, timeout_at};
use tracing::{info, warn};

use super::layout::text;
use super::live::{Live, Widget};
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::NodeContext;
use crate::value::TypedValue;
use crate::variant::Variant;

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
    /// El resto del mensaje; `None` si son las propiedades del último.
    pub msg: Option<Msg>,
    /// Lo que enseñará el widget; `None` si no cambia por mandar.
    pub state: Option<Value>,
}

/// Un widget que manda.
pub trait Control: Widget {
    /// Comprueba lo que manda la página y dice qué hacer. No puede fiarse de
    /// nada: quien llega al WebSocket puede escribir lo que quiera.
    fn command(&self, args: &Value, ctx: &NodeContext) -> Result<Command>;

    /// El estado del nodo en el editor cuando enseña `state`.
    fn status(&self, _state: &Value) -> Option<Variant> {
        None
    }

    /// Lo que se apunta en el registro de lo que se ha mandado: todo, salvo lo
    /// que se escribe en un campo de contraseña. La página dice en
    /// `args.secret` qué lo era en su pantalla, por si acaba de dejar de serlo.
    fn logged(&self, payload: &Variant, _args: &Value) -> String {
        payload.to_json().to_string()
    }

    /// Si `msg.topic` sale del último mensaje que ha llegado, y no del que se
    /// manda.
    fn topic_from_last(&self) -> bool {
        false
    }
}

impl<T: Control> Live<T> {
    /// Cambia lo que enseña el widget, y su estado en el editor.
    pub async fn show(&self, state: Value, ctx: &NodeContext) {
        let status = self.now().status(&state);
        self.store.set(ctx.id(), "value", state);
        if let Some(status) = status {
            ctx.status(status).await;
        }
    }
}

/// Pone en marcha un widget y atiende sus órdenes hasta que se para el
/// despliegue.
pub fn serve(live: &Arc<Live<impl Control>>, ctx: &NodeContext) {
    live.start(ctx);
    let live = live.clone();
    let (sender, mut orders) = mpsc::channel(MAX_QUEUED);
    Controls::of(ctx)
        .lock()
        .insert(ctx.id().to_string(), sender);
    let own = ctx.clone();
    ctx.spawn(async move {
        while let Some(order) = orders.recv().await {
            let result = carry_out(&live, &order, &own).await;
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

async fn carry_out(
    live: &Live<impl Control>,
    order: &Order,
    ctx: &NodeContext,
) -> Result<(), String> {
    if Instant::now() >= order.expires {
        return Err("ha llegado tarde".into());
    }
    // La misma para toda la orden, aunque `msg.ui_update` la cambie a medias.
    let control = live.now();
    let command = control
        .command(&order.args, ctx)
        .map_err(|e| format!("{e:#}"))?;
    let mut msg = command.msg.unwrap_or_else(|| live.last());
    let topic_source = control.topic_from_last().then(|| live.last());
    let fill = |msg: &mut Msg| -> Result<()> {
        msg.set("payload", command.payload.clone())?;
        if order.client != Variant::Null {
            msg.set("_client", order.client.clone())?;
        }
        live.set_topic_from(msg, topic_source.as_ref(), ctx)
    };
    fill(&mut msg).map_err(|e| format!("{e:#}"))?;
    let mut value = control.logged(&command.payload, &order.args);
    if let Some((end, _)) = value.char_indices().nth(MAX_LOGGED) {
        value.truncate(end);
        value.push('…');
    }

    // El estado cambia antes de enviar: si el flujo contesta enseguida con otro
    // valor, ese tiene que quedar encima.
    let undo = command.state.map(|state| {
        let before = live.store.get(ctx.id(), "value");
        let version = live.store.set(ctx.id(), "value", state.clone());
        (before, version, state)
    });
    if timeout_at(order.expires, ctx.send(msg.clone()))
        .await
        .is_err()
    {
        if let Some((before, version, _)) = undo {
            live.store.restore(ctx.id(), "value", before, version);
        }
        return Err("el flujo está saturado y no se sabe si le ha llegado".into());
    }
    info!("panel: {} manda {value} en «{}»", order.from, ctx.label());
    if let Some((_, _, state)) = undo {
        live.remember(&msg);
        if let Some(status) = control.status(&state) {
            ctx.status(status).await;
        }
    }
    Ok(())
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
            bail!("«{name}»: páginas y ventanas solo las abre un botón, al pulsarlo")
        }
        (kind, _) => kind,
    };
    TypedValue::parse(raw, kind)
}
