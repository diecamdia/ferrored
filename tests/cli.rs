//! Tests del binario `ferrored`: opciones de la línea de órdenes.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::json;

/// Mata el proceso aunque el test falle a medias.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Un inject al arrancar → function que dobla el payload → debug.
fn write_flow(dir: &std::path::Path, tag: &str) -> std::path::PathBuf {
    let flow = json!([
        {"id": "tab", "type": "tab", "label": "CLI"},
        {"id": "in", "type": "inject", "z": "tab", "props": [{"p": "payload"}],
         "repeat": "", "crontab": "", "once": true, "onceDelay": "0.1",
         "payload": "21", "payloadType": "num", "wires": [["fn"]]},
        {"id": "fn", "type": "function", "z": "tab", "func": "msg.payload *= 2;\nreturn msg;",
         "outputs": 1, "wires": [["dbg"]]},
        {"id": "dbg", "type": "debug", "z": "tab", "name": "salida", "active": true,
         "complete": "payload", "targetType": "msg", "wires": []}
    ]);
    let path = dir.join(format!("cli-{}-{tag}.json", std::process::id()));
    std::fs::write(&path, flow.to_string()).unwrap();
    path
}

/// La primera línea de stdout que empieza por `[salida]`, con límite de tiempo.
fn first_debug_line(args: &[&str]) -> String {
    let dir = std::env::temp_dir();
    let flow = write_flow(&dir, &args.join("-"));
    let child = Command::new(env!("CARGO_BIN_EXE_ferrored"))
        .args(args)
        .arg(&flow)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut child = Running(child);
    let stdout = child.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.starts_with("[salida]") {
                let _ = tx.send(line);
                return;
            }
        }
    });
    let line = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("el flujo no imprimió nada");
    let _ = std::fs::remove_file(flow);
    line
}

#[test]
fn runs_a_flow_on_one_thread() {
    assert_eq!(
        first_debug_line(&["--hilos", "1"]),
        "[salida] msg.payload = 42"
    );
}

#[test]
fn runs_a_flow_on_several_threads() {
    assert_eq!(
        first_debug_line(&["--hilos", "3"]),
        "[salida] msg.payload = 42"
    );
}

#[test]
fn rejects_zero_threads() {
    let out = Command::new(env!("CARGO_BIN_EXE_ferrored"))
        .args(["--hilos", "0", "no-existe.json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--hilos"));
}

/// Un fichero de usuarios que no vale no deja la API abierta sin contraseña:
/// el programa no arranca y dice por qué.
#[cfg(feature = "http")]
#[test]
fn rejects_an_invalid_users_file() {
    let dir = std::env::temp_dir();
    let flow = write_flow(&dir, "usuarios");
    let users = dir.join(format!("cli-usuarios-{}.json", std::process::id()));
    std::fs::write(
        &users,
        json!({"type": "credentials", "users": [], "default": {"permissions": "read"}}).to_string(),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ferrored"))
        .args(["--admin", "127.0.0.1:0", "--admin-usuarios"])
        .args([&users, &flow])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(flow);
    let _ = std::fs::remove_file(users);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("anónimo"), "{stderr}");
}
