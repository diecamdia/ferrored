//! ferrored: un runtime al estilo Node-RED escrito en Rust.
//!
//! Lee un `flows.json` exportado desde el editor de Node-RED y lo ejecuta:
//! cada nodo es una tarea de tokio y cada cable, un canal.

#[cfg(feature = "http")]
pub mod admin;
#[cfg(any(feature = "disenador", feature = "panel"))]
mod assets;
pub mod context;
pub mod flow;
pub mod jsonata;
pub mod lenient;
mod listeners;
pub mod msg;
pub mod nodes;
pub mod runtime;
pub mod subflow;
#[cfg(feature = "tls")]
mod tls;
pub mod value;
pub mod variant;
#[cfg(feature = "http")]
mod ws;

pub use flow::{Flow, NodeConfig};
pub use msg::Msg;
pub use runtime::{Events, Node, NodeContext, Registry, Runtime};
pub use variant::{Bytes, Object, Variant};

// Para la macro `variant!`.
#[doc(hidden)]
pub use serde_json as __serde_json;
