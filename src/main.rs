mod instances;
mod supervisor;

use std::net::SocketAddr;

use anyhow::{Context, Result, bail};
use ferrored::context::{ContextStores, FileStorage, MemoryStorage};
#[cfg(feature = "http")]
use ferrored::admin::{self, Admin, AdminAuth, AdminOptions};
#[cfg(feature = "http")]
use ferrored::nodes::http::{self, HttpMount, HttpSettings};
use ferrored::nodes::function::{self, FsRoot, FunctionSettings};
use ferrored::nodes::tcp::{self, TcpSettings};
use ferrored::{Flow, Registry, Runtime};
use tracing::info;

const USAGE: &str = "uso: ferrored [--contexto <fichero.json>] [--http <dirección:puerto>]
                [--admin <dirección:puerto>] [--admin-host <nombre>]...
                [--admin-usuarios <usuarios.json>]
                [--editor <carpeta> | --disenador] [--hilos <n>] [--tcp-limite <MiB>]
                [--memoria-function <MiB>] [--panel-usuarios <usuarios.json>]
                <flows.json>
       ferrored --instancias <instancias.json>

  --instancias <fichero>
                        arranca varias instancias, cada una en su proceso y con
                        sus opciones, y las vuelve a arrancar si se caen. El
                        fichero está explicado en el README
  --contexto <fichero>  guarda el contexto en un fichero JSON (almacén «file»,
                        el predeterminado); «memory» sigue disponible
  --http <dirección>    dónde escucha el servidor de los nodos «http in»
                        (por defecto 0.0.0.0:1880; vale también solo el puerto);
                        necesita la feature «http»
  --admin <dirección>   abre la API de administración de Node-RED para que el
                        editor despliegue en caliente; los «http in» comparten
                        su puerto si no se indica --http; necesita la feature «http».
                        Sin --admin-usuarios no pide contraseña: quien llegue al
                        puerto puede desplegar cualquier flujo. Mejor en 127.0.0.1
  --admin-host <nombre> nombre con el que se llega a la API y a los paneles
                        (además de IP, localhost y nombres .local); los demás se
                        rechazan para que una web ajena no los alcance por DNS
                        rebinding.
                        Se puede repetir
  --admin-usuarios <fichero>
                        pide usuario y contraseña en la API y en el editor: los
                        de un fichero JSON con el «adminAuth» de Node-RED (type,
                        users con username, password en bcrypt y permissions
                        «*» o «read», y sessionExpiryTime)
  --editor <carpeta>    sirve también el editor de Node-RED desde una carpeta
                        donde se haya hecho «npm install node-red» (sin --admin,
                        en 127.0.0.1:1880)
  --disenador           abre el diseñador de flujos de ferrored, sin Node-RED
                        (sin --admin, en 127.0.0.1:1880); necesita la feature
                        «disenador»
  --hilos <n>           hilos de trabajo de tokio; con 1 todo corre en un solo
                        hilo (planificador current_thread); por defecto, uno
                        por núcleo
  --tcp-limite <MiB>    lo que un «tcp in» acumula como mucho por conexión a la
                        espera del separador o del cierre, y un «tcp request»,
                        de cada respuesta; si un mensaje o una respuesta lo
                        supera, se cierra la conexión (por defecto, 64)
  --memoria-function <MiB>
                        memoria que puede ocupar el motor de JavaScript de cada
                        nodo function; al pasarse, el mensaje da un error que
                        llega a los nodos catch; 0, sin límite; por defecto, 256
  --function-fs <carpeta>
                        deja que los nodos function usen el módulo «fs», pero
                        solo dentro de esa carpeta, que ya tiene que existir. Sin
                        esta opción, los que lo piden no se despliegan
  --panel-usuarios <fichero>
                        abre los paneles (nodos «ui-*») a la red, con usuario y
                        contraseña: un fichero como el de --admin-usuarios, donde
                        «read» solo puede mirar y «*» también manda. Sin esta
                        opción solo responden a la propia máquina; necesita la
                        feature «panel»
  --parar-con-entrada   para con orden cuando se cierra la entrada estándar; es
                        lo que usa --instancias";

struct Args {
    flows: String,
    context_file: Option<String>,
    http_listen: Option<SocketAddr>,
    admin_listen: Option<SocketAddr>,
    #[cfg_attr(not(feature = "http"), allow(dead_code))]
    admin_hosts: Vec<String>,
    #[cfg_attr(not(feature = "http"), allow(dead_code))]
    admin_users: Option<String>,
    panel_users: Option<String>,
    editor: Option<String>,
    designer: bool,
    /// `None`: lo que elija tokio (un hilo por núcleo).
    threads: Option<usize>,
    function: FunctionSettings,
    tcp: TcpSettings,
    stop_with_input: bool,
}

/// `0.0.0.0:1880`, `127.0.0.1:8080` o solo el puerto (`8080`).
fn parse_listen(option: &str, text: &str) -> Result<SocketAddr> {
    if let Ok(port) = text.parse::<u16>() {
        return Ok(SocketAddr::from(([0, 0, 0, 0], port)));
    }
    text.parse().with_context(|| format!("dirección no válida para {option}: «{text}»"))
}

/// Cuántos hilos de trabajo: un entero de 1 en adelante.
fn parse_threads(text: &str) -> Result<usize> {
    match text.parse::<usize>() {
        Ok(n) if n >= 1 => Ok(n),
        _ => bail!("número de hilos no válido para --hilos: «{text}» (debe ser 1 o más)"),
    }
}

/// Memoria de cada nodo function, en MiB enteros; 0 quita el límite.
fn parse_memory(text: &str) -> Result<Option<usize>> {
    match text.parse::<usize>().ok().and_then(|mib| mib.checked_mul(1024 * 1024)) {
        Some(0) => Ok(None),
        Some(bytes) => Ok(Some(bytes)),
        None => bail!(
            "memoria no válida para --memoria-function: «{text}» (debe ser un número entero de MiB; 0, sin límite)"
        ),
    }
}

/// El tope de los `tcp in` y `tcp request`: un entero de MiB de 1 en adelante, en bytes.
fn parse_tcp_limit(text: &str) -> Result<usize> {
    match text.parse::<usize>().ok().and_then(|n| n.checked_mul(1024 * 1024)) {
        Some(bytes) if bytes > 0 => Ok(bytes),
        _ => bail!("tope no válido para --tcp-limite: «{text}» (deben ser 1 MiB o más)"),
    }
}

fn parse_args_from(mut args: impl Iterator<Item = String>) -> Result<Args> {
    let mut flows = None;
    let mut context_file = None;
    let mut http_listen = None;
    let mut admin_listen = None;
    let mut admin_hosts = Vec::new();
    let mut admin_users = None;
    let mut panel_users = None;
    let mut editor = None;
    let mut designer = false;
    let mut threads = None;
    let mut function = FunctionSettings::default();
    let mut tcp = TcpSettings::default();
    let mut stop_with_input = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" | "--ayuda" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            "--contexto" => {
                context_file = Some(args.next().context("falta el fichero tras --contexto")?);
            }
            "--http" => {
                http_listen = Some(parse_listen("--http", &args.next().context("falta la dirección tras --http")?)?);
            }
            "--admin" => {
                admin_listen = Some(parse_listen("--admin", &args.next().context("falta la dirección tras --admin")?)?);
            }
            "--admin-host" => {
                admin_hosts.push(args.next().context("falta el nombre tras --admin-host")?);
            }
            "--admin-usuarios" => {
                admin_users = Some(args.next().context("falta el fichero tras --admin-usuarios")?);
            }
            "--panel-usuarios" => {
                panel_users = Some(args.next().context("falta el fichero tras --panel-usuarios")?);
            }
            "--editor" => {
                editor = Some(args.next().context("falta la carpeta tras --editor")?);
            }
            "--disenador" => designer = true,
            "--hilos" => {
                threads = Some(parse_threads(&args.next().context("falta el número tras --hilos")?)?);
            }
            "--memoria-function" => {
                function.memory_limit = parse_memory(&args.next().context("falta el número tras --memoria-function")?)?;
            }
            "--function-fs" => {
                let folder = args.next().context("falta la carpeta tras --function-fs")?;
                function.fs = Some(FsRoot::open(folder).context("no vale la carpeta de --function-fs")?);
            }
            "--tcp-limite" => {
                tcp.max_pending = parse_tcp_limit(&args.next().context("falta el tope tras --tcp-limite")?)?;
            }
            "--parar-con-entrada" => stop_with_input = true,
            "--instancias" => bail!("--instancias va sola, con su fichero: las opciones se ponen en él"),
            other if other.starts_with('-') => bail!("opción desconocida: {other}"),
            _ if flows.is_some() => bail!("sobra el argumento «{arg}»"),
            _ => flows = Some(arg),
        }
    }
    if editor.is_some() && designer {
        bail!("--editor y --disenador no se pueden usar a la vez");
    }
    // El editor sin más: en local, en el puerto de Node-RED.
    if (editor.is_some() || designer) && admin_listen.is_none() {
        admin_listen = Some(SocketAddr::from(([127, 0, 0, 1], 1880)));
    }
    // Que nadie crea que ha puesto contraseña a algo que no está abierto.
    if admin_users.is_some() && admin_listen.is_none() {
        bail!("--admin-usuarios necesita --admin, --editor o --disenador");
    }
    Ok(Args {
        flows: flows.context("falta el fichero de flujos")?,
        context_file,
        http_listen,
        admin_listen,
        admin_hosts,
        admin_users,
        panel_users,
        editor,
        designer,
        threads,
        function,
        tcp,
        stop_with_input,
    })
}

/// El runtime de tokio: con un hilo, el planificador `current_thread`, que se
/// ahorra el reparto de tareas entre hilos (ver `examples/carga.rs`); con más,
/// `multi_thread`.
fn build_tokio(threads: Option<usize>) -> std::io::Result<tokio::runtime::Runtime> {
    let mut builder = match threads {
        Some(1) => tokio::runtime::Builder::new_current_thread(),
        Some(n) => {
            let mut builder = tokio::runtime::Builder::new_multi_thread();
            builder.worker_threads(n);
            builder
        }
        None => tokio::runtime::Builder::new_multi_thread(),
    };
    builder.enable_all().build()
}

fn main() -> Result<()> {
    // Los logs del runtime van a stderr; stdout queda para la salida de los nodos debug.
    // Si nadie los lee ya (murió quien lanzó ferrored), se pierden sin más: por
    // defecto se intentaría avisar por el mismo sitio, y eso acaba en un panic
    // que se salta la parada ordenada.
    tracing_subscriber::fmt().with_writer(std::io::stderr).log_internal_errors(false).init();

    let words: Vec<String> = std::env::args().skip(1).collect();
    if let [option, file] = &words[..]
        && option == "--instancias"
    {
        return supervisor::run(file.as_ref());
    }
    let args = match parse_args_from(words.into_iter()) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{e:#}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    let tokio = build_tokio(args.threads).context("no se pudo arrancar tokio")?;
    tokio.block_on(run(args))
}

async fn run(args: Args) -> Result<()> {
    if !args.stop_with_input {
        return run_flows(args, None).await;
    }
    if let Err(e) = run_flows(args, Some(input_closed())).await {
        // En una línea, que quien la vigila repite como motivo.
        eprintln!("{e:#}");
        std::process::exit(1);
    }
    Ok(())
}

async fn run_flows(args: Args, input: InputClosed) -> Result<()> {
    let path = &args.flows;

    let stores = match &args.context_file {
        None => ContextStores::default(),
        Some(file) => ContextStores::new("file", FileStorage::open(file)?)
            .with("memory", MemoryStorage::default()),
    };

    if let Some(listen) = args.admin_listen {
        return run_admin(&args, listen, stores, input).await;
    }

    let flow = Flow::from_file(path)?;
    let mut registry = Registry::with_builtins();
    function::register(&mut registry, args.function.clone());
    tcp::register(&mut registry, args.tcp.clone());
    register_http(&mut registry, &args)?;
    let runtime = Runtime::start_with_context(&flow, &registry, stores)
        .with_context(|| format!("no se pudo desplegar {path}"))?;
    info!("{} nodos en marcha desde {path}; Ctrl-C para salir", runtime.node_count());

    wait_for_stop_signal(input).await?;
    info!("parando…");
    runtime.shutdown().await;
    Ok(())
}

/// Con la API de administración: los flujos se despliegan desde el editor.
#[cfg(feature = "http")]
async fn run_admin(args: &Args, listen: SocketAddr, stores: ContextStores, input: InputClosed) -> Result<()> {
    let auth = args.admin_users.as_ref().map(|f| AdminAuth::from_file(f.as_ref())).transpose()?;
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("no se pudo escuchar en {listen}"))?;
    let addr = listener.local_addr()?;
    if !addr.ip().is_loopback() && auth.is_some() {
        tracing::warn!(
            "la API de administración escucha en {addr} sin cifrar (HTTP): las contraseñas \
             van en claro por la red. Fuera de una red de confianza, ponle delante un \
             proxy con HTTPS"
        );
    } else if !addr.ip().is_loopback() {
        tracing::warn!(
            "la API de administración escucha en {addr} y no pide contraseña: \
             cualquiera que llegue a ese puerto puede desplegar flujos (y escribir \
             ficheros con un nodo file). Usa 127.0.0.1 salvo en una red de confianza"
        );
    }
    // Los `http in` usan el mismo servidor salvo que se pida otro puerto.
    let settings = http_settings(args)?;
    let mut registry = Registry::with_builtins();
    function::register(&mut registry, args.function.clone());
    tcp::register(&mut registry, args.tcp.clone());
    let mount = match args.http_listen {
        Some(http_listen) if http_listen != listen => {
            http::register(&mut registry, HttpSettings { listen: http_listen, ..settings });
            None
        }
        _ => {
            let mount = HttpMount::new(addr);
            http::register(&mut registry, HttpSettings { mount: Some(mount.clone()), ..settings });
            Some(mount)
        }
    };
    let flows_file = std::path::PathBuf::from(&args.flows);
    info!("flujos en {}", admin::describe(&flows_file));
    let admin = Admin::new(AdminOptions {
        flows_file,
        editor: args.editor.as_ref().map(std::path::PathBuf::from),
        designer: args.designer,
        function_modules: args.function.fs.is_some(),
        registry,
        stores,
        mount,
        allowed_hosts: args.admin_hosts.clone(),
        auth,
    })?;
    admin.start().await?;
    info!("{} nodos en marcha desde {}", admin.node_count().await, args.flows);
    let server = admin.clone();
    tokio::spawn(async move { server.serve(listener).await });
    if args.editor.is_some() {
        info!("editor de Node-RED en http://{addr}/; Ctrl-C para salir");
    } else if args.designer {
        info!("diseñador en http://{addr}/; Ctrl-C para salir");
    } else {
        info!("API de administración en http://{addr}/; Ctrl-C para salir");
    }

    wait_for_stop_signal(input).await?;
    info!("parando…");
    admin.shutdown().await;
    Ok(())
}

#[cfg(not(feature = "http"))]
async fn run_admin(args: &Args, listen: SocketAddr, _stores: ContextStores, _input: InputClosed) -> Result<()> {
    if args.designer {
        bail!("--disenador necesita ferrored compilado con la feature «disenador»");
    }
    let option = if args.editor.is_some() { "--editor" } else { "--admin" };
    bail!("{option} ({listen}): la API de administración necesita ferrored compilado con la feature «http»")
}

/// Los ajustes del servidor de los `http in` y de los paneles.
#[cfg(feature = "http")]
fn http_settings(args: &Args) -> Result<HttpSettings> {
    let mut settings = HttpSettings::default();
    if let Some(listen) = args.http_listen {
        settings.listen = listen;
    }
    #[cfg(feature = "panel")]
    {
        settings.panel.allowed_hosts = args.admin_hosts.clone();
        settings.panel.users = args
            .panel_users
            .as_ref()
            .map(|file| anyhow::Ok(std::sync::Arc::new(AdminAuth::from_file(file.as_ref())?.for_realm("panel"))))
            .transpose()?;
    }
    #[cfg(not(feature = "panel"))]
    if args.panel_users.is_some() {
        bail!("--panel-usuarios necesita ferrored compilado con la feature «panel»");
    }
    Ok(settings)
}

/// Pone el servidor de los `http in` donde digan los argumentos.
#[cfg(feature = "http")]
fn register_http(registry: &mut Registry, args: &Args) -> Result<()> {
    http::register(registry, http_settings(args)?);
    Ok(())
}

#[cfg(not(feature = "http"))]
fn register_http(_registry: &mut Registry, args: &Args) -> Result<()> {
    if let Some(listen) = args.http_listen {
        bail!("--http {listen}: los nodos HTTP necesitan ferrored compilado con la feature «http»");
    }
    if args.panel_users.is_some() {
        bail!("--panel-usuarios necesita ferrored compilado con la feature «panel»");
    }
    Ok(())
}

/// Avisa cuando se cierra la entrada estándar.
type InputClosed = Option<tokio::sync::oneshot::Receiver<()>>;

/// Lee la entrada, sin usarla, hasta que se cierre. En un hilo del sistema: el
/// de tokio no dejaría terminar mientras siga abierta.
fn input_closed() -> tokio::sync::oneshot::Receiver<()> {
    let (closed, wait) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        let _ = closed.send(());
    });
    wait
}

/// Ctrl-C, en Unix también SIGTERM (lo que envían systemd o `kill`) o, si se
/// pide, el cierre de la entrada estándar.
async fn wait_for_stop_signal(input: InputClosed) -> Result<()> {
    let input = async {
        match input {
            Some(input) => drop(input.await),
            None => std::future::pending().await,
        }
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = term.recv() => {}
            () = input => {}
        }
    }
    #[cfg(not(unix))]
    tokio::select! {
        result = tokio::signal::ctrl_c() => result?,
        () = input => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args> {
        parse_args_from(args.iter().map(|a| a.to_string()))
    }

    #[test]
    fn sin_hilos_usa_el_valor_de_tokio() {
        let args = parse(&["flujos.json"]).unwrap();
        assert_eq!(args.threads, None);
        assert_eq!(args.flows, "flujos.json");
    }

    #[test]
    fn hilos_lee_el_numero() {
        assert_eq!(parse(&["--hilos", "1", "f.json"]).unwrap().threads, Some(1));
        assert_eq!(parse(&["f.json", "--hilos", "4"]).unwrap().threads, Some(4));
    }

    #[test]
    fn hilos_rechaza_cero_y_texto() {
        for bad in ["0", "-1", "dos", ""] {
            let err = parse(&["--hilos", bad, "f.json"]).err().unwrap();
            assert!(format!("{err:#}").contains("--hilos"), "{bad}: {err:#}");
        }
        assert!(parse(&["f.json", "--hilos"]).is_err());
    }

    #[test]
    fn admin_usuarios_necesita_la_api() {
        let args = parse(&["--admin", "0", "--admin-usuarios", "u.json", "f.json"]).unwrap();
        assert_eq!(args.admin_users.as_deref(), Some("u.json"));
        assert!(parse(&["--editor", "nr", "--admin-usuarios", "u.json", "f.json"]).is_ok());
        for bad in [&["--admin-usuarios", "u.json", "f.json"][..], &["f.json", "--admin", "0", "--admin-usuarios"]] {
            let err = parse(bad).err().unwrap();
            assert!(format!("{err:#}").contains("--admin-usuarios"), "{err:#}");
        }
    }

    #[test]
    fn panel_usuarios_lleva_un_fichero() {
        let args = parse(&["--panel-usuarios", "u.json", "f.json"]).unwrap();
        assert_eq!(args.panel_users.as_deref(), Some("u.json"));
        assert!(parse(&["f.json", "--panel-usuarios"]).is_err());
    }

    #[test]
    fn disenador_escucha_en_local_y_no_va_con_editor() {
        let args = parse(&["--disenador", "f.json"]).unwrap();
        assert!(args.designer);
        assert_eq!(args.admin_listen, Some("127.0.0.1:1880".parse().unwrap()));
        let args = parse(&["--disenador", "--admin", "127.0.0.1:8080", "f.json"]).unwrap();
        assert_eq!(args.admin_listen, Some("127.0.0.1:8080".parse().unwrap()));
        let err = parse(&["--disenador", "--editor", "nr", "f.json"]).err().unwrap();
        assert!(format!("{err:#}").contains("--disenador"), "{err:#}");
    }

    #[test]
    fn tcp_limite_en_mib() {
        assert_eq!(parse(&["f.json"]).unwrap().tcp.max_pending, 64 * 1024 * 1024);
        assert_eq!(parse(&["--tcp-limite", "2", "f.json"]).unwrap().tcp.max_pending, 2 * 1024 * 1024);
        for bad in ["0", "-1", "1.5", "2MiB", "18446744073709551615", ""] {
            let err = parse(&["--tcp-limite", bad, "f.json"]).err().unwrap();
            assert!(format!("{err:#}").contains("--tcp-limite"), "{bad}: {err:#}");
        }
        assert!(parse(&["f.json", "--tcp-limite"]).is_err());
    }

    #[test]
    #[cfg(unix)]
    fn function_fs_es_una_carpeta() {
        assert!(parse(&["f.json"]).unwrap().function.fs.is_none());
        assert!(parse(&["--function-fs", "src", "f.json"]).unwrap().function.fs.is_some());
        for bad in ["no-existe", "Cargo.toml", ""] {
            let err = parse(&["--function-fs", bad, "f.json"]).err().unwrap();
            assert!(format!("{err:#}").contains("--function-fs"), "{bad}: {err:#}");
        }
        assert!(parse(&["f.json", "--function-fs"]).is_err());
    }

    #[test]
    fn memoria_function_en_mib() {
        let limit = |args: &[&str]| parse(args).unwrap().function.memory_limit;
        assert_eq!(limit(&["f.json"]), Some(function::DEFAULT_MEMORY_LIMIT));
        assert_eq!(limit(&["--memoria-function", "64", "f.json"]), Some(64 * 1024 * 1024));
        assert_eq!(limit(&["f.json", "--memoria-function", "0"]), None);
        for bad in ["-1", "1.5", "64M", "", "99999999999999999"] {
            let err = parse(&["--memoria-function", bad, "f.json"]).err().unwrap();
            assert!(format!("{err:#}").contains("--memoria-function"), "{bad}: {err:#}");
        }
        assert!(parse(&["f.json", "--memoria-function"]).is_err());
    }

    #[test]
    fn un_hilo_es_current_thread() {
        use tokio::runtime::RuntimeFlavor;
        let tokio = build_tokio(Some(1)).unwrap();
        assert_eq!(tokio.handle().runtime_flavor(), RuntimeFlavor::CurrentThread);
        // Todo en el mismo hilo que hace block_on.
        let here = std::thread::current().id();
        let there = tokio.block_on(async { tokio::spawn(async { std::thread::current().id() }).await.unwrap() });
        assert_eq!(here, there);
    }

    #[test]
    fn varios_hilos_es_multi_thread() {
        use tokio::runtime::RuntimeFlavor;
        let tokio = build_tokio(Some(2)).unwrap();
        assert_eq!(tokio.handle().runtime_flavor(), RuntimeFlavor::MultiThread);
        assert_eq!(tokio.metrics().num_workers(), 2);
        let tokio = build_tokio(None).unwrap();
        assert_eq!(tokio.handle().runtime_flavor(), RuntimeFlavor::MultiThread);
    }
}
