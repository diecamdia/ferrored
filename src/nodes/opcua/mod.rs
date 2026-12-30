//! Nodos OPC UA como cliente, compatibles con los de
//! [node-red-contrib-opcua](https://flows.nodered.org/node/node-red-contrib-opcua):
//! `OpcUa-Endpoint` (configuración), `OpcUa-Item` y `OpcUa-Client`.
//!
//! El protocolo lo pone [async-opcua](https://github.com/freeopcua/async-opcua),
//! una implementación de OPC UA en Rust puro sobre tokio.

mod alarms;
mod client;
mod convert;
mod endpoint;
mod files;
mod item;
mod link;
mod services;
mod structures;
mod subscriptions;

use crate::runtime::Registry;

pub fn register(registry: &mut Registry) {
    registry.register("OpcUa-Endpoint", super::config::build);
    registry.register("OpcUa-Item", item::build);
    registry.register("OpcUa-Client", client::build);
}
