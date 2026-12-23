//! Nodos TCP contra sockets reales en 127.0.0.1.

mod common;

use std::time::Duration;

use common::{Arrivals, deploy, try_deploy};
use ferrored::nodes::tcp::{self, TcpSettings};
use ferrored::{Bytes, Flow, Msg, Runtime, Variant, variant};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(5);

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

async fn next(rx: &mut Arrivals) -> Msg {
    timeout(WAIT, rx.recv()).await.expect("no llegó ningún mensaje").expect("canal cerrado").1
}

async fn quiet(rx: &mut Arrivals) {
    let extra = timeout(Duration::from_millis(300), rx.recv()).await;
    assert!(extra.is_err(), "llegó un mensaje inesperado: {extra:?}");
}

/// Conecta, reintentando mientras el nodo aún no escucha.
async fn connect(port: u16) -> TcpStream {
    for _ in 0..50 {
        if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)).await {
            return stream;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("no se pudo conectar al puerto {port}");
}

async fn read_exact(stream: &mut TcpStream, n: usize) -> Vec<u8> {
    let mut buf = vec![0; n];
    timeout(WAIT, stream.read_exact(&mut buf)).await.expect("no llegó respuesta").unwrap();
    buf
}

#[tokio::test]
async fn tcp_in_server_splits_lines_and_replies() {
    let port = free_port();
    let (_rt, mut rx) = deploy(json!([
        {"id": "in", "type": "tcp in", "server": "server", "host": "", "port": port.to_string(),
         "datamode": "stream", "datatype": "utf8", "newline": "\\n", "topic": "lineas", "trim": true,
         "base64": false, "tls": "", "wires": [["out", "eco"]]},
        {"id": "eco", "type": "tcp out", "beserver": "reply", "host": "", "port": "", "base64": false,
         "end": false, "tls": "", "wires": []},
        {"id": "out", "type": "sink", "wires": []}
    ]));

    let mut client = connect(port).await;
    client.write_all(b"uno\ndos\ntr").await.unwrap();
    client.write_all("és ñ\n".as_bytes()).await.unwrap();

    let local = client.local_addr().unwrap();
    for expected in ["uno\n", "dos\n", "trés ñ\n"] {
        let msg = next(&mut rx).await;
        assert_eq!(msg.get("payload"), Some(&variant!(expected)));
        assert_eq!(msg.get("topic"), Some(&variant!("lineas")));
        assert_eq!(msg.get("ip"), Some(&variant!("127.0.0.1")));
        assert_eq!(msg.get("port"), Some(&variant!(local.port())));
        assert_eq!(msg.get("_session.type"), Some(&variant!("tcp")));
    }
    // El tcp out en modo respuesta devuelve cada línea por la misma conexión.
    let echoed = read_exact(&mut client, "uno\ndos\ntrés ñ\n".len()).await;
    assert_eq!(echoed, "uno\ndos\ntrés ñ\n".as_bytes());
}

#[tokio::test]
async fn tcp_in_single_mode_emits_buffer_on_close() {
    let port = free_port();
    let (_rt, mut rx) = deploy(json!([
        {"id": "in", "type": "tcp in", "server": "server", "port": port, "datamode": "single",
         "datatype": "buffer", "newline": "", "topic": "", "wires": [["out"]]},
        {"id": "out", "type": "sink", "wires": []}
    ]));

    let mut client = connect(port).await;
    client.write_all(&[0, 1, 2]).await.unwrap();
    sleep(Duration::from_millis(50)).await;
    client.write_all(&[255]).await.unwrap();
    quiet(&mut rx).await;
    client.shutdown().await.unwrap();

    let msg = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&Variant::bytes(vec![0u8, 1, 2, 255])));
    assert_eq!(msg.get("topic"), Some(&variant!("")));
}

#[tokio::test]
async fn tcp_in_client_receives_base64() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (_rt, mut rx) = deploy(json!([
        {"id": "in", "type": "tcp in", "server": "client", "host": "127.0.0.1", "port": port,
         "datamode": "stream", "datatype": "base64", "topic": "t", "wires": [["out"]]},
        {"id": "out", "type": "sink", "wires": []}
    ]));

    let (mut socket, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    socket.write_all(b"hola").await.unwrap();
    let msg = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!("aG9sYQ==")));
    assert_eq!(msg.get("ip"), None, "en modo cliente no hay ip ni port");
}

#[tokio::test]
async fn tcp_out_client_writes_and_ends() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (rt, _rx) = deploy(json!([
        {"id": "out", "type": "tcp out", "beserver": "client", "host": "127.0.0.1", "port": port.to_string(),
         "base64": true, "end": true, "tls": "", "wires": []}
    ]));

    let (mut socket, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    sleep(Duration::from_millis(50)).await;
    rt.send("out", Msg::with_payload("aG9sYQ==")).await.unwrap();
    let mut received = Vec::new();
    timeout(WAIT, socket.read_to_end(&mut received)).await.unwrap().unwrap();
    assert_eq!(received, b"hola", "base64 decodificado y conexión cerrada por `end`");

    // Tras cerrar, vuelve a conectar enseguida.
    let (mut socket, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    sleep(Duration::from_millis(50)).await;
    rt.send("out", Msg::with_payload(Variant::bytes(&b"\x00\xff"[..]))).await.unwrap();
    assert_eq!(read_exact(&mut socket, 2).await, [0, 255]);
}

#[tokio::test]
async fn tcp_out_server_broadcasts() {
    let port = free_port();
    let (rt, _rx) = deploy(json!([
        {"id": "out", "type": "tcp out", "beserver": "server", "host": "", "port": port,
         "base64": false, "end": false, "wires": []}
    ]));

    let mut a = connect(port).await;
    let mut b = connect(port).await;
    sleep(Duration::from_millis(100)).await;
    rt.send("out", Msg::with_payload(variant!({"n": 1}))).await.unwrap();
    rt.send("out", Msg::with_payload(42)).await.unwrap();
    // Los objetos se escriben como JSON (Node-RED escribiría «[object Object]»).
    let expected = "{\"n\":1}42";
    for socket in [&mut a, &mut b] {
        assert_eq!(read_exact(socket, expected.len()).await, expected.as_bytes());
    }
}

/// Servidor de pruebas: por cada conexión, responde a lo que lee con `answer`.
async fn fake_server(answer: fn(&[u8]) -> Vec<u8>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut buf = vec![0; 1024];
                while let Ok(n) = socket.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let reply = answer(&buf[..n]);
                    if socket.write_all(&reply).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}

#[tokio::test]
async fn tcp_request_until_char() {
    let port = fake_server(|data| {
        let mut reply = data.to_ascii_uppercase();
        reply.extend_from_slice(b"\nsobra");
        reply
    })
    .await;
    let (rt, mut rx) = deploy(json!([
        {"id": "req", "type": "tcp request", "server": "127.0.0.1", "port": port.to_string(),
         "out": "char", "ret": "string", "splitc": "\\n", "newline": "", "trim": false, "tls": "",
         "wires": [["out"]]},
        {"id": "out", "type": "sink", "wires": []}
    ]));

    let mut request = Msg::with_payload("hola");
    request.set("topic", "t").unwrap();
    rt.send("req", request).await.unwrap();
    rt.send("req", Msg::with_payload(7)).await.unwrap();

    let msg = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!("HOLA\n")));
    assert_eq!(msg.get("topic"), Some(&variant!("t")), "conserva el resto del mensaje");
    let msg = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!("7\n")));
}

#[tokio::test]
async fn tcp_request_count_and_time_with_host_from_msg() {
    let port = fake_server(|data| data.iter().rev().copied().collect()).await;
    let (rt, mut rx) = deploy(json!([
        {"id": "count", "type": "tcp request", "server": "", "port": "", "out": "count", "ret": "buffer",
         "splitc": "3", "wires": [["out"]]},
        {"id": "time", "type": "tcp request", "server": "127.0.0.1", "port": port, "out": "time",
         "ret": "buffer", "splitc": "100", "wires": [["out"]]},
        {"id": "out", "type": "sink", "wires": []}
    ]));

    let mut request = Msg::with_payload(Variant::bytes(&b"abcde"[..]));
    request.set("host", "127.0.0.1").unwrap();
    request.set("port", u64::from(port)).unwrap();
    rt.send("count", request).await.unwrap();
    let msg = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&Variant::bytes(&b"edc"[..])));

    rt.send("time", Msg::with_payload("xyz")).await.unwrap();
    let msg = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&Variant::Bytes(Bytes::from_static(b"zyx"))));
}

#[tokio::test]
async fn tcp_request_reports_connection_errors() {
    let port = free_port();
    let (rt, mut rx) = deploy(json!([
        {"id": "req", "type": "tcp request", "server": "127.0.0.1", "port": port, "out": "time",
         "splitc": "0", "wires": [[]]},
        {"id": "c", "type": "catch", "scope": null, "wires": [["out"]]},
        {"id": "out", "type": "sink", "wires": []}
    ]));
    rt.send("req", Msg::with_payload("hola")).await.unwrap();
    let msg = next(&mut rx).await;
    let text = msg.get("error.message").and_then(Variant::as_str).unwrap();
    assert!(text.contains(&format!("127.0.0.1:{port}")), "{text}");
    assert_eq!(msg.get("payload"), Some(&variant!("hola")));
}

#[test]
fn unsupported_options_fail_at_deploy() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let err = try_deploy(json!([
        {"id": "in", "type": "tcp in", "server": "server", "port": 1, "tls": "tls1", "wires": []}
    ]))
    .err()
    .unwrap();
    assert!(format!("{err:#}").contains("TLS"), "{err:#}");

    let err = try_deploy(json!([
        {"id": "out", "type": "tcp out", "beserver": "client", "host": "", "port": 1, "wires": []}
    ]))
    .err()
    .unwrap();
    assert!(format!("{err:#}").contains("host"), "{err:#}");
}

/// Sin la feature `tls`, un nodo con `tls-config` falla al desplegar (con
/// ella lo prueba tests/tls.rs).
#[cfg(not(feature = "tls"))]
#[test]
fn tls_needs_the_feature() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let tls = json!({"id": "tls", "type": "tls-config", "cert": "", "key": "", "ca": "", "certname": "",
                     "keyname": "", "caname": "", "servername": "", "verifyservercert": true, "alpnprotocol": ""});
    for node in [
        json!({"id": "n", "type": "tcp in", "server": "server", "port": "1", "tls": "tls", "wires": []}),
        json!({"id": "n", "type": "tcp out", "beserver": "client", "host": "localhost", "port": "1",
               "tls": "tls", "wires": []}),
        json!({"id": "n", "type": "tcp request", "server": "localhost", "port": "1", "out": "time",
               "tls": "tls", "wires": []}),
    ] {
        let err = try_deploy(json!([tls.clone(), node])).err().unwrap();
        assert!(format!("{err:#}").contains("feature «tls»"), "{err:#}");
    }
}

// ---------------------------------------------------------------------------
// Tope de lo que acumula un `tcp in` por conexión (`--tcp-limite`)

/// Despliega con este tope, en bytes, para los `tcp in`.
fn deploy_with_limit(max_pending: usize, flow: serde_json::Value) -> (Runtime, Arrivals) {
    let (mut registry, rx) = common::registry();
    tcp::register(&mut registry, TcpSettings { max_pending });
    let flow = Flow::from_json(&flow.to_string()).unwrap();
    (Runtime::start(&flow, &registry).unwrap(), rx)
}

/// Un `tcp in` servidor hacia el sink `out`, con un `catch` hacia `err`.
fn limited_server(port: u16, datamode: &str, datatype: &str, newline: &str) -> serde_json::Value {
    json!([
        {"id": "in", "type": "tcp in", "server": "server", "host": "", "port": port.to_string(),
         "datamode": datamode, "datatype": datatype, "newline": newline, "topic": "t", "trim": false,
         "base64": false, "tls": "", "wires": [["out"]]},
        {"id": "c", "type": "catch", "scope": null, "uncaught": false, "wires": [["err"]]},
        {"id": "out", "type": "sink", "wires": []},
        {"id": "err", "type": "sink", "wires": []}
    ])
}

async fn assert_closed(stream: &mut TcpStream) {
    let mut buf = [0; 16];
    let read = timeout(WAIT, stream.read(&mut buf)).await.expect("la conexión sigue abierta");
    // Con datos nuestros sin leer, el sistema cierra con un RST en vez de un FIN.
    assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
}

/// El aviso del tope: qué conexión era, sin lo acumulado.
fn assert_limit_error(id: &str, msg: &Msg, client: std::net::SocketAddr) {
    assert_eq!(id, "err", "{msg:?}");
    let text = msg.get("error.message").and_then(Variant::as_str).unwrap();
    assert!(text.contains("tope de 1000 bytes") && text.contains(&client.to_string()), "{text}");
    assert_eq!(msg.get("error.source.id"), Some(&variant!("in")));
    assert_eq!(msg.get("payload"), None);
    assert_eq!(msg.get("port"), Some(&variant!(client.port())));
    assert_eq!(msg.get("_session.type"), Some(&variant!("tcp")));
}

async fn next_with_id(rx: &mut Arrivals) -> (String, Msg) {
    timeout(WAIT, rx.recv()).await.expect("no llegó ningún mensaje").expect("canal cerrado")
}

#[tokio::test]
async fn tcp_in_single_mode_closes_over_the_limit() {
    let port = free_port();
    let (_rt, mut rx) = deploy_with_limit(1000, limited_server(port, "single", "buffer", ""));

    let mut client = connect(port).await;
    let mut other = connect(port).await;
    other.write_all(&[7; 1000]).await.unwrap();
    client.write_all(&[1; 600]).await.unwrap();
    client.write_all(&[2; 401]).await.unwrap();
    assert_closed(&mut client).await;
    let (id, msg) = next_with_id(&mut rx).await;
    assert_limit_error(&id, &msg, client.local_addr().unwrap());

    // El tope es por conexión y justo en él no salta: la otra sigue.
    other.shutdown().await.unwrap();
    let (id, msg) = next_with_id(&mut rx).await;
    assert_eq!(id, "out");
    assert_eq!(msg.get("payload"), Some(&Variant::bytes(vec![7u8; 1000])));
    quiet(&mut rx).await;
}

#[tokio::test]
async fn tcp_in_lines_close_over_the_limit() {
    let port = free_port();
    let (_rt, mut rx) = deploy_with_limit(1000, limited_server(port, "stream", "utf8", "\\r\\n"));

    // Muchas líneas seguidas suman más que el tope, pero cada una cabe.
    let mut client = connect(port).await;
    let line = "x".repeat(1000);
    client.write_all(format!("{line}\r\n").repeat(20).as_bytes()).await.unwrap();
    for _ in 0..20 {
        let (id, msg) = next_with_id(&mut rx).await;
        assert_eq!(id, "out", "{msg:?}");
        assert_eq!(msg.get("payload"), Some(&variant!(line.as_str())));
    }

    // La línea completa sale; la que se pasa cierra la conexión.
    client.write_all(format!("fin\r\n{}", "y".repeat(1001)).as_bytes()).await.unwrap();
    let (id, msg) = next_with_id(&mut rx).await;
    assert_eq!((id.as_str(), msg.get("payload")), ("out", Some(&variant!("fin"))));
    let (id, msg) = next_with_id(&mut rx).await;
    assert_limit_error(&id, &msg, client.local_addr().unwrap());
    assert_closed(&mut client).await;
    quiet(&mut rx).await;
}

#[tokio::test]
async fn tcp_in_without_separator_has_no_limit() {
    let port = free_port();
    let (_rt, mut rx) = deploy_with_limit(10, limited_server(port, "stream", "buffer", ""));
    let mut client = connect(port).await;
    client.write_all(&[5; 5000]).await.unwrap();
    let mut received = 0;
    while received < 5000 {
        let (id, msg) = next_with_id(&mut rx).await;
        assert_eq!(id, "out", "{msg:?}");
        received += msg.get("payload").and_then(Variant::as_bytes).unwrap().len();
    }
    assert_eq!(received, 5000);
}

/// En modo cliente, tras pasarse del tope no se vuelve a conectar enseguida
/// (el otro extremo mandaría lo mismo en bucle), sino con la espera larga.
#[tokio::test]
async fn tcp_in_client_waits_before_reconnecting_over_the_limit() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut flow = limited_server(port, "single", "utf8", "");
    flow[0]["server"] = json!("client");
    flow[0]["host"] = json!("127.0.0.1");
    let (_rt, mut rx) = deploy_with_limit(1000, flow);

    let (mut socket, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    socket.write_all(&[b'a'; 1001]).await.unwrap();
    assert_closed(&mut socket).await;
    let (id, msg) = next_with_id(&mut rx).await;
    assert_eq!(id, "err");
    assert!(msg.get("error.message").and_then(Variant::as_str).unwrap().contains("tope"), "{msg:?}");
    let again = timeout(Duration::from_millis(500), listener.accept()).await;
    assert!(again.is_err(), "ha vuelto a conectar enseguida");
}

/// `tcp out` en modo respuesta y `tcp request` no acumulan con ese tope.
#[tokio::test]
async fn the_limit_does_not_affect_replies_or_requests() {
    let port = free_port();
    let (rt, mut rx) = deploy_with_limit(10, json!([
        {"id": "in", "type": "tcp in", "server": "server", "port": port, "datamode": "stream",
         "datatype": "utf8", "newline": "\\n", "trim": false, "wires": [["big"]]},
        {"id": "big", "type": "change", "rules": [{"t": "set", "p": "payload", "pt": "msg",
         "to": format!("{}\n", "z".repeat(5000)), "tot": "str"}], "wires": [["reply"]]},
        {"id": "reply", "type": "tcp out", "beserver": "reply", "wires": []},
        {"id": "req", "type": "tcp request", "server": "127.0.0.1", "port": port, "out": "char",
         "ret": "string", "splitc": "\\n", "wires": [["out"]]},
        {"id": "sit", "type": "tcp request", "server": "127.0.0.1", "port": port, "out": "sit",
         "ret": "string", "splitc": "0", "newline": "\\n", "trim": true, "wires": [["out"]]},
        {"id": "out", "type": "sink", "wires": []}
    ]));
    drop(connect(port).await);
    for node in ["req", "sit"] {
        rt.send(node, Msg::with_payload("hola\n")).await.unwrap();
        let msg = next(&mut rx).await;
        assert_eq!(msg.get("payload"), Some(&variant!(format!("{}\n", "z".repeat(5000)))), "{node}");
    }
}
