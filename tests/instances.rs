//! `--instancias`: varios procesos con una orden, de verdad.
#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const LIMIT: Duration = Duration::from_secs(30);

/// El vigilante, lo que escribe y su carpeta. Al soltarlo, para.
struct Running {
    child: Child,
    lines: Arc<Mutex<Vec<String>>>,
    dir: PathBuf,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn folder(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ferrored-vigilante-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, name: &str, json: &Value) {
    std::fs::write(dir.join(name), json.to_string()).unwrap();
}

/// Al arrancar apunta en el contexto cuántas veces lo ha hecho y lo escribe.
fn counter() -> Value {
    json!([
        {"id": "t", "type": "tab"},
        {"id": "i", "type": "inject", "z": "t", "props": [], "repeat": "", "once": true, "onceDelay": 0, "wires": [["f"]]},
        {"id": "f", "type": "function", "z": "t", "outputs": 1, "wires": [["d"]],
         "func": "const n = (global.get('n') ?? 0) + 1; global.set('n', n); msg.payload = `${env.get('ZONA')} ${n}`; return msg;"},
        {"id": "d", "type": "debug", "z": "t", "name": "", "active": true, "complete": "payload", "targetType": "msg", "wires": []}
    ])
}

fn start(dir: PathBuf, instances: Value) -> Running {
    write(&dir, "instancias.json", &instances);
    let mut child = Command::new(env!("CARGO_BIN_EXE_ferrored"))
        .arg("--instancias")
        .arg(dir.join("instancias.json"))
        .env("NO_COLOR", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = Arc::new(Mutex::new(Vec::new()));
    let out: Box<dyn std::io::Read + Send> = Box::new(child.stdout.take().unwrap());
    for source in [out, Box::new(child.stderr.take().unwrap())] {
        let lines = lines.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(source).lines().map_while(Result::ok) {
                lines.lock().unwrap().push(line);
            }
        });
    }
    Running { child, lines, dir }
}

impl Running {
    fn log(&self) -> String {
        self.lines.lock().unwrap().join("\n")
    }

    /// Las líneas con ese texto, cuando ya hay al menos `count`.
    fn wait_for(&self, text: &str, count: usize) -> Vec<String> {
        let start = Instant::now();
        loop {
            let found: Vec<String> = self
                .lines
                .lock()
                .unwrap()
                .iter()
                .filter(|line| line.contains(text))
                .cloned()
                .collect();
            if found.len() >= count {
                return found;
            }
            assert!(
                start.elapsed() < LIMIT,
                "no sale {count} veces «{text}»:\n{}",
                self.log()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// El proceso de una instancia, en su arranque número `count`.
    fn pid(&self, name: &str, count: usize) -> u32 {
        let lines = self.wait_for(&format!("«{name}» arranca, proceso "), count);
        lines[count - 1]
            .rsplit(' ')
            .next()
            .unwrap()
            .parse()
            .unwrap()
    }

    fn wait(&mut self) -> Option<i32> {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code();
            }
            assert!(start.elapsed() < LIMIT, "no termina:\n{}", self.log());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn context(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }
}

fn signal(name: &str, pid: u32) {
    assert!(
        Command::new("kill")
            .args([name, &pid.to_string()])
            .status()
            .unwrap()
            .success()
    );
}

fn is_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

fn two(tag: &str) -> Running {
    let dir = folder(tag);
    write(&dir, "a.json", &counter());
    write(&dir, "b.json", &counter());
    start(
        dir,
        json!({
            "comunes": {"hilos": 1, "entorno": {"ZONA": "norte"}},
            "instancias": [
                {"nombre": "a", "flujos": "a.json", "contexto": "a.ctx"},
                {"nombre": "larga", "flujos": "b.json", "contexto": "b.ctx", "entorno": {"ZONA": "s3creta"}},
                {"nombre": "apagada", "flujos": "no.json", "admin": "127.0.0.1:0", "activa": false}
            ]
        }),
    )
}

#[test]
fn one_that_dies_comes_back_and_the_other_does_not_notice() {
    let mut running = two("vuelve");
    let first = running.wait_for("norte", 1);
    // Los nombres, con el mismo ancho.
    assert_eq!(first, ["a     | [debug:d] msg.payload = \"norte 1\""]);
    running.wait_for("larga | [debug:d] msg.payload = \"s3creta 1", 1);
    let other = running.pid("larga", 1);
    signal("-KILL", running.pid("a", 1));
    running.wait_for("a     | [debug:d] msg.payload = \"norte", 2);
    assert_ne!(running.pid("a", 2), running.pid("a", 1));
    assert!(is_alive(other));

    // La tabla; las variables, ni en los argumentos ni en lo que escribe el vigilante.
    let log = running.log();
    assert!(
        log.contains("INSTANCIA  DIRECCIÓN  FLUJOS") && !log.contains("apagada"),
        "{log}"
    );
    assert!(
        !log.lines()
            .any(|line| line.contains("s3creta") && !line.starts_with("larga | [debug:d]")),
        "{log}"
    );
    let args = Command::new("ps")
        .args(["-o", "args=", "-p", &other.to_string()])
        .output()
        .unwrap();
    let args = String::from_utf8_lossy(&args.stdout).into_owned();
    assert!(
        args.contains("b.json") && !args.contains("s3creta"),
        "{args}"
    );

    // La parada guarda el contexto de las dos.
    signal("-TERM", running.child.id());
    assert_eq!(running.wait(), Some(0));
    assert!(!is_alive(other));
    assert!(
        running.context("b.ctx").contains("\"n\": 1")
            || running.context("b.ctx").contains("\"n\":1"),
        "{}",
        running.context("b.ctx")
    );
    assert_eq!(running.wait_for("se ha parado", 1).len(), 1);
}

#[test]
fn without_the_supervisor_none_is_left_behind() {
    let mut running = two("huerfanas");
    running.wait_for("norte 1", 1);
    running.wait_for("s3creta 1", 1);
    let pids = [running.pid("a", 1), running.pid("larga", 1)];
    running.child.kill().unwrap();
    running.child.wait().unwrap();
    let start = Instant::now();
    while pids.iter().any(|pid| is_alive(*pid)) {
        assert!(start.elapsed() < LIMIT, "siguen vivas");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Han parado con orden.
    for name in ["a.ctx", "b.ctx"] {
        assert!(
            running.context(name).contains("\"n\""),
            "{name}: {:?}",
            running.context(name)
        );
    }
}

#[test]
fn one_that_cannot_start_stays_down_and_says_why() {
    let dir = folder("parada");
    write(
        &dir,
        "a.json",
        &json!([{"id": "t", "type": "tab"}, {"id": "f", "type": "function", "z": "t", "func": "return {", "wires": []}]),
    );
    let mut running = start(
        dir,
        json!({"instancias": [{"nombre": "mala", "flujos": "a.json"}]}),
    );
    // Se reintenta unas pocas veces, y al no quedar ninguna termina con error.
    assert_eq!(running.wait(), Some(1));
    let last = running.wait_for("«mala» no arranca y se queda parada", 1);
    assert!(last[0].contains("no se pudo desplegar"), "{last:?}");
    assert_eq!(running.wait_for("«mala» arranca, proceso", 4).len(), 4);
    running.wait_for("no queda ninguna instancia en marcha", 1);
}

#[test]
fn a_file_with_errors_starts_nothing() {
    let dir = folder("errores");
    write(&dir, "a.json", &counter());
    let mut running = start(
        dir,
        json!({"instancias": [{"nombre": "a", "flujos": "a.json"}, {"nombre": "a", "flujos": "a.json", "hilo": 1}]}),
    );
    assert_eq!(running.wait(), Some(2));
    running.wait_for("opción desconocida «hilo»", 1);
    running.wait_for("hay otra instancia con ese nombre", 1);
    assert!(!running.log().contains("arranca, proceso"));
}

#[test]
#[cfg(feature = "http")]
fn each_one_answers_on_its_port() {
    use std::io::{Read, Write};
    let dir = folder("puertos");
    let flows = json!([
        {"id": "t", "type": "tab"},
        {"id": "h", "type": "http in", "z": "t", "url": "/zona", "method": "get", "wires": [["f"]]},
        {"id": "f", "type": "function", "z": "t", "outputs": 1, "func": "msg.payload = env.get('ZONA'); return msg;", "wires": [["r"]]},
        {"id": "r", "type": "http response", "z": "t", "wires": []}
    ]);
    // Dos puertos libres a la vez, para que sean distintos.
    let free = [0; 2].map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    let ports = free
        .each_ref()
        .map(|listener| listener.local_addr().unwrap().port());
    drop(free);
    let mut list = Vec::new();
    for (name, port) in ["norte", "sur"].iter().zip(ports) {
        write(&dir, &format!("{name}.json"), &flows);
        list.push(json!({"nombre": name, "flujos": format!("{name}.json"), "http": format!("127.0.0.1:{port}"), "entorno": {"ZONA": name}}));
    }
    let running = start(dir, json!({"instancias": list}));
    for (name, port) in ["norte", "sur"].iter().zip(ports) {
        running.wait_for(&format!("http://127.0.0.1:{port}/"), 1);
        let start = Instant::now();
        let answer = loop {
            if let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) {
                stream
                    .write_all(
                        b"GET /zona HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
                    )
                    .unwrap();
                let mut answer = String::new();
                stream.read_to_string(&mut answer).unwrap();
                break answer;
            }
            assert!(start.elapsed() < LIMIT, "{}", running.log());
            std::thread::sleep(Duration::from_millis(50));
        };
        assert!(
            answer.starts_with("HTTP/1.1 200") && answer.ends_with(name),
            "{answer}"
        );
    }
}
