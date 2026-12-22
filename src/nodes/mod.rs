//! Nodos incluidos de serie. Cada módulo expone un `build` que valida la
//! configuración de flows.json y devuelve el nodo listo para arrancar.

mod change;
mod config;
mod debug;
mod delay;
mod file;
mod function;
#[cfg(feature = "http")]
pub mod http;
mod inject;
mod json;
mod link;
mod join;
#[cfg(feature = "mssql")]
mod mssql;
#[cfg(feature = "opcua")]
mod opcua;
mod mqtt;
mod range;
mod rbe;
mod relay;
mod rhai;
mod split;
mod switch;
mod tcp;
mod template;
mod trigger;
// Los nodos WebSocket se registran desde `http::register`, porque los
// `websocket-listener` usan el servidor HTTP de sus ajustes.
#[cfg(feature = "websocket")]
mod websocket;

use crate::runtime::Registry;

pub fn register_builtins(registry: &mut Registry) {
    registry.register("inject", inject::build);
    registry.register("debug", debug::build);
    registry.register("change", change::build);
    registry.register("switch", switch::build);
    registry.register("delay", delay::build);
    registry.register("split", split::build);
    registry.register("join", join::build);
    registry.register("range", range::build);
    registry.register("trigger", trigger::build);
    registry.register("rbe", rbe::build);
    registry.register("function", function::build);
    registry.register("rhai", rhai::build);
    registry.register("json", json::build);
    registry.register("template", template::build);
    registry.register("file", file::build_out);
    registry.register("file in", file::build_in);
    registry.register("mqtt-broker", config::build);
    registry.register("tls-config", config::build);
    registry.register("mqtt in", mqtt::build_in);
    registry.register("mqtt out", mqtt::build_out);
    #[cfg(feature = "http")]
    http::register(registry, http::HttpSettings::default());
    registry.register("tcp in", tcp::build_in);
    registry.register("tcp out", tcp::build_out);
    registry.register("tcp request", tcp::build_request);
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
