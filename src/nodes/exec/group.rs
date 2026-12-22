//! Los procesos en marcha del nodo `exec`. Cada comando va en su propio grupo
//! de procesos, y las señales se mandan al grupo: llegan también a los
//! procesos que haya lanzado el shell.
//!
//! Mientras quede alguien en un grupo, el sistema no reutiliza su número. Por
//! eso se deja de vigilar en cuanto se vacía: una señal tardía podría
//! llegarle a otro.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rustix::process::{
    Pid, Signal, WaitOptions, kill_process_group, test_kill_process_group, waitpgid,
};
use tokio_util::sync::CancellationToken;

/// Cada cuánto se mira si ya ha terminado lo que un comando dejó en marcha.
const WATCH_INTERVAL: Duration = Duration::from_secs(1);

/// Lo mismo, cuando el nodo se está parando.
const CLOSING_INTERVAL: Duration = Duration::from_millis(10);

/// Los nombres de las señales, como los de Node.js.
const SIGNALS: [(&str, Signal); 29] = [
    ("SIGHUP", Signal::Hup),
    ("SIGINT", Signal::Int),
    ("SIGQUIT", Signal::Quit),
    ("SIGILL", Signal::Ill),
    ("SIGTRAP", Signal::Trap),
    ("SIGABRT", Signal::Abort),
    ("SIGBUS", Signal::Bus),
    ("SIGFPE", Signal::Fpe),
    ("SIGKILL", Signal::Kill),
    ("SIGUSR1", Signal::Usr1),
    ("SIGSEGV", Signal::Segv),
    ("SIGUSR2", Signal::Usr2),
    ("SIGPIPE", Signal::Pipe),
    ("SIGALRM", Signal::Alarm),
    ("SIGTERM", Signal::Term),
    ("SIGCHLD", Signal::Child),
    ("SIGCONT", Signal::Cont),
    ("SIGSTOP", Signal::Stop),
    ("SIGTSTP", Signal::Tstp),
    ("SIGTTIN", Signal::Ttin),
    ("SIGTTOU", Signal::Ttou),
    ("SIGURG", Signal::Urg),
    ("SIGXCPU", Signal::Xcpu),
    ("SIGXFSZ", Signal::Xfsz),
    ("SIGVTALRM", Signal::Vtalarm),
    ("SIGPROF", Signal::Prof),
    ("SIGWINCH", Signal::Winch),
    ("SIGIO", Signal::Io),
    ("SIGSYS", Signal::Sys),
];

/// La señal que tiene ese nombre.
pub(super) fn signal_by_name(name: &str) -> Option<Signal> {
    let found = SIGNALS.iter().find(|(known, _)| *known == name);
    found.map(|(_, signal)| *signal)
}

/// El nombre de una señal por su número.
pub(super) fn signal_name(number: i32) -> String {
    let found = SIGNALS.iter().find(|(_, known)| *known as i32 == number);
    found.map_or_else(|| format!("SIG{number}"), |(name, _)| name.to_string())
}

/// Los grupos de procesos del nodo.
#[derive(Default)]
pub(super) struct Groups {
    /// Por el pid de su comando, si este sigue en marcha. Cuando termina
    /// puede quedar en el grupo algo que dejara en segundo plano.
    running: Mutex<BTreeMap<i32, bool>>,
    /// El nodo se está parando.
    pub(super) closing: CancellationToken,
}

impl Groups {
    fn map(&self) -> MutexGuard<'_, BTreeMap<i32, bool>> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Los pid de los comandos en marcha.
    pub(super) fn commands(&self) -> Vec<i32> {
        let map = self.map();
        map.iter().filter(|(_, on)| **on).map(|(p, _)| *p).collect()
    }

    /// Manda una señal al grupo de un comando, si todavía se vigila.
    pub(super) fn signal(&self, pid: i32, signal: Signal) {
        // Con el cerrojo cogido, el grupo no puede dejar de vigilarse.
        if self.map().contains_key(&pid) {
            send(pid, signal);
        }
    }

    pub(super) fn signal_all(&self, signal: Signal) {
        for pid in self.map().keys() {
            send(*pid, signal);
        }
    }

    /// Espera a que no quede ningún grupo.
    pub(super) async fn finished(&self) {
        while !self.map().is_empty() {
            tokio::time::sleep(CLOSING_INTERVAL).await;
        }
    }
}

fn send(pid: i32, signal: Signal) {
    if let Some(pid) = Pid::from_raw(pid) {
        // Solo falla si ya no queda nadie a quien mandársela.
        let _ = kill_process_group(pid, signal);
    }
}

/// El grupo de un comando. Al soltarlo muere todo lo que quede en él: así no
/// sobrevive nada aunque el runtime se suelte sin parar los nodos.
pub(super) struct Group {
    pub(super) pid: i32,
    groups: Arc<Groups>,
}

impl Group {
    /// Empieza a vigilar el grupo de un comando recién lanzado.
    pub(super) fn new(pid: i32, groups: &Arc<Groups>) -> Self {
        groups.map().insert(pid, true);
        Group {
            pid,
            groups: groups.clone(),
        }
    }

    pub(super) fn signal(&self, signal: Signal) {
        self.groups.signal(self.pid, signal);
    }

    /// El comando ha terminado: ya no se le puede mandar un `msg.kill`, y si
    /// no ha dejado nada en marcha, se deja de vigilar el grupo.
    pub(super) fn command_finished(&self) {
        let occupied = self.occupied();
        let mut map = self.groups.map();
        if occupied {
            map.insert(self.pid, false);
        } else {
            map.remove(&self.pid);
        }
    }

    /// Espera a que termine lo que el comando dejara en segundo plano.
    pub(super) async fn emptied(self) {
        while self.groups.map().contains_key(&self.pid) {
            tokio::select! {
                _ = tokio::time::sleep(WATCH_INTERVAL) => {}
                _ = self.groups.closing.cancelled() => {
                    tokio::time::sleep(CLOSING_INTERVAL).await;
                }
            }
            self.command_finished();
        }
    }

    fn occupied(&self) -> bool {
        let Some(pid) = Pid::from_raw(self.pid) else {
            return false;
        };
        // Los huérfanos los hereda el proceso 1. Si es este (en un
        // contenedor), hay que recogerlos para que no queden como zombis.
        while let Ok(Some(_)) = waitpgid(pid, WaitOptions::NOHANG) {}
        test_kill_process_group(pid).is_ok()
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if self.groups.map().remove(&self.pid).is_some() {
            send(self.pid, Signal::Kill);
        }
    }
}
