//! El nodo `exec`, con procesos de verdad.
//!
//! El comportamiento de referencia es el de `90-exec.js` de Node-RED 5.0; los
//! resultados esperados son los que da ese nodo con los mismos comandos.

#![cfg(all(feature = "exec", target_os = "linux"))]

mod common;

use std::fs;
use std::time::{Duration, Instant};

use common::{Arrivals, deploy, try_deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use rustix::process::{getpid, set_child_subreaper};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

/// Lo que se espera, como mucho, a que pase algo.
const LIMIT: Duration = Duration::from_secs(30);

/// Un nodo `exec` con la configuración dada sobre la que trae el editor.
fn exec(config: Value) -> Value {
    let mut node = json!({
        "id": "n", "type": "exec", "z": "tab", "name": "", "command": "", "addpay": "",
        "append": "", "useSpawn": "false", "timer": "", "winHide": false, "oldrc": false,
        "x": 330, "y": 80, "wires": [["out"], ["err"], ["rc"]]
    });
    for (key, value) in config.as_object().unwrap() {
        node[key] = value.clone();
    }
    let sink = |id: &str| json!({"id": id, "type": "sink", "z": "tab", "wires": []});
    json!([
        {"id": "tab", "type": "tab", "label": "Flujo 1"},
        node,
        {"id": "c", "type": "catch", "z": "tab", "scope": null, "wires": [["errores"]]},
        {"id": "e", "type": "status", "z": "tab", "scope": null, "wires": [["estado"]]},
        sink("out"), sink("err"), sink("rc"), sink("estado"), sink("errores")
    ])
}

/// Lo que ha llegado a cada sitio, según se va necesitando.
struct Bench {
    rt: Runtime,
    rx: Arrivals,
    seen: Vec<(String, Msg)>,
}

impl Bench {
    fn new(config: Value) -> Self {
        let (rt, rx) = deploy(exec(config));
        Bench {
            rt,
            rx,
            seen: Vec::new(),
        }
    }

    async fn send(&self, msg: impl Into<Variant>) {
        let Variant::Object(map) = msg.into() else {
            panic!("no es un mensaje");
        };
        self.rt.send("n", Msg::from_object(map)).await.unwrap();
    }

    /// Lo siguiente que llega a un sitio; lo demás se guarda para luego.
    async fn next(&mut self, sink: &str) -> Msg {
        loop {
            if let Some(at) = self.seen.iter().position(|(to, _)| to == sink) {
                return self.seen.remove(at).1;
            }
            let arrival = timeout(LIMIT, self.rx.recv()).await;
            let arrival = arrival.unwrap_or_else(|_| panic!("no llega nada a {sink}"));
            self.seen.push(arrival.unwrap());
        }
    }

    async fn payload(&mut self, sink: &str) -> Value {
        self.next(sink).await.get("payload").unwrap().to_json()
    }

    /// El siguiente estado con texto.
    async fn status(&mut self) -> String {
        loop {
            let msg = self.next("estado").await;
            if let Some(text) = msg.get("status.text").and_then(Variant::as_str) {
                return text.to_string();
            }
        }
    }

    /// El pid del comando que acaba de arrancar.
    async fn pid(&mut self) -> i32 {
        let status = self.status().await;
        status.strip_prefix("pid:").unwrap().parse().unwrap()
    }

    /// Falla si ha llegado algo a alguno de esos sitios.
    fn nothing_in(&mut self, sinks: &[&str]) {
        while let Ok(arrival) = self.rx.try_recv() {
            self.seen.push(arrival);
        }
        for (sink, msg) in &self.seen {
            assert!(!sinks.contains(&sink.as_str()), "{sink}: {msg}");
        }
    }
}

/// Los procesos de un grupo: su pid y su estado (`Z` si es un zombi).
fn members(group: i32) -> Vec<(i32, char)> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/proc").unwrap().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        // «pid (nombre) estado ppid pgrp …»; puede haber terminado ya.
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let fields = stat.rsplit(')').next().unwrap();
        let fields: Vec<&str> = fields.split_whitespace().collect();
        if fields[2].parse() == Ok(group) {
            found.push((pid, fields[0].parse().unwrap()));
        }
    }
    found
}

/// Espera a que el grupo cumpla algo.
async fn until(group: i32, what: &str, test: impl Fn(&[(i32, char)]) -> bool) {
    let start = Instant::now();
    while !test(&members(group)) {
        assert!(start.elapsed() < LIMIT, "{what}: {:?}", members(group));
        sleep(Duration::from_millis(10)).await;
    }
}

/// Hace que este proceso herede a los huérfanos, como el proceso 1 de un
/// contenedor: así se ve si el nodo los recoge.
fn adopt_orphans() {
    set_child_subreaper(Some(getpid())).unwrap();
}

/// Un shell con un proceso en segundo plano y otro en primero.
const FAMILY: &str = "sleep 300 & sleep 300; echo fin";

#[tokio::test]
async fn exec_mode_outputs() {
    let mut bench = Bench::new(json!({"command": " echo a; echo b >&2; exit 3 "}));
    bench.send(variant!({"payload": 1, "topic": "t"})).await;
    let error = json!({"code": 3, "message": "Command failed: echo a; echo b >&2; exit 3\nb\n"});
    for (sink, payload) in [("out", "a\n"), ("err", "b\n")] {
        let msg = bench.next(sink).await;
        assert_eq!(msg.get("payload"), Some(&variant!(payload)));
        assert_eq!(msg.get("rc").unwrap().to_json(), error);
        assert_eq!(msg.get("topic"), Some(&variant!("t")));
    }
    let msg = bench.next("rc").await;
    assert_eq!(msg.get("payload").unwrap().to_json(), error);
    assert_eq!(msg.get("rc"), None);
    assert!(bench.status().await.starts_with("pid:"));
    assert_eq!(bench.status().await, "error:3");
    bench.rt.shutdown().await;
}

#[tokio::test]
async fn exec_mode_success() {
    let mut bench = Bench::new(json!({"command": "printf hola"}));
    bench.send(variant!({"payload": 1})).await;
    let msg = bench.next("out").await;
    assert_eq!(msg.get("payload"), Some(&variant!("hola")));
    assert_eq!(msg.get("rc"), Some(&variant!({"code": 0})));
    assert_eq!(bench.payload("rc").await, json!({"code": 0}));
    bench.nothing_in(&["err", "errores"]);
    bench.rt.shutdown().await;

    // Con el código antiguo no hay tercera salida, salvo que haya un error.
    let mut bench = Bench::new(json!({"command": "exit", "addpay": true, "oldrc": "true"}));
    bench.send(variant!({"payload": 0})).await;
    assert_eq!(bench.next("out").await.get("rc"), None);
    bench.nothing_in(&["rc"]);
    bench.send(variant!({"payload": 4})).await;
    let error = json!({"code": 4, "message": "Command failed: exit 4\n"});
    assert_eq!(bench.payload("rc").await, error);
    bench.rt.shutdown().await;
}

/// La salida es texto si es UTF-8 y, si no, los mismos bytes.
#[tokio::test]
async fn binary_output() {
    for spawn in ["false", "true"] {
        let command = r#"printf "\377\000a""#;
        let mut bench = Bench::new(json!({"command": command, "useSpawn": spawn}));
        bench.send(variant!({"payload": 1})).await;
        assert_eq!(
            bench.next("out").await.get("payload"),
            Some(&Variant::Bytes(vec![0xff, 0, b'a'].into()))
        );
        bench.rt.shutdown().await;
    }
}

#[tokio::test]
async fn message_property_in_the_command() {
    let cases = [
        (
            json!("payload"),
            json!({"payload": {"a": 1}}),
            "[object Object] fin\n",
        ),
        (json!(true), json!({"payload": [1, 2]}), "1,2 fin\n"),
        (
            json!("a.b"),
            json!({"payload": 1, "a": {"b": "x"}}),
            "x fin\n",
        ),
        (json!("nada"), json!({"payload": 1}), "fin\n"),
        (json!(""), json!({"payload": 1}), "fin\n"),
        (json!(false), json!({"payload": 1}), "fin\n"),
    ];
    for (addpay, msg, expected) in cases {
        let config = json!({"command": "echo", "append": " fin ", "addpay": addpay});
        let mut bench = Bench::new(config);
        bench.send(msg).await;
        assert_eq!(bench.payload("out").await, expected, "{addpay}");
        bench.rt.shutdown().await;
    }
    // Un flujo antiguo, sin `addpay`: se añade el payload.
    let mut flow = exec(json!({"command": "echo"}));
    flow[1].as_object_mut().unwrap().remove("addpay");
    let (rt, rx) = deploy(flow);
    let seen = Vec::new();
    let mut bench = Bench { rt, rx, seen };
    bench.send(variant!({"payload": "hola"})).await;
    assert_eq!(bench.payload("out").await, "hola\n");
    bench.rt.shutdown().await;
}

/// Más de 10 MB de salida matan al comando, que no terminaría nunca.
#[tokio::test]
async fn exec_mode_buffer_limit() {
    let mut bench = Bench::new(json!({"command": "yes"}));
    bench.send(variant!({"payload": 1})).await;
    let pid = bench.pid().await;
    let msg = bench.next("out").await;
    let text = msg.get("payload").and_then(Variant::as_str).unwrap();
    assert_eq!(text.len(), 10_000_000);
    assert_eq!(
        bench.payload("rc").await,
        json!({"code": "ERR_CHILD_PROCESS_STDIO_MAXBUFFER",
               "message": "stdout maxBuffer length exceeded"})
    );
    until(pid, "sigue vivo", <[_]>::is_empty).await;
    bench.rt.shutdown().await;
}

#[tokio::test]
async fn spawn_mode() {
    let config = json!({"command": r#"echo "a  b" c"d e" $HOME"#, "useSpawn": "true"});
    let mut bench = Bench::new(config);
    bench.send(variant!({"payload": 1, "topic": "t"})).await;
    // Sin shell: ni variables ni comillas a medias.
    let msg = bench.next("out").await;
    assert_eq!(msg.get("payload"), Some(&variant!("a  b c\"d e\" $HOME\n")));
    assert_eq!(msg.get("topic"), Some(&variant!("t")));
    assert_eq!(bench.payload("rc").await, json!({"code": 0}));
    bench.pid().await;
    assert_eq!(bench.status().await, "rc:0");
    bench.rt.shutdown().await;

    let command = r#"bash -c "echo b >&2; exit 5""#;
    for (oldrc, expected) in [(false, json!({"code": 5})), (true, json!(5))] {
        let config = json!({"command": command, "useSpawn": "true", "oldrc": oldrc});
        let mut bench = Bench::new(config);
        bench.send(variant!({"payload": 1})).await;
        assert_eq!(bench.payload("err").await, "b\n");
        assert_eq!(bench.payload("rc").await, expected);
        bench.nothing_in(&["out"]);
        bench.rt.shutdown().await;
    }
}

/// En modo `spawn` la salida se envía según llega, con el comando en marcha.
#[tokio::test]
async fn spawn_mode_streams() {
    let command = r#"bash -c "echo uno; sleep 300""#;
    let mut bench = Bench::new(json!({"command": command, "useSpawn": "true"}));
    bench.send(variant!({"payload": 1})).await;
    assert_eq!(bench.payload("out").await, "uno\n");
    bench.nothing_in(&["rc"]);
    bench.send(variant!({"kill": true})).await;
    let killed = json!({"code": null, "signal": "SIGTERM"});
    assert_eq!(bench.payload("rc").await, killed);
    bench.rt.shutdown().await;
}

#[tokio::test]
async fn unknown_command() {
    let mut bench = Bench::new(json!({"command": "nada-de-nada", "useSpawn": "true"}));
    bench.send(variant!({"payload": 1})).await;
    assert_eq!(bench.payload("rc").await, json!({"code": -2}));
    assert_eq!(bench.status().await, "rc:-2");
    bench.rt.shutdown().await;

    let mut bench = Bench::new(json!({"command": "nada-de-nada"}));
    bench.send(variant!({"payload": 1})).await;
    assert_eq!(bench.payload("rc").await["code"], 127);
    bench.rt.shutdown().await;
}

#[tokio::test]
async fn errors_reach_catch() {
    for spawn in ["false", "true"] {
        let config = json!({"addpay": "payload", "useSpawn": spawn});
        let mut bench = Bench::new(config);
        for payload in [
            variant!(null),
            variant!("x".repeat(3_000_000)),
            variant!("a\0b"),
        ] {
            let mut msg = variant!({"topic": "t"});
            if let (Variant::Object(map), false) = (&mut msg, payload.is_null()) {
                map.insert("payload".into(), payload);
            }
            bench.send(msg).await;
            let msg = bench.next("errores").await;
            assert_eq!(msg.get("topic"), Some(&variant!("t")));
        }
        bench.send(variant!({"payload": "true"})).await;
        assert_eq!(bench.payload("rc").await, json!({"code": 0}));
        bench.rt.shutdown().await;
    }
}

/// Al vencer el tiempo máximo muere también lo que haya lanzado el shell.
#[tokio::test]
async fn timer_kills_the_group() {
    for spawn in [false, true] {
        let command = if spawn {
            format!("bash -c \"{FAMILY}\"")
        } else {
            FAMILY.to_string()
        };
        let config = json!({"command": command, "timer": "0.5", "useSpawn": spawn.to_string()});
        let mut bench = Bench::new(config);
        bench.send(variant!({"payload": 1})).await;
        let pid = bench.pid().await;
        let result = bench.payload("rc").await;
        assert_eq!(result["code"], Value::Null);
        assert_eq!(result["signal"], "SIGTERM");
        assert_eq!(bench.status().await, "killed");
        until(pid, "sigue vivo", |all| all.iter().all(|(_, s)| *s == 'Z')).await;
        bench.rt.shutdown().await;
    }
}

#[tokio::test]
async fn kill_messages() {
    let mut bench = Bench::new(json!({"command": "sleep", "addpay": "payload"}));
    // Los dos a la vez: el segundo no espera al primero.
    bench.send(variant!({"payload": 300, "topic": "uno"})).await;
    let first = bench.pid().await;
    bench.send(variant!({"payload": 301, "topic": "dos"})).await;
    let second = bench.pid().await;

    // Sin pid y con dos en marcha, o con un pid que no es suyo, no hace nada.
    bench.send(variant!({"kill": "SIGKILL"})).await;
    bench.send(variant!({"kill": "SIGKILL", "pid": 1})).await;
    bench
        .send(variant!({"kill": "SIGNADA", "pid": first}))
        .await;
    let error = bench.next("errores").await;
    let error = error.get("error.message").and_then(Variant::as_str);
    assert!(error.unwrap().contains("SIGNADA"));
    bench.nothing_in(&["rc"]);

    bench
        .send(variant!({"kill": "sigint", "pid": second.to_string()}))
        .await;
    let msg = bench.next("rc").await;
    assert_eq!(msg.get("topic"), Some(&variant!("dos")));
    assert_eq!(msg.get("payload.signal"), Some(&variant!("SIGINT")));
    assert_eq!(msg.get("payload.code"), Some(&variant!(null)));
    // Ahora solo queda uno.
    bench.send(variant!({"kill": "SIGKILL"})).await;
    let msg = bench.next("rc").await;
    assert_eq!(msg.get("topic"), Some(&variant!("uno")));
    assert_eq!(msg.get("payload.signal"), Some(&variant!("SIGKILL")));
    until(first, "sigue vivo", <[_]>::is_empty).await;
    bench.rt.shutdown().await;
}

/// Al parar no queda nada: ni el comando, ni lo que lanzara, ni zombis.
#[tokio::test]
async fn shutdown_kills_everything() {
    adopt_orphans();
    for spawn in [false, true] {
        let command = if spawn {
            format!("bash -c \"{FAMILY}\"")
        } else {
            FAMILY.to_string()
        };
        let config = json!({"command": command, "useSpawn": spawn.to_string()});
        let mut bench = Bench::new(config);
        bench.send(variant!({"payload": 1})).await;
        bench.send(variant!({"payload": 2})).await;
        let pids = [bench.pid().await, bench.pid().await];
        for pid in pids {
            until(pid, "no arranca", |all| all.len() == 3).await;
        }
        let start = Instant::now();
        bench.rt.shutdown().await;
        assert!(start.elapsed() < Duration::from_secs(3), "no basta SIGTERM");
        for pid in pids {
            assert_eq!(members(pid), []);
        }
    }
}

/// Lo que no hace caso a SIGTERM muere con SIGKILL.
#[tokio::test]
async fn shutdown_kills_the_stubborn() {
    adopt_orphans();
    let command = "trap '' TERM; sleep 300 & echo $!; sleep 300; sleep 300";
    let mut bench = Bench::new(json!({"command": command}));
    bench.send(variant!({"payload": 1})).await;
    let pid = bench.pid().await;
    until(pid, "no arranca", |all| all.len() == 3).await;
    bench.rt.shutdown().await;
    assert_eq!(members(pid), []);
}

/// Un programa que el shell deja en segundo plano sigue en marcha cuando el
/// comando termina, pero no cuando se para el nodo.
#[tokio::test]
async fn background_programs_die_with_the_node() {
    adopt_orphans();
    let command = "sleep 300 >/dev/null 2>&1 & echo listo";
    let mut bench = Bench::new(json!({"command": command}));
    bench.send(variant!({"payload": 1})).await;
    let pid = bench.pid().await;
    assert_eq!(bench.payload("out").await, "listo\n");
    assert_eq!(bench.payload("rc").await, json!({"code": 0}));
    until(pid, "no queda solo", |all| all.len() == 1).await;
    // Ya no cuenta como comando en marcha.
    bench.send(variant!({"kill": "SIGKILL"})).await;
    sleep(Duration::from_millis(1500)).await;
    assert!(matches!(members(pid)[..], [(_, 'S')]));
    bench.rt.shutdown().await;
    assert_eq!(members(pid), []);
}

/// Soltar el runtime sin pararlo tampoco deja nada en marcha.
#[tokio::test]
async fn dropping_the_runtime_kills_everything() {
    let mut bench = Bench::new(json!({"command": FAMILY}));
    bench.send(variant!({"payload": 1})).await;
    let pid = bench.pid().await;
    until(pid, "no arranca", |all| all.len() == 3).await;
    drop(bench);
    until(pid, "sigue vivo", |all| all.iter().all(|(_, s)| *s == 'Z')).await;
}

/// Los procesos que terminan se recogen aunque el nodo siga en marcha.
#[tokio::test]
async fn finished_commands_leave_no_zombies() {
    adopt_orphans();
    let mut bench = Bench::new(json!({"command": "(sleep 0.2 >/dev/null 2>&1 &) ; :"}));
    let mut pids = Vec::new();
    for _ in 0..20 {
        bench.send(variant!({"payload": 1})).await;
        pids.push(bench.pid().await);
        bench.next("rc").await;
    }
    for pid in pids {
        until(pid, "queda un zombi", <[_]>::is_empty).await;
    }
    bench.rt.shutdown().await;
}

#[test]
fn wrong_configuration_fails_to_deploy() {
    for config in [
        json!({"timer": "pronto"}),
        json!({"timer": -1}),
        json!({"useSpawn": "quizá"}),
        json!({"oldrc": 7}),
        json!({"winHide": "no"}),
        json!({"addpay": 7}),
        json!({"addpay": "a["}),
    ] {
        assert!(try_deploy(exec(config.clone())).is_err(), "{config}");
    }
}
