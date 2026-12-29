//! `ui-notification`: un aviso por encima de la página.
//!
//! No está en ningún grupo: sale en todas las páginas de su panel, o solo en la
//! pantalla que diga `msg._client.socketId`. Cada pantalla que lo cierra manda
//! cómo se ha cerrado, igual que en Dashboard 2.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};
use tracing::warn;

use super::control::{Command, Common, Control, receive, serve, tell};
use super::inputs::{HIDDEN, Mode};
use super::layout::{flag, number, text};
use super::store::Store;
use super::text::{MAX_CHARS, readable};
use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};
use crate::variant::Variant;

const POSITIONS: &[&str] = &[
    "top right",
    "top center",
    "top left",
    "bottom right",
    "bottom center",
    "bottom left",
    "center center",
];
/// Los avisos de los que se recuerda el mensaje, para contestar con él.
const MAX_REMEMBERED: usize = 50;

struct Notice {
    common: Common,
    /// Los últimos avisos: su número y las propiedades de su mensaje.
    sent: Mutex<VecDeque<(u32, Msg)>>,
    dismiss: bool,
    confirm: bool,
    expires: bool,
    /// Lo que se escribe antes de confirmar.
    input: Option<Mode>,
}

struct NoticeNode {
    notice: Arc<Notice>,
    /// Si `msg._client` elige la pantalla (`acceptsClientConfig` del panel).
    scoped: bool,
    /// Lo del último mensaje que traía texto: un `msg.show` vuelve a enseñarlo.
    text: String,
    answer: Msg,
}

/// Los segundos que dura; 0, hasta que se cierre.
fn seconds(cfg: &NodeConfig) -> f64 {
    number(cfg, "displayTime").unwrap_or(0.0).max(0.0)
}

/// Si el panel deja que `msg._client` elija a quién le llegan los mensajes de
/// un tipo de nodo.
fn accepts_client(cfg: &NodeConfig) -> bool {
    let base = cfg.config_node(text(cfg, "ui"));
    let kinds = base.and_then(|base| base.props.get("acceptsClientConfig")?.as_array());
    kinds.is_none_or(|kinds| kinds.iter().any(|kind| *kind == cfg.kind))
}

pub fn build(cfg: &NodeConfig, store: &Arc<Store>) -> Result<Box<dyn Node>> {
    let input = if flag(cfg, "showInput", false) {
        let name = text(cfg, "inputType");
        let mode = Mode::parse(name);
        Some(mode.with_context(|| format!("el tipo «{name}» no está soportado"))?)
    } else {
        None
    };
    if flag(cfg, "raw", false) {
        warn!("[{}] el HTML del aviso se enseña como texto", cfg.label());
    }
    let position = text(cfg, "position");
    if !position.is_empty() && !POSITIONS.contains(&position) {
        warn!(
            "[{}] position «{position}» no está soportado: sale arriba a la derecha",
            cfg.label()
        );
    }
    Ok(Box::new(NoticeNode {
        notice: Arc::new(Notice {
            common: Common::build(cfg, store)?,
            sent: Mutex::default(),
            dismiss: flag(cfg, "allowDismiss", true),
            confirm: flag(cfg, "allowConfirm", false),
            expires: seconds(cfg) > 0.0,
            input,
        }),
        scoped: accepts_client(cfg),
        text: String::new(),
        answer: Msg::new(),
    }))
}

pub fn props(cfg: &NodeConfig) -> Value {
    let position = text(cfg, "position");
    let own = |name: &str, default: &str| match text(cfg, name) {
        "" => default.to_string(),
        text => text.to_string(),
    };
    let input = flag(cfg, "showInput", false).then(|| own("inputType", "text"));
    json!({
        "position": if POSITIONS.contains(&position) { position } else { POSITIONS[0] },
        "color": if flag(cfg, "colorDefault", true) { "" } else { text(cfg, "color") },
        "seconds": seconds(cfg),
        "countdown": flag(cfg, "showCountdown", true),
        "dismiss": flag(cfg, "allowDismiss", true).then(|| own("dismissText", "Cerrar")),
        "confirm": flag(cfg, "allowConfirm", false).then(|| own("confirmText", "Confirmar")),
        "input": input,
        "inputLabel": text(cfg, "inputLabel"),
        "maxLength": MAX_CHARS,
    })
}

impl Notice {
    fn sent(&self) -> MutexGuard<'_, VecDeque<(u32, Msg)>> {
        self.sent.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Lo escrito en el aviso, como lo manda Dashboard 2.
    fn read(&self, mode: Mode, given: &Value) -> Result<Value> {
        if given.is_null() || given == "" {
            return Ok(if mode == Mode::Number {
                Value::Null
            } else {
                json!("")
            });
        }
        if mode == Mode::Number {
            given.as_f64().context("no es un número")?;
        } else {
            mode.check(given.as_str().context("no es un texto")?)?;
        }
        Ok(given.clone())
    }
}

impl Control for Notice {
    fn common(&self) -> &Common {
        &self.common
    }

    fn command(&self, args: &Value, _ctx: &NodeContext) -> Result<Command> {
        let mark = args["mark"].as_u64();
        let msg = self
            .sent()
            .iter()
            .find(|(own, _)| Some(u64::from(*own)) == mark)
            .map(|(_, msg)| msg.clone())
            .context("ese aviso ya no está")?;
        let close = args["close"].as_str().unwrap_or_default();
        let payload = match (close, self.input) {
            // Con un campo, Intro confirma aunque no haya botón.
            ("confirm_clicked", Some(mode)) => self.read(mode, &args["value"])?,
            ("confirm_clicked", None) if self.confirm => json!(close),
            ("dismiss_clicked", _) if self.dismiss => json!(close),
            ("timeout", _) if self.expires => json!(close),
            ("input_msg", _) => json!(close),
            _ => bail!("el aviso no atiende a «{close}»"),
        };
        Ok(Command {
            payload: payload.into(),
            msg: Some(msg),
            state: None,
        })
    }

    fn logged(&self, payload: &Variant) -> String {
        let shown = payload.to_json();
        let ours = ["dismiss_clicked", "timeout", "input_msg"].iter();
        if self.input == Some(Mode::Password) && !ours.clone().any(|name| shown == *name) {
            HIDDEN.into()
        } else {
            shown.to_string()
        }
    }
}

#[async_trait]
impl Node for NoticeNode {
    async fn start(&mut self, ctx: &NodeContext) -> Result<()> {
        serve(self.notice.clone(), ctx);
        Ok(())
    }

    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let store = &self.notice.common.store;
        receive(&mut msg, store, ctx);
        let payload = msg.get("payload");
        let open = match msg.get("show") {
            Some(Variant::Bool(true)) => Some(true),
            _ if payload.is_some() => Some(true),
            Some(Variant::Bool(false)) => Some(false),
            _ => None,
        };
        if let Some(payload) = payload.filter(|payload| !payload.is_null()) {
            let mut answer = msg.as_object().clone();
            for own in ["_msgid", "_client", "payload"] {
                answer.shift_remove(own);
            }
            self.answer = Msg::from_object(answer);
            self.text = readable(payload);
            if let Some((end, _)) = self.text.char_indices().nth(MAX_CHARS) {
                self.text.truncate(end);
                let notice = format!("msg.payload pasa de {MAX_CHARS} caracteres: se corta");
                tell(ctx, &notice);
            }
        }
        if let Some(open) = open {
            let target = |name: &str| {
                msg.get(&format!("_client.{name}"))
                    .filter(|id| !id.is_null())
            };
            let screen = target("socketId")
                .and_then(Variant::as_str)
                .map(str::to_string);
            if self.scoped && screen.is_none() && target("clientId").is_some() {
                tell(ctx, "msg._client.clientId no está soportado: usa socketId");
            } else {
                let body = json!({"open": open, "text": self.text});
                let mut sent = self.notice.sent();
                let mark = store.emit(ctx.id(), screen.filter(|_| self.scoped), body);
                sent.push_back((mark, self.answer.clone()));
                if sent.len() > MAX_REMEMBERED {
                    sent.pop_front();
                }
            }
        }
        // En Dashboard 2 el mensaje también sigue adelante.
        ctx.send(msg).await;
        Ok(())
    }
}
