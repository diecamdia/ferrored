//! TLS en los nodos TCP y MQTT (feature `tls`), con certificados
//! autofirmados que genera cada test y servidores TLS en 127.0.0.1.
#![cfg(feature = "tls")]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{Arrivals, deploy, try_deploy};
use ferrored::{Msg, Variant, variant};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::server::WebPkiClientVerifier;
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};
use tokio_rustls::{TlsAcceptor, TlsConnector};

const WAIT: Duration = Duration::from_secs(10);

/// Un certificado autofirmado para `localhost` y su clave, en PEM.
struct Identity {
    cert: String,
    key: String,
}

fn identity() -> Identity {
    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    Identity {
        cert: certified.cert.pem(),
        key: certified.signing_key.serialize_pem(),
    }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn roots(pem: &str) -> RootCertStore {
    let mut roots = RootCertStore::empty();
    for cert in CertificateDer::pem_slice_iter(pem.as_bytes()) {
        roots.add(cert.unwrap()).unwrap();
    }
    roots
}

/// Un aceptador TLS con la identidad dada que, si `client_ca`, exige a los
/// clientes un certificado firmado por ella.
fn acceptor(id: &Identity, client_ca: Option<&str>) -> TlsAcceptor {
    let builder = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .unwrap();
    let builder = match client_ca {
        Some(ca) => builder.with_client_cert_verifier(
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots(ca)), provider())
                .build()
                .unwrap(),
        ),
        None => builder.with_no_client_auth(),
    };
    let certs = CertificateDer::pem_slice_iter(id.cert.as_bytes())
        .map(Result::unwrap)
        .collect();
    let key = PrivateKeyDer::from_pem_slice(id.key.as_bytes()).unwrap();
    TlsAcceptor::from(Arc::new(builder.with_single_cert(certs, key).unwrap()))
}

/// Un cliente TLS que confía en `ca`.
fn connector(ca: &str) -> TlsConnector {
    let config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots(ca))
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

/// Servidor TLS de eco: devuelve por cada conexión lo que lee.
async fn echo_server(acceptor: TlsAcceptor) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(socket).await else {
                    return;
                };
                let mut buf = vec![0; 1024];
                while let Ok(n) = tls.read(&mut buf).await {
                    if n == 0 || tls.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}

/// Un nodo `tls-config` como lo exporta Node-RED, con los campos de `extra`.
fn tls_node(extra: Value) -> Value {
    let mut node = json!({
        "id": "tls", "type": "tls-config", "name": "", "cert": "", "key": "", "ca": "",
        "certname": "", "keyname": "", "caname": "", "servername": "", "verifyservercert": true,
        "alpnprotocol": ""
    });
    node.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    node
}

fn tcp_request(port: u16) -> Value {
    json!({"id": "req", "type": "tcp request", "name": "", "server": "127.0.0.1", "port": port.to_string(),
           "out": "count", "ret": "buffer", "splitc": "4", "newline": "", "trim": false, "tls": "tls",
           "wires": [["out"]]})
}

async fn next(rx: &mut Arrivals) -> (String, Msg) {
    timeout(WAIT, rx.recv())
        .await
        .expect("no llegó ningún mensaje")
        .expect("canal cerrado")
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Conecta por TLS, reintentando mientras el nodo aún no escucha.
async fn connect_tls(port: u16, ca: &str) -> tokio_rustls::client::TlsStream<TcpStream> {
    for _ in 0..50 {
        if let Ok(tcp) = TcpStream::connect(("127.0.0.1", port)).await {
            let name = ServerName::try_from("localhost").unwrap();
            return connector(ca).connect(name, tcp).await.unwrap();
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("no se pudo conectar al puerto {port}");
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ferrored-tls-{name}-{}-{:x}",
        std::process::id(),
        rand_u64()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn rand_u64() -> u64 {
    use std::hash::{BuildHasher, RandomState};
    RandomState::new().hash_one(0u8)
}

#[tokio::test]
async fn tcp_request_with_embedded_ca_and_servername() {
    let server = identity();
    let port = echo_server(acceptor(&server, None)).await;
    // El certificado es para «localhost» y se conecta a 127.0.0.1: hace
    // falta `servername`. Los booleanos llegan como cadenas.
    let (rt, mut rx) = deploy(json!([
        tls_node(json!({"caname": "ca.pem", "servername": "localhost", "verifyservercert": "true",
                        "credentials": {"cadata": server.cert}})),
        tcp_request(port),
        {"id": "out", "type": "sink", "wires": []}
    ]));
    // Bytes que no son UTF-8: van y vuelven intactos.
    rt.send(
        "req",
        Msg::with_payload(Variant::bytes(vec![0u8, 159, 255, 10])),
    )
    .await
    .unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(
        msg.get("payload"),
        Some(&Variant::bytes(vec![0u8, 159, 255, 10]))
    );
}

#[tokio::test]
async fn untrusted_server_certificate_goes_to_catch() {
    let server = identity();
    let other = identity();
    let port = echo_server(acceptor(&server, None)).await;
    let (rt, mut rx) = deploy(json!([
        tls_node(json!({"servername": "localhost", "credentials": {"cadata": other.cert}})),
        tcp_request(port),
        {"id": "c", "type": "catch", "scope": ["req"], "wires": [["err"]]},
        {"id": "out", "type": "sink", "wires": []},
        {"id": "err", "type": "sink", "wires": []}
    ]));
    rt.send("req", Msg::with_payload("hola")).await.unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "err");
    let text = msg.get("error.message").and_then(Variant::as_str).unwrap();
    assert!(text.contains("127.0.0.1"), "{text}");
}

#[tokio::test]
async fn verifyservercert_off_accepts_any_certificate() {
    let server = identity();
    let port = echo_server(acceptor(&server, None)).await;
    let (rt, mut rx) = deploy(json!([
        tls_node(json!({"verifyservercert": "false"})),
        tcp_request(port),
        {"id": "out", "type": "sink", "wires": []}
    ]));
    rt.send("req", Msg::with_payload("hola")).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&Variant::bytes(&b"hola"[..])));
}

#[tokio::test]
async fn client_certificate_is_presented() {
    let server = identity();
    let client = identity();
    // El servidor solo acepta clientes con el certificado de `client`.
    let port = echo_server(acceptor(&server, Some(&client.cert))).await;
    let (rt, mut rx) = deploy(json!([
        tls_node(json!({"certname": "cliente.pem", "keyname": "cliente.key", "servername": "localhost",
                        "credentials": {"certdata": client.cert, "keydata": client.key, "cadata": server.cert}})),
        tcp_request(port),
        {"id": "out", "type": "sink", "wires": []}
    ]));
    rt.send("req", Msg::with_payload("abcd")).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&Variant::bytes(&b"abcd"[..])));
}

#[tokio::test]
async fn tcp_in_server_and_reply_with_certificate_files() {
    let server = identity();
    let dir = temp_dir("servidor");
    std::fs::write(dir.join("server.pem"), &server.cert).unwrap();
    std::fs::write(dir.join("server.key"), &server.key).unwrap();
    let port = free_port();
    let (_rt, mut rx) = deploy(json!([
        tls_node(json!({"cert": dir.join("server.pem"), "key": dir.join("server.key")})),
        {"id": "in", "type": "tcp in", "server": "server", "host": "", "port": port.to_string(),
         "datamode": "stream", "datatype": "utf8", "newline": "\\n", "topic": "", "trim": false,
         "base64": false, "tls": "tls", "wires": [["out", "eco"]]},
        {"id": "eco", "type": "tcp out", "beserver": "reply", "host": "", "port": "", "base64": false,
         "end": false, "tls": "", "wires": []},
        {"id": "out", "type": "sink", "wires": []}
    ]));

    let mut client = connect_tls(port, &server.cert).await;
    client.write_all("uno\ndós\n".as_bytes()).await.unwrap();
    for expected in ["uno", "dós"] {
        let (_, msg) = next(&mut rx).await;
        assert_eq!(msg.get("payload"), Some(&variant!(expected)));
    }
    let mut echoed = vec![0; "unodós".len()];
    timeout(WAIT, client.read_exact(&mut echoed))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(echoed, "unodós".as_bytes());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn tcp_out_server_over_tls() {
    let server = identity();
    let port = free_port();
    let (rt, _rx) = deploy(json!([
        tls_node(json!({"credentials": {"certdata": server.cert, "keydata": server.key}})),
        {"id": "out", "type": "tcp out", "beserver": "server", "host": "", "port": port,
         "base64": false, "end": false, "tls": "tls", "wires": []}
    ]));
    let mut client = connect_tls(port, &server.cert).await;
    sleep(Duration::from_millis(100)).await;
    rt.send("out", Msg::with_payload(Variant::bytes(vec![1u8, 2, 255])))
        .await
        .unwrap();
    let mut got = [0u8; 3];
    timeout(WAIT, client.read_exact(&mut got))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got, [1, 2, 255]);
}

#[tokio::test]
async fn tcp_clients_over_tls() {
    let server = identity();
    let acceptor = acceptor(&server, None);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    // El servidor saluda a cada cliente y apunta lo que recibe de ellos.
    let (tx, mut received) = mpsc::unbounded_channel::<Vec<u8>>();
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let (acceptor, tx) = (acceptor.clone(), tx.clone());
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(socket).await else {
                    return;
                };
                let _ = tls.write_all(b"hola\n").await;
                let mut buf = vec![0; 1024];
                while let Ok(n) = tls.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let _ = tx.send(buf[..n].to_vec());
                }
            });
        }
    });

    let (rt, mut rx) = deploy(json!([
        tls_node(json!({"servername": "localhost", "credentials": {"cadata": server.cert}})),
        {"id": "in", "type": "tcp in", "server": "client", "host": "127.0.0.1", "port": port.to_string(),
         "datamode": "stream", "datatype": "utf8", "newline": "\\n", "topic": "", "trim": false,
         "base64": false, "tls": "tls", "wires": [["out"]]},
        {"id": "send", "type": "tcp out", "beserver": "client", "host": "127.0.0.1", "port": port.to_string(),
         "base64": false, "end": false, "tls": "tls", "wires": []},
        {"id": "out", "type": "sink", "wires": []}
    ]));
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!("hola")));

    // El tcp out conecta por su cuenta: se reintenta hasta que escribe.
    let got = timeout(WAIT, async {
        loop {
            rt.send("send", Msg::with_payload("dato")).await.unwrap();
            if let Ok(Some(data)) = timeout(Duration::from_millis(100), received.recv()).await {
                return data;
            }
        }
    })
    .await
    .expect("el servidor no recibió nada");
    assert_eq!(got, b"dato");
}

#[test]
fn invalid_tls_configurations_fail_at_deploy() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let server = identity();
    let request = tcp_request(1);
    let tcp_in_server = json!({"id": "in", "type": "tcp in", "server": "server", "port": "1", "tls": "tls",
                               "wires": []});
    let cases = [
        (
            vec![
                json!({"id": "tls", "type": "inject", "wires": []}),
                request.clone(),
            ],
            "no es un tls-config",
        ),
        (vec![request.clone()], "no existe"),
        (
            vec![
                tls_node(json!({"credentials": {"certdata": server.cert}})),
                request.clone(),
            ],
            "a la vez el certificado y la clave",
        ),
        (
            vec![
                tls_node(json!({"cert": "/no/existe/cert.pem", "key": "/no/existe/key.pem"})),
                request.clone(),
            ],
            "/no/existe",
        ),
        (
            vec![
                tls_node(json!({"credentials": {"cadata": "esto no es un certificado"}})),
                request.clone(),
            ],
            "CA",
        ),
        (
            vec![
                tls_node(json!({"credentials": {"certdata": server.cert,
                    "keydata": "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n"}})),
                request.clone(),
            ],
            "cifradas",
        ),
        (
            vec![tls_node(json!({"certType": "pfx"})), request.clone()],
            "«pfx» no está soportado",
        ),
        (
            vec![tls_node(json!({})), tcp_in_server],
            "certificado y clave",
        ),
    ];
    for (flow, expected) in cases {
        let err = try_deploy(Value::Array(flow))
            .err()
            .expect("debería fallar");
        assert!(
            format!("{err:#}").contains(expected),
            "«{expected}» no está en: {err:#}"
        );
    }
}

// ---------------------------------------------------------------------------
// MQTT sobre TLS: el broker rumqttd del test escucha en claro y delante se
// pone un terminador TLS, así no hace falta el TLS de rumqttd.

/// Arranca un broker en un puerto libre de 127.0.0.1 y devuelve el puerto.
fn start_broker() -> u16 {
    let port = free_port();
    let config: rumqttd::Config = serde_json::from_value(json!({
        "id": 0,
        "router": {"max_connections": 100, "max_outgoing_packet_count": 200,
                   "max_segment_size": 104857600, "max_segment_count": 10},
        "v4": {"1": {"name": "v4-1", "listen": format!("127.0.0.1:{port}"), "next_connection_delay_ms": 1,
                     "connections": {"connection_timeout_ms": 60000, "max_payload_size": 1048576,
                                     "max_inflight_count": 100, "dynamic_filters": true}}}
    }))
    .unwrap();
    std::thread::spawn(move || {
        let mut broker = rumqttd::Broker::new(config);
        broker.start().unwrap();
    });
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return port;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("el broker no arrancó");
}

/// Acepta TLS en un puerto libre y pasa el tráfico en claro a `backend`.
async fn tls_terminator(acceptor: TlsAcceptor, backend: u16) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(socket).await else {
                    return;
                };
                let Ok(mut plain) = TcpStream::connect(("127.0.0.1", backend)).await else {
                    return;
                };
                let _ = tokio::io::copy_bidirectional(&mut tls, &mut plain).await;
            });
        }
    });
    port
}

fn broker_node(broker: &str, port: u16, extra: Value) -> Value {
    let mut node = json!({
        "id": "broker", "type": "mqtt-broker", "name": "", "broker": broker, "port": port.to_string(),
        "tls": "tls", "clientid": "", "autoConnect": true, "usetls": true, "protocolVersion": "4",
        "keepalive": "60", "cleansession": true, "autoUnsubscribe": true,
        "birthTopic": "", "birthQos": "0", "birthRetain": "false", "birthPayload": "", "birthMsg": {},
        "closeTopic": "", "closeQos": "0", "closeRetain": "false", "closePayload": "", "closeMsg": {},
        "willTopic": "", "willQos": "0", "willRetain": "false", "willPayload": "", "willMsg": {},
        "userProps": "", "sessionExpiry": ""
    });
    node.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    node
}

/// Publica hasta que llega algo a `sink`: así se sabe que la suscripción ya
/// está activa.
async fn publish_until_flowing(rt: &ferrored::Runtime, rx: &mut Arrivals, msg: Msg) -> Msg {
    for _ in 0..100 {
        rt.send("pub", msg.clone()).await.unwrap();
        if let Ok(Some((_, arrival))) = timeout(Duration::from_millis(100), rx.recv()).await {
            sleep(Duration::from_millis(200)).await;
            while rx.try_recv().is_ok() {}
            return arrival;
        }
    }
    panic!("los mensajes no llegan a través del broker");
}

#[tokio::test(flavor = "multi_thread")]
async fn mqtt_over_tls() {
    let server = identity();
    let port = tls_terminator(acceptor(&server, None), start_broker()).await;
    let tls = tls_node(json!({"servername": "localhost", "credentials": {"cadata": server.cert}}));
    let url = format!("mqtts://127.0.0.1:{port}");
    for broker in [
        // Con el host y `usetls`, y con una dirección `mqtts://`.
        broker_node("127.0.0.1", port, json!({})),
        broker_node(&url, 0, json!({})),
        // Sin tls-config (o sin `usetls`, que es lo mismo) no se verifica
        // el certificado, porque el `verifyservercert` del broker falta.
        broker_node("127.0.0.1", port, json!({"tls": ""})),
        broker_node(&url, 0, json!({"usetls": false})),
    ] {
        let (rt, mut rx) = deploy(json!([
            tls.clone(),
            broker,
            {"id": "pub", "type": "mqtt out", "broker": "broker", "topic": "seguro/dato", "qos": "1",
             "retain": "", "wires": []},
            {"id": "sub", "type": "mqtt in", "broker": "broker", "topic": "seguro/#", "qos": "1",
             "datatype": "buffer", "wires": [["s"]]},
            {"id": "s", "type": "sink", "wires": []}
        ]));
        let first = publish_until_flowing(&rt, &mut rx, Msg::with_payload("hola")).await;
        assert_eq!(first.get("topic"), Some(&variant!("seguro/dato")));

        rt.send(
            "pub",
            Msg::with_payload(Variant::bytes(vec![0u8, 159, 255])),
        )
        .await
        .unwrap();
        let (_, msg) = next(&mut rx).await;
        assert_eq!(
            msg.get("payload"),
            Some(&Variant::bytes(vec![0u8, 159, 255]))
        );
        rt.shutdown().await;
    }
}

/// MQTT sobre websockets con TLS (`wss://`): TLS delante del puente de
/// websockets, delante del broker.
#[cfg(feature = "websocket")]
#[tokio::test(flavor = "multi_thread")]
async fn mqtt_over_secure_websocket() {
    let server = identity();
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let bridge = common::ws_bridge(start_broker(), seen_tx).await;
    let port = tls_terminator(acceptor(&server, None), bridge).await;
    let (rt, mut rx) = deploy(json!([
        tls_node(json!({"servername": "localhost", "credentials": {"cadata": server.cert}})),
        broker_node(&format!("wss://127.0.0.1:{port}/mqtt"), 0, json!({})),
        {"id": "pub", "type": "mqtt out", "broker": "broker", "topic": "seguro/ws", "qos": "1",
         "retain": "", "wires": []},
        {"id": "sub", "type": "mqtt in", "broker": "broker", "topic": "seguro/#", "qos": "1",
         "datatype": "buffer", "wires": [["s"]]},
        {"id": "s", "type": "sink", "wires": []}
    ]));
    let (path, _) = timeout(WAIT, seen.recv()).await.unwrap().unwrap();
    assert_eq!(path, "/mqtt");
    let first = publish_until_flowing(&rt, &mut rx, Msg::with_payload(Variant::bytes(vec![0u8, 255]))).await;
    assert_eq!(first.get("topic"), Some(&variant!("seguro/ws")));
    assert_eq!(first.get("payload"), Some(&Variant::bytes(vec![0u8, 255])));
}

#[tokio::test(flavor = "multi_thread")]
async fn mqtt_untrusted_broker_does_not_connect() {
    let server = identity();
    let other = identity();
    let port = tls_terminator(acceptor(&server, None), start_broker()).await;
    let (_rt, mut rx) = deploy(json!([
        tls_node(json!({"servername": "localhost", "credentials": {"cadata": other.cert}})),
        broker_node("127.0.0.1", port, json!({})),
        {"id": "sub", "type": "mqtt in", "broker": "broker", "topic": "a", "qos": "0", "datatype": "utf8",
         "wires": []},
        {"id": "st", "type": "status", "scope": ["sub"], "wires": [["s"]]},
        {"id": "s", "type": "sink", "wires": []}
    ]));
    // El saludo TLS falla, así que nunca se publica el estado «conectado».
    let status = timeout(Duration::from_millis(1500), rx.recv()).await;
    assert!(status.is_err(), "{status:?}");
}

#[test]
fn mqtt_tls_config_errors_fail_at_deploy() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let sub =
        json!({"id": "sub", "type": "mqtt in", "broker": "broker", "topic": "a", "wires": []});
    let err = try_deploy(json!([
        broker_node("127.0.0.1", 8883, json!({"tls": "nadie"})),
        sub
    ]))
    .err()
    .unwrap();
    assert!(format!("{err:#}").contains("nadie"), "{err:#}");
}
