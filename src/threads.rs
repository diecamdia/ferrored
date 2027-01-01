//! El runtime de tokio del programa: cuántos hilos usa y cómo se evita que una
//! `function` pesada deje a los demás flujos sin red ni temporizadores.
//!
//! En tokio, un solo hilo a la vez atiende la red y los temporizadores: el que
//! se duerme el primero cuando no hay trabajo. Si lo que le despierta es una
//! única tarea, la ejecuta él mismo sin avisar a nadie, y si esa tarea es
//! JavaScript que tarda medio segundo, en ese medio segundo no entra ningún
//! mensaje aunque los demás hilos estén libres. Con mucho tráfico no se nota,
//! porque siempre hay otro hilo despierto que toma el relevo.
//!
//! Tokio lo resuelve con `enable_eager_driver_handoff`, que todavía es
//! experimental (`tokio_unstable`). Aquí se hace desde fuera: un hilo aparte
//! despierta a otro cada pocos milisegundos con una tarea vacía, y al volver a
//! dormirse ese es el que se queda atendiendo.

use std::io;
use std::thread;
use std::time::Duration;

use tokio::runtime::{Builder, Handle, Runtime};

/// Lo que puede llegar a tardar el relevo.
const RELIEF_INTERVAL: Duration = Duration::from_millis(5);

/// Hilos por núcleo si no se indica `--hilos`. Una `function` ocupa su hilo
/// mientras ejecuta: con uno por núcleo, tantas funciones pesadas a la vez como
/// núcleos pararían todo. Con más, el sistema operativo reparte los núcleos.
const THREADS_PER_CORE: usize = 4;

/// Hilos como mínimo, para máquinas de uno o dos núcleos.
const MIN_THREADS: usize = 8;

/// Los hilos que se usan si no se indica `--hilos`.
fn default_threads() -> usize {
    let cores = thread::available_parallelism().map_or(1, |n| n.get());
    (cores * THREADS_PER_CORE).max(MIN_THREADS)
}

/// Construye el runtime. Con un hilo, el planificador `current_thread`, que se
/// ahorra el reparto de tareas entre hilos (ver `examples/carga.rs`); con más,
/// `multi_thread`.
pub fn build(threads: Option<usize>) -> io::Result<Runtime> {
    let threads = threads.unwrap_or_else(default_threads);
    if threads == 1 {
        return Builder::new_current_thread().enable_all().build();
    }
    let runtime = Builder::new_multi_thread()
        .worker_threads(threads)
        .enable_all()
        .build()?;
    keep_relieving(runtime.handle().clone())?;
    Ok(runtime)
}

/// Despierta a un hilo del runtime cada [`RELIEF_INTERVAL`], mientras dure el
/// programa.
fn keep_relieving(handle: Handle) -> io::Result<()> {
    thread::Builder::new()
        .name("relevo".to_string())
        .spawn(move || {
            loop {
                thread::sleep(RELIEF_INTERVAL);
                handle.spawn(async {});
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use tokio::runtime::RuntimeFlavor;
    use tokio::time::sleep;

    use super::*;

    /// Un temporizador despierta a una tarea que bloquea su hilo hasta que
    /// salta otro temporizador. Sin relevo, nadie atiende al segundo.
    #[test]
    fn blocked_task_does_not_stop_timers() {
        let runtime = build(Some(4)).unwrap();
        for _ in 0..5 {
            let (release, released) = mpsc::channel();
            let (done, finished) = mpsc::channel();
            runtime.spawn(async move {
                sleep(Duration::from_millis(20)).await;
                let result = released.recv_timeout(Duration::from_secs(5));
                let _ = done.send(result.is_ok());
            });
            runtime.spawn(async move {
                sleep(Duration::from_millis(100)).await;
                let _ = release.send(());
            });
            assert_eq!(finished.recv_timeout(Duration::from_secs(10)), Ok(true));
        }
    }

    #[test]
    fn one_thread_is_current_thread() {
        let runtime = build(Some(1)).unwrap();
        assert_eq!(
            runtime.handle().runtime_flavor(),
            RuntimeFlavor::CurrentThread
        );
        // Todo en el mismo hilo que hace block_on.
        let here = thread::current().id();
        let there = runtime.block_on(async {
            tokio::spawn(async { thread::current().id() })
                .await
                .unwrap()
        });
        assert_eq!(here, there);
    }

    #[test]
    fn several_threads_is_multi_thread() {
        let runtime = build(Some(2)).unwrap();
        assert_eq!(
            runtime.handle().runtime_flavor(),
            RuntimeFlavor::MultiThread
        );
        assert_eq!(runtime.metrics().num_workers(), 2);
    }

    #[test]
    fn default_leaves_spare_threads() {
        let runtime = build(None).unwrap();
        assert_eq!(
            runtime.handle().runtime_flavor(),
            RuntimeFlavor::MultiThread
        );
        let cores = thread::available_parallelism().unwrap().get();
        assert!(runtime.metrics().num_workers() > cores);
        assert!(runtime.metrics().num_workers() >= MIN_THREADS);
    }
}
