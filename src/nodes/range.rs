//! `range`: lleva un número de un rango de entrada a otro de salida, como el
//! nodo `range` del núcleo de Node-RED. Con `scale` la escala es lineal sin
//! límites; con `clamp` el valor se recorta antes al rango de entrada; con
//! `roll` da la vuelta dentro de él, y con `drop` lo que cae fuera se descarta.

use anyhow::{Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use tracing::info;

use crate::flow::NodeConfig;
use crate::lenient;
use crate::msg::{Msg, parse_path};
use crate::runtime::{Node, NodeContext};
use crate::value::to_number;
use crate::variant::Variant;

#[derive(Deserialize)]
struct Config {
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    minin: Option<f64>,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    maxin: Option<f64>,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    minout: Option<f64>,
    #[serde(default, deserialize_with = "lenient::opt_f64")]
    maxout: Option<f64>,
    #[serde(default)]
    action: String,
    #[serde(default, deserialize_with = "lenient::opt_bool")]
    round: Option<bool>,
    #[serde(default)]
    property: String,
}

/// Qué se hace con un valor que cae fuera del rango de entrada.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Action {
    Scale,
    Clamp,
    Roll,
    Drop,
}

struct Range {
    action: Action,
    round: bool,
    min_in: f64,
    max_in: f64,
    min_out: f64,
    max_out: f64,
    property: String,
}

/// Valida la configuración de un nodo `range` y lo construye.
pub fn build(cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    let c: Config = cfg.parse()?;
    let action = match c.action.as_str() {
        "" | "scale" => Action::Scale,
        "clamp" => Action::Clamp,
        "roll" => Action::Roll,
        "drop" => Action::Drop,
        other => bail!("acción de range no soportada todavía: «{other}»"),
    };
    let (mut min_in, mut max_in) = (c.minin.unwrap_or(0.0), c.maxin.unwrap_or(0.0));
    let (mut min_out, mut max_out) = (c.minout.unwrap_or(0.0), c.maxout.unwrap_or(0.0));
    if min_in == max_in {
        bail!("el rango de entrada está vacío: mínimo y máximo valen {min_in}");
    }
    // Como en Node-RED, un rango de entrada al revés se endereza dando la
    // vuelta también al de salida, para que la escala sea la misma.
    if min_in > max_in {
        std::mem::swap(&mut min_in, &mut max_in);
        std::mem::swap(&mut min_out, &mut max_out);
    }
    let round = c.round.unwrap_or(false);
    if round {
        // Que el redondeo no se salga del rango de salida.
        max_out = max_out.floor();
        min_out = min_out.ceil();
    }
    let property = if c.property.trim().is_empty() {
        "payload".to_string()
    } else {
        c.property
    };
    parse_path(&property)?;
    Ok(Box::new(Range {
        action,
        round,
        min_in,
        max_in,
        min_out,
        max_out,
        property,
    }))
}

impl Range {
    /// El valor ya escalado, o `None` si hay que descartar el mensaje.
    fn map(&self, mut n: f64) -> Option<f64> {
        match self.action {
            Action::Scale => {}
            Action::Drop if n < self.min_in || n > self.max_in => return None,
            Action::Drop => {}
            Action::Clamp => n = n.clamp(self.min_in, self.max_in),
            Action::Roll => {
                let span = self.max_in - self.min_in;
                n = ((n - self.min_in) % span + span) % span + self.min_in;
            }
        }
        let value = (n - self.min_in) / (self.max_in - self.min_in) * (self.max_out - self.min_out)
            + self.min_out;
        // `Math.round` de JavaScript: las mitades van hacia arriba (-2.5 → -2).
        Some(if self.round {
            (value + 0.5).floor()
        } else {
            value
        })
    }
}

/// Lo que Node-RED acepta como número: números, booleanos (1 y 0) y textos
/// numéricos no vacíos. `null`, bytes, arrays y objetos no lo son.
fn numeric(value: &Variant) -> Option<f64> {
    let n = match value {
        Variant::Number(_) | Variant::Bool(_) => to_number(value),
        Variant::String(s) if !s.trim().is_empty() => to_number(value),
        _ => return None,
    };
    n.is_finite().then_some(n)
}

/// Un número de JavaScript como `Variant`: entero si no tiene decimales.
fn js_number(f: f64) -> Variant {
    const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
    if f.fract() == 0.0 && f.abs() <= MAX_SAFE_INTEGER {
        // Es entero y cabe en un i64: la conversión es exacta.
        Variant::from(f as i64)
    } else {
        Variant::from(f)
    }
}

#[async_trait]
impl Node for Range {
    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        let Some(value) = msg.get(&self.property) else {
            // Sin la propiedad, el mensaje pasa tal cual.
            ctx.send(msg).await;
            return Ok(());
        };
        let Some(n) = numeric(value) else {
            // Como Node-RED (`node.log`): se apunta en el log y se descarta,
            // sin llegar a los `catch`.
            info!("[{}] no es un número: {value}", ctx.label());
            return Ok(());
        };
        if let Some(scaled) = self.map(n) {
            msg.set(&self.property, js_number(scaled))?;
            ctx.send(msg).await;
        }
        Ok(())
    }
}
