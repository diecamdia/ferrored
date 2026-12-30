//! Nodos incluidos de serie. Cada módulo expone un `build` que valida la
//! configuración de flows.json y devuelve el nodo listo para arrancar.

mod batch;
mod change;
mod config;
mod cronplus;
mod csv;
mod debug;
mod delay;
#[cfg(feature = "disenador")]
pub mod descriptions;
#[cfg(all(feature = "exec", unix))]
mod exec;
mod file;
pub mod function;
#[cfg(feature = "http")]
pub mod http;
mod inject;
mod json;
mod memqueue;
mod link;
mod join;
#[cfg(feature = "mssql")]
mod mssql;
#[cfg(feature = "opcua")]
mod opcua;
mod mqtt;
// Los paneles se registran desde `http::register`: usan su servidor.
#[cfg(feature = "panel")]
pub mod panel;
mod range;
mod rbe;
mod relay;
mod rhai;
mod sort;
mod split;
pub(crate) mod subflow;
mod switch;
pub mod tcp;
mod template;
mod trigger;
// Los nodos WebSocket se registran desde `http::register`, porque los
// `websocket-listener` usan el servidor HTTP de sus ajustes.
#[cfg(feature = "websocket")]
mod websocket;
mod xml;

use crate::runtime::Registry;

pub fn register_builtins(registry: &mut Registry) {
    registry.register("inject", inject::build);
    registry.register("debug", debug::build);
    registry.register("change", change::build);
    registry.register("switch", switch::build);
    registry.register("delay", delay::build);
    registry.register("split", split::build);
    registry.register("join", join::build);
    registry.register("batch", batch::build);
    registry.register("sort", sort::build);
    registry.register("range", range::build);
    registry.register("trigger", trigger::build);
    registry.register("rbe", rbe::build);
    function::register(registry, function::FunctionSettings::default());
    registry.register("rhai", rhai::build);
    registry.register("csv", csv::build);
    registry.register("json", json::build);
    registry.register("template", template::build);
    registry.register("xml", xml::build);
    registry.register("file", file::build_out);
    registry.register("file in", file::build_in);
    #[cfg(all(feature = "exec", unix))]
    registry.register("exec", exec::build);
    registry.register("memory-queue", config::build);
    registry.register("cronplus", cronplus::build);
    registry.register("memqueue in", memqueue::build_in);
    registry.register("memqueue out", memqueue::build_out);
    registry.register("memqueue ack", memqueue::build_ack);
    registry.register("memqueue resend", memqueue::build_resend);
    registry.register("mqtt-broker", config::build);
    registry.register("tls-config", config::build);
    registry.register("mqtt in", mqtt::build_in);
    registry.register("mqtt out", mqtt::build_out);
    #[cfg(feature = "http")]
    http::register(registry, http::HttpSettings::default());
    tcp::register(registry, tcp::TcpSettings::default());
    #[cfg(feature = "opcua")]
    opcua::register(registry);
    #[cfg(feature = "mssql")]
    mssql::register(registry);
    registry.register("link out", link::build_out);
    registry.register("link call", link::build_call);
    for kind in ["junction", "catch", "status", "complete", "link in"] {
        registry.register(kind, relay::build);
    }
}
