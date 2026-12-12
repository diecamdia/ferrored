use anyhow::{Context, Result, bail};
use ferrored::context::{ContextStores, FileStorage, MemoryStorage};
use ferrored::{Flow, Registry, Runtime};
use tracing::info;

const USAGE: &str = "uso: ferrored [--contexto <fichero.json>] <flows.json>

  --contexto <fichero>  guarda el contexto en un fichero JSON (almacén «file»,
                        el predeterminado); «memory» sigue disponible";

struct Args {
    flows: String,
    context_file: Option<String>,
}

fn parse_args() -> Result<Args> {
    let mut flows = None;
    let mut context_file = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" | "--ayuda" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            "--contexto" => {
                context_file = Some(args.next().context("falta el fichero tras --contexto")?);
            }
            other if other.starts_with('-') => bail!("opción desconocida: {other}"),
            _ if flows.is_some() => bail!("sobra el argumento «{arg}»"),
            _ => flows = Some(arg),
        }
    }
    Ok(Args { flows: flows.context("falta el fichero de flujos")?, context_file })
}

#[tokio::main]
async fn main() -> Result<()> {
    // Los logs del runtime van a stderr; stdout queda para la salida de los nodos debug.
    tracing_subscriber::fmt().with_writer(std::io::stderr).init();

    let args = match parse_args() {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{e:#}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    let path = &args.flows;

    let stores = match &args.context_file {
        None => ContextStores::default(),
        Some(file) => ContextStores::new("file", FileStorage::open(file)?)
            .with("memory", MemoryStorage::default()),
    };

    let flow = Flow::from_file(path)?;
    let runtime = Runtime::start_with_context(&flow, &Registry::with_builtins(), stores)
        .with_context(|| format!("no se pudo desplegar {path}"))?;
    info!("{} nodos en marcha desde {path}; Ctrl-C para salir", runtime.node_count());

    wait_for_stop_signal().await?;
    info!("parando…");
    runtime.shutdown().await;
    Ok(())
}

/// Ctrl-C o, en Unix, también SIGTERM (lo que envían systemd o `kill`).
async fn wait_for_stop_signal() -> Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}
