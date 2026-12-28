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
// Tope de lo que acumulan `tcp in` y `tcp request` por conexión (`--tcp-limite`)

/// Despliega con este tope, en bytes, para los nodos TCP.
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

/// Una respuesta que el otro extremo no lee no retrasa el cierre por pasarse
/// del tope: se queda a medias.
#[tokio::test]
async fn tcp_in_closes_over_the_limit_while_writing() {
    const BIG: usize = 64 * 1024 * 1024;
    for server in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = if server { free_port() } else { listener.local_addr().unwrap().port() };
        let mut flow = limited_server(port, "stream", "utf8", "\\n");
        flow[0]["server"] = json!(if server { "server" } else { "client" });
        flow[0]["host"] = json!("127.0.0.1");
        let reply = json!({"id": "reply", "type": "tcp out", "beserver": "reply", "host": "", "port": "",
                           "base64": false, "end": false, "tls": "", "wires": []});
        flow.as_array_mut().unwrap().push(reply);
        let (rt, mut rx) = deploy_with_limit(1000, flow);
        let mut socket =
            if server { connect(port).await } else { timeout(WAIT, listener.accept()).await.unwrap().unwrap().0 };

        socket.write_all(b"hola\n").await.unwrap();
        let (id, mut msg) = next_with_id(&mut rx).await;
        assert_eq!(id, "out", "{msg:?}");
        msg.set("payload", "g".repeat(BIG)).unwrap();
        rt.send("reply", msg).await.unwrap();
        // Ya se está escribiendo la respuesta.
        assert_eq!(read_exact(&mut socket, 1).await, b"g");

        socket.write_all(&[b'x'; 1001]).await.unwrap();
        let (id, msg) = next_with_id(&mut rx).await;
        assert_eq!(id, "err", "{msg:?}");
        let mut buf = vec![0; 64 * 1024];
        let mut received = 1;
        while let Ok(n @ 1..) = timeout(WAIT, socket.read(&mut buf)).await.expect("la conexión sigue abierta") {
            received += n;
        }
        assert!(received < BIG, "ha escrito la respuesta entera (server: {server})");
    }
}

/// Si el otro extremo cierra su mitad sin pasarse del tope, la respuesta que
/// quede por escribir llega entera.
#[tokio::test]
async fn tcp_in_finishes_writing_after_a_half_close() {
    const BIG: usize = 16 * 1024 * 1024;
    let port = free_port();
    let mut flow = limited_server(port, "stream", "utf8", "\\n");
    flow.as_array_mut().unwrap().push(json!({"id": "reply", "type": "tcp out", "beserver": "reply", "wires": []}));
    let (rt, mut rx) = deploy_with_limit(1000, flow);
    let mut client = connect(port).await;
    client.write_all(b"hola\n").await.unwrap();
    let (_, mut msg) = next_with_id(&mut rx).await;
    msg.set("payload", "g".repeat(BIG)).unwrap();
    rt.send("reply", msg).await.unwrap();
    assert_eq!(read_exact(&mut client, 1).await, b"g");
    client.shutdown().await.unwrap();
    let mut received = Vec::new();
    timeout(WAIT, client.read_to_end(&mut received)).await.expect("la conexión sigue abierta").unwrap();
    assert_eq!(received.len(), BIG - 1);
}

/// `tcp out` en modo respuesta no acumula: puede escribir más que el tope.
#[tokio::test]
async fn the_limit_does_not_affect_replies() {
    let port = free_port();
    let (_rt, _rx) = deploy_with_limit(10, json!([
        {"id": "in", "type": "tcp in", "server": "server", "port": port, "datamode": "stream",
         "datatype": "utf8", "newline": "\\n", "trim": false, "wires": [["big"]]},
        {"id": "big", "type": "change", "rules": [{"t": "set", "p": "payload", "pt": "msg",
         "to": "z".repeat(5000), "tot": "str"}], "wires": [["reply"]]},
        {"id": "reply", "type": "tcp out", "beserver": "reply", "wires": []}
    ]));
    let mut client = connect(port).await;
    client.write_all(b"hola\n").await.unwrap();
    assert_eq!(read_exact(&mut client, 5000).await, [b'z'; 5000]);
}

/// Un `tcp request` hacia un servidor del propio test, con tope de 1000
/// bytes, y un `catch` hacia `err`.
struct LimitedRequest {
    rt: Runtime,
    rx: Arrivals,
    listener: TcpListener,
}

impl LimitedRequest {
    async fn new(out: &str, splitc: &str, ret: &str, newline: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (rt, rx) = deploy_with_limit(1000, json!([
            {"id": "req", "type": "tcp request", "server": "127.0.0.1", "port": port.to_string(),
             "out": out, "ret": ret, "splitc": splitc, "newline": newline, "trim": false, "tls": "",
             "wires": [["out"]]},
            {"id": "c", "type": "catch", "scope": null, "uncaught": false, "wires": [["err"]]},
            {"id": "out", "type": "sink", "wires": []},
            {"id": "err", "type": "sink", "wires": []}
        ]));
        LimitedRequest { rt, rx, listener }
    }

    async fn send(&self, payload: &str) {
        let mut msg = Msg::with_payload(payload);
        msg.set("topic", format!("t-{payload}")).unwrap();
        self.rt.send("req", msg).await.unwrap();
    }

    async fn accept(&self) -> TcpStream {
        timeout(WAIT, self.listener.accept()).await.expect("no se ha conectado").unwrap().0
    }

    /// Envía una petición y devuelve la conexión nueva por la que llega.
    async fn request(&self, payload: &str) -> TcpStream {
        self.send(payload).await;
        let mut socket = self.accept().await;
        assert_eq!(read_exact(&mut socket, payload.len()).await, payload.as_bytes());
        socket
    }

    /// Lo siguiente es una respuesta a la petición `request`.
    async fn assert_reply(&mut self, request: &str, payload: impl Into<Variant>) {
        let (id, msg) = next_with_id(&mut self.rx).await;
        assert_eq!(id, "out", "{msg:?}");
        assert_eq!(msg.get("payload"), Some(&payload.into()));
        assert_eq!(msg.get("topic"), Some(&variant!(format!("t-{request}"))));
    }

    /// Lo siguiente es el error del tope, con la petición intacta.
    async fn assert_too_long(&mut self, request: &str) {
        let (id, msg) = next_with_id(&mut self.rx).await;
        assert_eq!(id, "err", "{msg:?}");
        let text = msg.get("error.message").and_then(Variant::as_str).unwrap();
        let peer = self.listener.local_addr().unwrap().to_string();
        assert!(text.contains("tope de 1000 bytes") && text.contains(&peer), "{text}");
        assert_eq!(msg.get("error.source.id"), Some(&variant!("req")));
        assert_eq!(msg.get("payload"), Some(&variant!(request)));
        assert_eq!(msg.get("topic"), Some(&variant!(format!("t-{request}"))));
    }
}

/// Por tiempo, por carácter y por número de bytes: pasarse cierra enseguida
/// (sin esperar al tiempo) y el nodo atiende la petición siguiente.
#[tokio::test]
async fn tcp_request_closes_over_the_limit() {
    for (out, splitc) in [("time", "60000"), ("char", "\\n"), ("count", "1000")] {
        let mut node = LimitedRequest::new(out, splitc, "string", "").await;
        if out != "count" {
            let mut socket = node.request("una").await;
            socket.write_all(&[b'x'; 600]).await.unwrap();
            socket.write_all(&[b'x'; 401]).await.unwrap();
            node.assert_too_long("una").await;
            assert_closed(&mut socket).await;
        }
        // Justo en el tope vale; el carácter de fin no cuenta.
        let mut socket = node.request("dos").await;
        let mut expected = "y".repeat(1000);
        if out == "char" {
            expected.push('\n');
        }
        socket.write_all(expected.as_bytes()).await.unwrap();
        if out != "time" {
            // Lo que llega detrás de una respuesta completa no cuenta.
            let _ = socket.write_all(&[b'z'; 3000]).await;
        }
        let _ = socket.shutdown().await;
        node.assert_reply("dos", expected).await;
        quiet(&mut node.rx).await;
    }
}

/// Pedir más bytes que el tope no se puede cumplir, aunque lleguen todos.
#[tokio::test]
async fn tcp_request_count_over_the_limit_is_an_error() {
    let mut node = LimitedRequest::new("count", "1001", "buffer", "").await;
    for request in ["una", "dos"] {
        let mut socket = node.request(request).await;
        socket.write_all(&[1; 1001]).await.unwrap();
        node.assert_too_long(request).await;
        assert_closed(&mut socket).await;
    }
    quiet(&mut node.rx).await;
}

#[tokio::test]
async fn tcp_request_stay_closes_over_the_limit_and_reconnects() {
    let mut node = LimitedRequest::new("sit", "0", "string", "\\r\\n").await;
    let mut socket = node.request("una").await;
    // Muchos registros seguidos suman más que el tope, pero cada uno cabe.
    let line = "x".repeat(1000);
    socket.write_all(format!("{line}\r\n").repeat(20).as_bytes()).await.unwrap();
    for _ in 0..20 {
        node.assert_reply("una", line.as_str()).await;
    }
    // El registro completo sale; el que se pasa cierra la conexión.
    socket.write_all(format!("fin\r\n{}", "y".repeat(1001)).as_bytes()).await.unwrap();
    node.assert_reply("una", "fin").await;
    node.assert_too_long("una").await;

    // La petición siguiente reconecta, sin restos de lo descartado.
    let mut again = node.request("dos").await;
    assert_closed(&mut socket).await;
    again.write_all(b"bien\r\n").await.unwrap();
    node.assert_reply("dos", "bien").await;
    quiet(&mut node.rx).await;
}

/// La conexión se corta aunque el otro extremo no lea y quede a medias la
/// escritura de la petición.
#[tokio::test]
async fn tcp_request_stay_closes_over_the_limit_while_writing() {
    const BIG: usize = 64 * 1024 * 1024;
    let mut node = LimitedRequest::new("sit", "0", "string", "\\n").await;
    let big = "g".repeat(BIG);
    node.send(&big).await;
    let mut socket = node.accept().await;
    socket.write_all(&[b'x'; 1001]).await.unwrap();
    node.assert_too_long(&big).await;

    let mut buf = vec![0; 64 * 1024];
    let mut received = 0;
    while let Ok(n @ 1..) = timeout(WAIT, socket.read(&mut buf)).await.expect("la conexión sigue abierta") {
        received += n;
    }
    assert!(received < BIG, "ha escrito la petición entera");
    node.request("dos").await;
}

/// Sin separador, cada trozo sale según llega: no hay nada que acumular.
#[tokio::test]
async fn tcp_request_stay_without_separator_has_no_limit() {
    // El separador solo cuenta con texto.
    for (ret, newline) in [("buffer", "\\n"), ("string", "")] {
        let mut node = LimitedRequest::new("sit", "0", ret, newline).await;
        let mut socket = node.request("una").await;
        socket.write_all(&[b'x'; 5000]).await.unwrap();
        let mut received = 0;
        while received < 5000 {
            let (id, msg) = next_with_id(&mut node.rx).await;
            assert_eq!(id, "out", "{msg:?}");
            let payload = msg.get("payload").unwrap();
            assert_eq!(payload.is_bytes(), ret == "buffer");
            received += payload.as_bytes().map_or_else(|| payload.as_str().unwrap().len(), |b| b.len());
        }
        assert_eq!(received, 5000);
    }
}

/// Un carácter UTF-8 partido entre dos trozos no se rompe.
#[tokio::test]
async fn tcp_request_stay_splits_by_bytes() {
    let mut node = LimitedRequest::new("sit", "0", "string", "\\n").await;
    let mut socket = node.request("una").await;
    let (first, second) = "a\nñ\n".as_bytes().split_at(3);
    socket.write_all(first).await.unwrap();
    // Con este registro se sabe que el primer trozo ya se ha leído.
    node.assert_reply("una", "a").await;
    socket.write_all(second).await.unwrap();
    node.assert_reply("una", "ñ").await;
}

/// Si el otro extremo cierra la conexión permanente, el nodo cierra su lado y
/// la petición siguiente abre otra. Vale también si solo cierra su mitad
/// (`shutdown`), que además deja ver cuándo se ha enterado el nodo.
#[tokio::test]
async fn tcp_request_stay_reconnects_after_the_peer_closes() {
    let mut node = LimitedRequest::new("sit", "0", "string", "\\n").await;
    for request in ["una", "dos", "tres"] {
        let mut socket = node.request(request).await;
        // Lo recibido antes del cierre se entrega; el registro a medias, no.
        socket.write_all(b"a\nb\nmedio").await.unwrap();
        socket.shutdown().await.unwrap();
        assert_closed(&mut socket).await;
        node.assert_reply(request, "a").await;
        node.assert_reply(request, "b").await;
    }
    // Tampoco estorba a `msg.reset`, que sin payload no envía nada.
    let mut msg = Msg::new();
    msg.set("reset", true).unwrap();
    node.rt.send("req", msg).await.unwrap();
    node.request("cuatro").await;
    quiet(&mut node.rx).await;
}

/// Lo que quedaba por escribir cuando el otro extremo cierra su mitad se
/// entrega entero antes de cerrar.
#[tokio::test]
async fn tcp_request_stay_finishes_writing_after_a_half_close() {
    const BIG: usize = 16 * 1024 * 1024;
    let node = LimitedRequest::new("sit", "0", "string", "").await;
    node.send(&"g".repeat(BIG)).await;
    let mut socket = node.accept().await;
    socket.shutdown().await.unwrap();
    let mut received = Vec::new();
    timeout(WAIT, socket.read_to_end(&mut received)).await.expect("la conexión sigue abierta").unwrap();
    assert_eq!(received.len(), BIG);
    node.request("dos").await;
}
