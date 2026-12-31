//! `--instancias`: arranca un proceso por instancia y los vigila.
//!
//! Cada instancia es este mismo binario con sus argumentos. Tiene la entrada
//! estándar conectada al vigilante y para con orden cuando se cierra
//! (`--parar-con-entrada`). Así se la para, igual en todos los sistemas, y así
//! no queda huérfana: si el vigilante muere de golpe, el sistema cierra la
//! tubería.

use std::io::Write as _;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout};
use tracing::{error, info, warn};

use crate::instances::{self, Instance};

/// Lo que se espera a que pare una instancia: sus nodos tienen 10 s, y después
/// guarda el contexto.
const STOP_TIMEOUT: Duration = Duration::from_secs(20);
/// La espera antes de volver a arrancar: se dobla cada vez hasta el tope.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LAST_WAIT: Duration = Duration::from_secs(60);
/// Lo que tiene que aguantar en marcha para volver a empezar la cuenta.
const STEADY: Duration = Duration::from_secs(60);
/// Veces seguidas que puede no arrancar. Más de una por si el puerto que usaba
/// tarda en quedar libre.
const MAX_FAILURES: u32 = 4;
/// Una línea más larga se parte: un proceso no puede llenar la memoria de este.
const MAX_LINE: usize = 64 * 1024;

/// Cómo termina una instancia que no ha podido arrancar; con 2, porque los
/// argumentos no valen. De cualquier otra forma, se ha caído.
const FAILED_TO_START: i32 = 1;
const BAD_ARGUMENTS: i32 = 2;

#[derive(Clone, Copy, PartialEq)]
enum Order {
    Run,
    Stop,
    /// Otra señal mientras paraban: sin esperar más.
    Kill,
}

/// Una línea de una instancia, ya con su nombre.
struct Line {
    error: bool,
    text: Vec<u8>,
}

/// Arranca las instancias del fichero y vuelve cuando no queda ninguna.
pub fn run(file: &Path) -> Result<()> {
    let (instances, warnings) = match instances::load(file) {
        Ok(found) => found,
        Err(errors) => {
            eprintln!(
                "{} tiene errores y no se ha arrancado nada:",
                file.display()
            );
            for error in errors {
                eprintln!("  - {error}");
            }
            std::process::exit(2);
        }
    };
    for warning in warnings {
        warn!("{warning}");
    }
    let tokio = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("no se pudo arrancar tokio")?;
    let result = tokio.block_on(supervise(instances));
    // Sin esperar a un hilo que siga leyendo o escribiendo.
    tokio.shutdown_background();
    result
}

async fn supervise(instances: Vec<Instance>) -> Result<()> {
    let program = std::env::current_exe().context("no se sabe cuál es el binario de ferrored")?;
    eprintln!("{}", table(&instances));
    // Escribir puede bloquear si nadie lee: lo hace un hilo aparte.
    let (lines, queue) = mpsc::channel(1024);
    let (written, finished) = oneshot::channel();
    std::thread::spawn(move || {
        print_lines(queue);
        let _ = written.send(());
    });
    let (order, orders) = watch::channel(Order::Run);
    let width = instances
        .iter()
        .map(|instance| instance.name.chars().count())
        .max()
        .unwrap_or(0);
    let mut running = JoinSet::new();
    for instance in instances {
        let prefix = format!("{:width$} | ", instance.name).into_bytes();
        let watched = Watched {
            instance,
            program: program.clone(),
            prefix,
            lines: lines.clone(),
            orders: orders.clone(),
        };
        running.spawn(watched.watch());
    }
    drop(lines);
    let mut signals = std::pin::pin!(crate::wait_for_stop_signal(None));
    loop {
        tokio::select! {
            done = running.join_next() => if done.is_none() { break },
            result = &mut signals => {
                result?;
                let next = if *order.borrow() == Order::Run { Order::Stop } else { Order::Kill };
                info!("{}", if next == Order::Stop { "parando las instancias… (otra vez, para no esperar)" } else { "parando sin esperar" });
                order.send_replace(next);
                signals.set(crate::wait_for_stop_signal(None));
            }
        }
    }
    let _ = timeout(Duration::from_secs(2), finished).await;
    if *order.borrow() == Order::Run {
        bail!("no queda ninguna instancia en marcha");
    }
    Ok(())
}

/// Nombre, dirección y fichero de cada una.
fn table(instances: &[Instance]) -> String {
    let rows: Vec<[String; 3]> =
        std::iter::once(["INSTANCIA".to_string(), "DIRECCIÓN".into(), "FLUJOS".into()])
            .chain(instances.iter().map(|i| {
                [
                    i.name.clone(),
                    i.address.clone(),
                    i.flows.display().to_string(),
                ]
            }))
            .collect();
    let width = |column: usize| {
        rows.iter()
            .map(|row| row[column].chars().count())
            .max()
            .unwrap_or(0)
    };
    let (first, second) = (width(0), width(1));
    let lines: Vec<String> = rows
        .iter()
        .map(|[name, address, flows]| format!("{name:first$}  {address:second$}  {flows}"))
        .collect();
    lines.join("\n")
}

fn print_lines(mut queue: mpsc::Receiver<Line>) {
    while let Some(line) = queue.blocking_recv() {
        // Si nadie escucha ya, no hay a quién decírselo.
        let _ = match line.error {
            true => std::io::stderr().lock().write_all(&line.text),
            false => std::io::stdout().lock().write_all(&line.text),
        };
    }
}

/// Una instancia y quien la vigila.
struct Watched {
    instance: Instance,
    program: std::path::PathBuf,
    prefix: Vec<u8>,
    lines: mpsc::Sender<Line>,
    orders: watch::Receiver<Order>,
}

impl Watched {
    async fn watch(mut self) {
        let name = self.instance.name.clone();
        let mut wait = FIRST_WAIT;
        let mut failures = 0;
        while *self.orders.borrow() == Order::Run {
            let started = Instant::now();
            // Lo último que ha escrito: si no arranca, es el motivo.
            let last = Arc::new(Mutex::new(String::new()));
            let status = match self.spawn(&last) {
                Ok((child, readers)) => self.follow(child, readers).await,
                Err(e) => Err(e),
            };
            if *self.orders.borrow() != Order::Run {
                return;
            }
            let reason = last.lock().map(|text| text.clone()).unwrap_or_default();
            let ended = match &status {
                Ok(status) => status.to_string(),
                Err(e) => format!("no se pudo lanzar: {e}"),
            };
            let code = status.map_or(Some(FAILED_TO_START), |status| status.code());
            if started.elapsed() >= STEADY {
                (wait, failures) = (FIRST_WAIT, 0);
            }
            failures = if code == Some(FAILED_TO_START) {
                failures + 1
            } else {
                0
            };
            if code == Some(BAD_ARGUMENTS) || failures >= MAX_FAILURES {
                error!(
                    "«{name}» no arranca y se queda parada: {}",
                    if reason.is_empty() { &ended } else { &reason }
                );
                return;
            }
            warn!(
                "«{name}» se ha parado ({ended}); vuelve a arrancar en {} s",
                wait.as_secs()
            );
            tokio::select! {
                () = sleep(wait) => {}
                _ = self.orders.changed() => {}
            }
            wait = (wait * 2).min(LAST_WAIT);
        }
    }

    fn spawn(&self, last: &Arc<Mutex<String>>) -> std::io::Result<(Child, JoinSet<()>)> {
        let mut command = Command::new(&self.program);
        command
            .args(&self.instance.args)
            .envs(&self.instance.env)
            .current_dir(&self.instance.folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Ctrl-C llega a todo el grupo: que lo reciba solo el vigilante, que las
        // para a su manera.
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command.spawn()?;
        let mut readers = JoinSet::new();
        if let Some(out) = child.stdout.take() {
            readers.spawn(read_lines(
                out,
                false,
                self.prefix.clone(),
                self.lines.clone(),
                None,
            ));
        }
        if let Some(err) = child.stderr.take() {
            readers.spawn(read_lines(
                err,
                true,
                self.prefix.clone(),
                self.lines.clone(),
                Some(last.clone()),
            ));
        }
        info!(
            "«{}» arranca, proceso {}",
            self.instance.name,
            child.id().unwrap_or_default()
        );
        Ok((child, readers))
    }

    /// Espera a que termine, por su cuenta o porque se le pide.
    async fn follow(
        &mut self,
        mut child: Child,
        mut readers: JoinSet<()>,
    ) -> std::io::Result<ExitStatus> {
        // Fuera de `child`, que la cerraría al esperar.
        let input = child.stdin.take();
        let ended = tokio::select! {
            status = child.wait() => Some(status),
            _ = self.orders.wait_for(|order| *order != Order::Run) => None,
        };
        let status = match ended {
            Some(status) => status,
            None => {
                drop(input);
                self.stop(&mut child).await
            }
        };
        // Lo que quede por leer; un proceso suyo que siga vivo no lo alarga.
        let _ = timeout(Duration::from_secs(1), async {
            while readers.join_next().await.is_some() {}
        })
        .await;
        status
    }

    async fn stop(&mut self, child: &mut Child) -> std::io::Result<ExitStatus> {
        let name = &self.instance.name;
        tokio::select! {
            status = child.wait() => return status,
            () = sleep(STOP_TIMEOUT) => warn!("«{name}» no ha parado en {} s: se la fuerza", STOP_TIMEOUT.as_secs()),
            _ = self.orders.wait_for(|order| *order == Order::Kill) => {}
        }
        child.start_kill()?;
        child.wait().await
    }
}

/// Pasa la salida de una instancia línea a línea, con su nombre delante.
async fn read_lines(
    source: impl AsyncRead + Unpin,
    error: bool,
    prefix: Vec<u8>,
    lines: mpsc::Sender<Line>,
    last: Option<Arc<Mutex<String>>>,
) {
    let mut source = BufReader::new(source);
    let mut text = prefix.clone();
    loop {
        let chunk = match source.fill_buf().await {
            Ok(chunk) => chunk,
            Err(_) => &[],
        };
        let ended = chunk.is_empty();
        let newline = chunk.iter().position(|byte| *byte == b'\n');
        let room = (MAX_LINE + prefix.len()).saturating_sub(text.len());
        let take = newline.unwrap_or(chunk.len()).min(room);
        text.extend_from_slice(&chunk[..take]);
        let complete = newline == Some(take);
        source.consume(take + usize::from(complete));
        if text.len() > prefix.len()
            && let Some(last) = last.as_ref().filter(|_| complete || ended)
        {
            let line = String::from_utf8_lossy(&text[prefix.len()..])
                .trim()
                .to_string();
            if let Ok(mut last) = last.lock()
                && !line.is_empty()
            {
                *last = line;
            }
        }
        if complete || text.len() >= MAX_LINE + prefix.len() || (ended && text.len() > prefix.len())
        {
            text.push(b'\n');
            if lines
                .send(Line {
                    error,
                    text: std::mem::replace(&mut text, prefix.clone()),
                })
                .await
                .is_err()
            {
                return;
            }
        }
        if ended {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn read(source: &[u8]) -> (Vec<String>, String) {
        let (tx, mut rx) = mpsc::channel(100);
        let last = Arc::new(Mutex::new(String::new()));
        read_lines(source, false, b"a | ".to_vec(), tx, Some(last.clone())).await;
        let mut all = Vec::new();
        while let Some(line) = rx.recv().await {
            all.push(String::from_utf8(line.text).unwrap());
        }
        let last = last.lock().unwrap().clone();
        (all, last)
    }

    #[tokio::test]
    async fn every_line_gets_the_name() {
        let (lines, last) = read("uno\n\ndos €\ntres".as_bytes()).await;
        assert_eq!(lines, ["a | uno\n", "a | \n", "a | dos €\n", "a | tres\n"]);
        assert_eq!(last, "tres");
        assert!(read(b"").await.0.is_empty());
    }

    #[tokio::test]
    async fn a_line_without_end_is_split() {
        let source = vec![b'x'; MAX_LINE * 2 + 5];
        let (lines, _) = read(&source).await;
        let sizes: Vec<usize> = lines.iter().map(|line| line.len() - 5).collect();
        assert_eq!(sizes, [MAX_LINE, MAX_LINE, 5]);
    }
}
