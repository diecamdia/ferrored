//! Nodos de configuración (`mqtt-broker`, `tls-config`…): no procesan
//! mensajes; otros nodos leen sus datos con `NodeConfig::config_node`.

use anyhow::Result;
use async_trait::async_trait;

use crate::flow::NodeConfig;
use crate::msg::Msg;
use crate::runtime::{Node, NodeContext};

struct Config;

pub fn build(_cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    Ok(Box::new(Config))
}

#[async_trait]
impl Node for Config {
    async fn on_msg(&mut self, _msg: Msg, _ctx: &NodeContext) -> Result<()> {
        Ok(())
    }
}
