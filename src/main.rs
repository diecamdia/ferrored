use anyhow::{Context, Result};
use ferrored::{Flow, Registry, Runtime};
use tracing::info;

#[tokio::main]
async fn main() -> Result<()> {
    // Los logs del runtime van a stderr; stdout queda para la salida de los nodos debug.
    tracing_subscriber::fmt().with_writer(std::io::stderr).init();

    let Some(path) = std::env::args().nth(1) else {
        eprintln!("uso: ferrored <flows.json>");
        std::process::exit(2);
    };

    let flow = Flow::from_file(&path)?;
    let runtime = Runtime::start(&flow, &Registry::with_builtins())
        .with_context(|| format!("no se pudo desplegar {path}"))?;
    info!("{} nodos en marcha desde {path}; Ctrl-C para salir", runtime.node_count());

    tokio::signal::ctrl_c().await?;
    info!("parando…");
    runtime.shutdown().await;
    Ok(())
}
