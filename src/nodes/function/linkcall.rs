//! `node.linkcall`: llamar a un `link in` desde el código de un `function` y
//! esperar lo que devuelva un `link out` en modo «return».
//!
//! Los destinos y la pila `msg._linkSource` son los de `link call` (ver
//! `nodes/link.rs`). Cada llamada es un futuro que vive dentro del motor de
//! JavaScript, como los temporizadores: si el motor se tira, se van con él, y
//! al irse cada una se borra del registro. Una respuesta tardía o repetida ya
//! no encuentra su llamada y se ignora, como en Node-RED.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use tokio::sync::oneshot;
use tokio::time::{Instant, timeout_at};

use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::nodes::link::{Returns, Targets, callers, lock, push_caller};
use crate::runtime::NodeContext;

/// El mayor tiempo que admite un temporizador de Node.js, en milisegundos.
const MAX_TIMEOUT: f64 = 2_147_483_647.0;

/// El tiempo máximo de una llamada. Como `setTimeout` en Node.js, lo que se
/// sale de su rango o no es un número es 1 ms.
pub(super) fn time_limit(ms: f64) -> Duration {
    let valid = (1.0..=MAX_TIMEOUT).contains(&ms);
    Duration::from_millis(if valid { ms as u64 } else { 1 })
}

/// Las llamadas de un nodo `function`.
pub(super) struct Linker {
    /// El nodo, sin su código: solo hace falta para buscar los destinos.
    cfg: NodeConfig,
    /// Se buscan con la primera llamada: casi ningún `function` llama.
    targets: OnceLock<Targets>,
    waiting: Arc<Waiting>,
}

/// Las llamadas sin respuesta, por id; `None` cuando el nodo está parando. Es
/// lo que ven los `link out`.
struct Waiting(Mutex<Option<HashMap<String, oneshot::Sender<Msg>>>>);

impl Returns for Waiting {
    fn respond(&self, event: &str, msg: Msg) {
        if let Some(answer) = self.remove(event) {
            let _ = answer.send(msg);
        }
    }

    #[cfg(test)]
    fn pending(&self) -> usize {
        lock(&self.0).as_ref().map_or(0, HashMap::len)
    }
}

impl Waiting {
    fn remove(&self, event: &str) -> Option<oneshot::Sender<Msg>> {
        lock(&self.0).as_mut()?.remove(event)
    }
}

/// Una llamada en curso. Al soltarla, acabe como acabe, deja de esperarse.
struct Call {
    event: String,
    waiting: Arc<Waiting>,
}

impl Drop for Call {
    fn drop(&mut self) {
        self.waiting.remove(&self.event);
    }
}

impl Linker {
    pub(super) fn new(cfg: &NodeConfig) -> Self {
        let mut cfg = cfg.clone();
        cfg.props.clear();
        Linker {
            cfg,
            targets: OnceLock::new(),
            waiting: Arc::new(Waiting(Mutex::new(Some(HashMap::new())))),
        }
    }

    /// Llama a `target` y espera la respuesta. El tiempo máximo empieza a
    /// contar ya, antes de que nadie espere el futuro, e incluye lo que el
    /// mensaje tarde en entrar en el destino: así, un flujo que se llama a sí
    /// mismo no se queda bloqueado para siempre.
    pub(super) fn call(
        self: Arc<Self>,
        node: NodeContext,
        target: String,
        msg: Msg,
        limit: Duration,
    ) -> impl Future<Output = Result<Msg>> {
        let deadline = Instant::now() + limit;
        async move {
            let answer = timeout_at(deadline, self.exchange(&node, &target, msg)).await;
            // El texto es el de Node-RED: hay flujos que lo comparan.
            answer.unwrap_or_else(|_| Err(anyhow!("timeout")))
        }
    }

    async fn exchange(&self, node: &NodeContext, wanted: &str, mut msg: Msg) -> Result<Msg> {
        // Como en Node-RED, el id de un nodo que no es un `link in` es un
        // error, aunque haya uno que se llame así.
        let target = self.targets(node).find(wanted, !node.is_running(wanted))?;
        let event = format!(
            "{:012x}{:016x}",
            fastrand::u64(..1 << 48),
            fastrand::u64(..)
        );
        push_caller(&mut msg, node.id(), &event)?;

        let (answer, answered) = oneshot::channel();
        match lock(&self.waiting.0).as_mut() {
            Some(waiting) => waiting.insert(event.clone(), answer),
            None => bail!("el nodo se está parando"),
        };
        let _call = Call {
            event,
            waiting: self.waiting.clone(),
        };
        if !node.deliver(target, msg).await {
            bail!("no se encuentra el nodo link in «{wanted}»");
        }
        match answered.await {
            Ok(msg) => Ok(msg),
            Err(_) => bail!("el nodo se está parando"),
        }
    }

    fn targets(&self, node: &NodeContext) -> &Targets {
        self.targets.get_or_init(|| {
            lock(&callers(node)).insert(node.id().to_string(), self.waiting.clone());
            let mut targets = Targets::of(&self.cfg);
            targets.retain_running(node);
            targets
        })
    }

    /// Da por fallidas las llamadas pendientes y no admite más.
    pub(super) fn close(&self) {
        lock(&self.waiting.0).take();
    }
}

#[cfg(test)]
mod tests {
    //! Que no quede ninguna llamada en el registro. Lo demás se prueba desde
    //! fuera, en `tests/linkcall.rs`.

    use async_trait::async_trait;
    use serde_json::json;
    use tokio::sync::mpsc;

    use super::*;
    use crate::nodes::function::{FunctionSettings, register};
    use crate::{Flow, Node, Registry, Runtime};

    /// Deja a la vista el contexto con el que se ve el registro de llamadas, y
    /// avisa de cada mensaje que le llega.
    struct Probe(mpsc::UnboundedSender<NodeContext>);

    #[async_trait]
    impl Node for Probe {
        async fn on_msg(&mut self, _msg: Msg, ctx: &NodeContext) -> Result<()> {
            let _ = self.0.send(ctx.clone());
            Ok(())
        }
    }

    fn deploy(function: serde_json::Value) -> (Runtime, mpsc::UnboundedReceiver<NodeContext>) {
        let mut flow = json!([
            {"id": "mudo", "type": "link in", "wires": [["entra"]]},
            {"id": "entra", "type": "probe", "wires": []},
            {"id": "eco", "type": "link in", "wires": [["vuelve"]]},
            {"id": "vuelve", "type": "link out", "mode": "return", "wires": []},
            {"id": "sale", "type": "probe", "wires": []},
            {"id": "c", "type": "catch", "scope": null, "wires": [["sale"]]},
            {"id": "fn", "type": "function", "wires": [["sale"]]}
        ]);
        let node = flow[6].as_object_mut().unwrap();
        node.extend(function.as_object().unwrap().clone());

        let (tx, rx) = mpsc::unbounded_channel();
        let mut registry = Registry::with_builtins();
        registry.register("probe", move |_| Ok(Box::new(Probe(tx.clone()))));
        let memory_limit = Some(16 * 1024 * 1024);
        register(&mut registry, FunctionSettings { memory_limit, ..Default::default() });
        let flow = Flow::from_json(&flow.to_string()).unwrap();
        (Runtime::start(&flow, &registry).unwrap(), rx)
    }

    async fn next(rx: &mut mpsc::UnboundedReceiver<NodeContext>) -> NodeContext {
        let wait = tokio::time::timeout(Duration::from_secs(3600), rx.recv());
        wait.await.expect("no llegó nada").unwrap()
    }

    fn pending(ctx: &NodeContext) -> usize {
        lock(&callers(ctx))["fn"].pending()
    }

    #[tokio::test(start_paused = true)]
    async fn finished_calls_leave_the_registry() {
        let (rt, mut rx) = deploy(json!({"func": "
            if (msg.payload === 'eco') { await node.linkcall('eco', msg); return msg; }
            return node.linkcall('mudo', msg, {timeout: 2000});"}));
        rt.send("fn", Msg::with_payload("eco")).await.unwrap();
        assert_eq!(pending(&next(&mut rx).await), 0);

        rt.send("fn", Msg::with_payload("mudo")).await.unwrap();
        assert_eq!(pending(&next(&mut rx).await), 1);
        // El `catch` recibe el error: ha caducado.
        assert_eq!(pending(&next(&mut rx).await), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_engine_forgets_the_calls_of_the_old_one() {
        let (rt, mut rx) = deploy(json!({"func": "
            if (msg.payload === 'llama') { node.linkcall('mudo', msg, {timeout: 1e9}); return; }
            globalThis.a = [];
            for (;;) a.push({n: a.length});"}));
        rt.send("fn", Msg::with_payload("llama")).await.unwrap();
        assert_eq!(pending(&next(&mut rx).await), 1);

        rt.send("fn", Msg::with_payload("llena")).await.unwrap();
        let ctx = next(&mut rx).await;
        // El motor viejo lo suelta la tarea que movía sus temporizadores.
        for _ in 0..1000 {
            if pending(&ctx) == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("la llamada del motor viejo sigue pendiente");
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_leaves_nothing_behind() {
        for finalize in ["", "node.log('adiós');"] {
            let (rt, mut rx) = deploy(json!({"finalize": finalize,
                "func": "return node.linkcall('mudo', msg, {timeout: 1e9});"}));
            rt.send("fn", Msg::with_payload(1)).await.unwrap();
            let ctx = next(&mut rx).await;
            let calls = lock(&callers(&ctx))["fn"].clone();
            assert_eq!(calls.pending(), 1);
            rt.shutdown().await;
            // Ni el registro ni nadie más sujeta lo del despliegue parado.
            drop(ctx);
            for _ in 0..1000 {
                if Arc::strong_count(&calls) == 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            assert_eq!((Arc::strong_count(&calls), calls.pending()), (1, 0));
        }
    }
}
