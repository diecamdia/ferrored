//! Nodos TCP contra sockets reales en 127.0.0.1.

mod common;

use std::time::Duration;

use common::{Arrivals, deploy, try_deploy};
use ferrored::{Bytes, Msg, Variant, variant};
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
