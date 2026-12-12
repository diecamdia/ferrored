//! Nodos incluidos de serie. Cada módulo expone un `build` que valida la
//! configuración de flows.json y devuelve el nodo listo para arrancar.

mod change;
// De momento solo lo usan los nodos OPC UA.
#[cfg_attr(not(feature = "opcua"), allow(dead_code))]
mod config;
mod debug;
mod delay;
mod function;
mod inject;
#[cfg(feature = "opcua")]
mod opcua;
mod relay;
mod rhai;
mod switch;

use crate::runtime::Registry;

pub fn register_builtins(registry: &mut Registry) {
    registry.register("inject", inject::build);
    registry.register("debug", debug::build);
    registry.register("change", change::build);
    registry.register("switch", switch::build);
    registry.register("delay", delay::build);
    registry.register("function", function::build);
    registry.register("rhai", rhai::build);
    #[cfg(feature = "opcua")]
    opcua::register(registry);
    for kind in ["junction", "catch", "status", "complete"] {
        registry.register(kind, relay::build);
    }
}
