//! Nodos de SQL Server compatibles con los de
//! [node-red-contrib-mssql-plus](https://flows.nodered.org/node/node-red-contrib-mssql-plus):
//! `MSSQL-CN` (la conexión, con su pool) y `MSSQL` (consultas, sentencias y
//! procedimientos almacenados, con parámetros de entrada y salida y varios
//! conjuntos de resultados).
//!
//! El protocolo (TDS) lo pone [tiberius](https://github.com/prisma/tiberius),
//! en Rust puro sobre tokio, y el pool, [bb8](https://github.com/djc/bb8).

mod connection;
mod mustache;
mod node;
mod types;

use crate::runtime::Registry;

pub fn register(registry: &mut Registry) {
    registry.register("MSSQL-CN", super::config::build);
    registry.register("MSSQL", node::build);
}
