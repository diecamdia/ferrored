//! Nodos de configuración (un broker, un endpoint…): no procesan mensajes,
//! solo guardan datos que leen otros nodos con [`NodeConfig::config_node`].
//! Se registran con este constructor para que no salga el aviso de tipo no
//! soportado.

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
