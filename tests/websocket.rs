//! Nodos WebSocket (`websocket in`, `websocket out`, `websocket-listener` y
//! `websocket-client`) contra clientes y servidores WebSocket reales en
//! 127.0.0.1, hechos con tokio-tungstenite dentro de cada test.
//!
//! El comportamiento sale de `22-websocket.js` y de
//! `test/nodes/core/network/22-websocket_spec.js` de Node-RED 4.
#![cfg(feature = "websocket")]

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use common::Arrivals;
use ferrored::nodes::http::{self, HttpSettings};
use ferrored::{Flow, Msg, Runtime, Variant, variant};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::{WebSocketStream, accept_async, accept_hdr_async, client_async};

const WAIT: Duration = Duration::from_secs(10);

type Client = WebSocketStream<TcpStream>;

/// Despliega con el servidor HTTP (el de los `websocket-listener`) en `port`.
fn try_deploy_on(port: u16, flow: Value) -> anyhow::Result<(Runtime, Arrivals)> {
    let (mut registry, rx) = common::registry();
    http::register(
        &mut registry,
        HttpSettings {
            listen: SocketAddr::from(([127, 0, 0, 1], port)),
            ..HttpSettings::default()
        },
    );
    let flow = Flow::from_json(&flow.to_string())?;
    Ok((Runtime::start(&flow, &registry)?, rx))
}

fn deploy_on(port: u16, flow: Value) -> (Runtime, Arrivals) {
    try_deploy_on(port, flow).unwrap()
}

/// El siguiente mensaje que llega al sink `sink`; descarta los de otros.
async fn next_from(rx: &mut Arrivals, sink: &str) -> Msg {
    let found = timeout(WAIT, async {
        loop {
            let (id, msg) = rx.recv().await.expect("canal cerrado");
            if id == sink {
                return msg;
            }
        }
    })
    .await;
    found.unwrap_or_else(|_| panic!("no llegó ningún mensaje a «{sink}»"))
}

/// Espera a que el sink `sink` reciba un estado con el texto `text`.
async fn wait_status(rx: &mut Arrivals, sink: &str, text: &str) -> Msg {
    let found = timeout(WAIT, async {
        loop {
            let msg = next_from(rx, sink).await;
            if msg.get("status.text") == Some(&Variant::from(text)) {
                return msg;
            }
        }
    })
    .await;
    found.unwrap_or_else(|_| panic!("no llegó el estado «{text}»"))
}

/// Conecta un cliente WebSocket, reintentando mientras el servidor aún no escucha.
async fn connect(port: u16, path: &str) -> Client {
    for _ in 0..100 {
        if let Ok(tcp) = TcpStream::connect(("127.0.0.1", port)).await {
            let url = format!("ws://127.0.0.1:{port}{path}");
            let (ws, _) = timeout(WAIT, client_async(url, tcp))
                .await
                .expect("el saludo WebSocket no terminó")
                .expect("el saludo WebSocket falló");
            return ws;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("no se pudo conectar al puerto {port}");
}

/// El siguiente mensaje de datos (texto o binario) que llega a un WebSocket.
async fn recv<S>(ws: &mut WebSocketStream<S>) -> Message
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let found = timeout(WAIT, async {
        loop {
            match ws.next().await.expect("conexión cerrada").unwrap() {
                message @ (Message::Text(_) | Message::Binary(_)) => return message,
                _ => continue,
            }
        }
    })
    .await;
    found.expect("no llegó ningún mensaje por el WebSocket")
}

/// No llega nada (salvo control) por un WebSocket en un rato.
async fn quiet<S>(ws: &mut WebSocketStream<S>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let got = timeout(Duration::from_millis(300), recv_any(ws)).await;
    assert!(got.is_err(), "llegó un mensaje inesperado: {got:?}");
}

async fn recv_any<S>(ws: &mut WebSocketStream<S>) -> Message
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        match ws.next().await {
            Some(Ok(message @ (Message::Text(_) | Message::Binary(_)))) => return message,
            Some(Ok(_)) => continue,
            other => panic!("conexión cerrada: {other:?}"),
        }
    }
}

/// Un flujo de eco tal como lo exporta Node-RED 4: lo que entra por el
/// `websocket in` sale por el `websocket out` hacia la misma conexión.
fn echo_flow(wholemsg: &str) -> Value {
    json!([
        {"id": "t", "type": "tab", "label": "Flujo 1", "disabled": false, "info": "", "env": []},
        {"id": "in", "type": "websocket in", "z": "t", "name": "", "server": "l", "client": "",
         "x": 120, "y": 80, "wires": [["out", "eco"]]},
        {"id": "eco", "type": "websocket out", "z": "t", "name": "", "server": "l", "client": "",
         "x": 340, "y": 80, "wires": []},
        {"id": "todos", "type": "websocket out", "z": "t", "name": "", "server": "l", "client": "",
         "x": 340, "y": 140, "wires": []},
        {"id": "st", "type": "status", "z": "t", "name": "", "scope": ["in"], "x": 120, "y": 200,
         "wires": [["estados"]]},
        {"id": "out", "type": "sink", "wires": []},
        {"id": "estados", "type": "sink", "wires": []},
        {"id": "l", "type": "websocket-listener", "path": "/ws/eco", "wholemsg": wholemsg}
    ])
}

#[tokio::test]
async fn listener_text_and_binary_round_trip_by_session() {
    let port = common::free_port();
    let (_rt, mut rx) = deploy_on(port, echo_flow("false"));

    let mut uno = connect(port, "/ws/eco").await;
    wait_status(&mut rx, "estados", "1 conectado").await;
    let mut dos = connect(port, "/ws/eco").await;
    let status = wait_status(&mut rx, "estados", "2 conectados").await;
    assert_eq!(status.get("status.fill"), Some(&variant!("green")));
    assert_eq!(status.get("status.event"), Some(&variant!("connect")));
    assert_eq!(
        status.get("status._session.type"),
        Some(&variant!("websocket"))
    );

    // El texto llega como cadena, con la sesión, y vuelve solo a quien lo envió.
    uno.send(Message::text("hola, ñandú")).await.unwrap();
    let msg = next_from(&mut rx, "out").await;
    assert_eq!(msg.get("payload"), Some(&variant!("hola, ñandú")));
    assert_eq!(msg.get("_session.type"), Some(&variant!("websocket")));
    let session_uno = msg.get("_session.id").cloned().unwrap();
    assert!(session_uno.is_string());
    assert_eq!(recv(&mut uno).await, Message::text("hola, ñandú"));
    quiet(&mut dos).await;

    // Lo binario llega como bytes y vuelve intacto.
    let data = vec![0u8, 255, 1, 128, 10, 13];
    dos.send(Message::binary(data.clone())).await.unwrap();
    let msg = next_from(&mut rx, "out").await;
    assert_eq!(msg.get("payload"), Some(&Variant::bytes(data.clone())));
    assert_ne!(msg.get("_session.id"), Some(&session_uno));
    assert_eq!(recv(&mut dos).await, Message::binary(data));
    quiet(&mut uno).await;

    // Sin `_session`, a todos.
    _rt.send("todos", Msg::with_payload(variant!({"a": [1, 2]})))
        .await
        .unwrap();
    assert_eq!(recv(&mut uno).await, Message::text(r#"{"a":[1,2]}"#));
    assert_eq!(recv(&mut dos).await, Message::text(r#"{"a":[1,2]}"#));

    // Al irse uno, el estado cuenta los que quedan.
    uno.close(None).await.unwrap();
    let status = wait_status(&mut rx, "estados", "1 conectado").await;
    assert_eq!(status.get("status.event"), Some(&variant!("disconnect")));
    dos.close(None).await.unwrap();
    let status = wait_status(&mut rx, "estados", "desconectado").await;
    assert_eq!(status.get("status.fill"), Some(&variant!("red")));
}

#[tokio::test]
async fn listener_wholemsg_sends_and_receives_json_messages() {
    let port = common::free_port();
    // `wholemsg` como booleano: el editor lo guarda como cadena, pero se acepta.
    let mut flow = echo_flow("true");
    flow[7]["wholemsg"] = json!(true);
    let (rt, mut rx) = deploy_on(port, flow);
    let mut ws = connect(port, "/ws/eco").await;
    wait_status(&mut rx, "estados", "1 conectado").await;

    ws.send(Message::text(
        r#"{"payload": "x", "topic": "t", "_session": {"type": "otro", "id": "falso"}}"#,
    ))
    .await
    .unwrap();
    let msg = next_from(&mut rx, "out").await;
    assert_eq!(msg.get("payload"), Some(&variant!("x")));
    assert_eq!(msg.get("topic"), Some(&variant!("t")));
    // La sesión siempre es la de la conexión.
    assert_eq!(msg.get("_session.type"), Some(&variant!("websocket")));
    // El eco devuelve el mensaje entero como JSON, sin `_session`.
    let Message::Text(text) = recv(&mut ws).await else {
        panic!("se esperaba texto");
    };
    let echoed: Value = serde_json::from_str(text.as_str()).unwrap();
    assert_eq!(echoed["payload"], json!("x"));
    assert_eq!(echoed["topic"], json!("t"));
    assert!(echoed.get("_msgid").is_some());
    assert!(echoed.get("_session").is_none());

    // JSON que no es un objeto, o que no es JSON: va en payload (y el eco
    // lo devuelve dentro de un mensaje entero).
    let cases = [
        (Message::text("[1, 2]"), variant!([1, 2]), json!([1, 2])),
        (
            Message::text("no es JSON"),
            variant!("no es JSON"),
            json!("no es JSON"),
        ),
        (
            Message::binary(vec![0xffu8, 0]),
            Variant::bytes(vec![0xffu8, 0]),
            json!({"type": "Buffer", "data": [255, 0]}),
        ),
    ];
    for (sent, payload, echoed) in cases {
        ws.send(sent).await.unwrap();
        assert_eq!(
            next_from(&mut rx, "out").await.get("payload"),
            Some(&payload)
        );
        let Message::Text(text) = recv(&mut ws).await else {
            panic!("se esperaba texto");
        };
        let back: Value = serde_json::from_str(text.as_str()).unwrap();
        assert_eq!(back["payload"], echoed);
    }

    // Los bytes de un mensaje entero viajan como en JSON.stringify de Node.js.
    let mut msg = Msg::with_payload(Variant::bytes(vec![1u8, 2]));
    msg.set("topic", "b").unwrap();
    rt.send("todos", msg).await.unwrap();
    let Message::Text(text) = recv(&mut ws).await else {
        panic!("se esperaba texto");
    };
    let sent: Value = serde_json::from_str(text.as_str()).unwrap();
    assert_eq!(sent["payload"], json!({"type": "Buffer", "data": [1, 2]}));
    assert_eq!(sent["topic"], json!("b"));
}

#[tokio::test]
async fn listener_shares_the_http_in_server() {
    let port = common::free_port();
    let mut flow = echo_flow("false");
    let extra = json!([
        {"id": "hin", "type": "http in", "z": "t", "name": "", "url": "/hola", "method": "get",
         "upload": false, "swaggerDoc": "", "x": 100, "y": 300, "wires": [["hres"]]},
        {"id": "hres", "type": "http response", "z": "t", "name": "", "statusCode": "", "headers": {},
         "x": 300, "y": 300, "wires": []}
    ]);
    flow.as_array_mut()
        .unwrap()
        .extend(extra.as_array().unwrap().iter().cloned());
    let (_rt, mut rx) = deploy_on(port, flow);

    let mut ws = connect(port, "/ws/eco").await;
    wait_status(&mut rx, "estados", "1 conectado").await;
    ws.send(Message::text("eco")).await.unwrap();
    assert_eq!(recv(&mut ws).await, Message::text("eco"));

    // Las peticiones normales siguen yendo a los `http in`.
    let http = reqwest::Client::new();
    let response = timeout(
        WAIT,
        http.get(format!("http://127.0.0.1:{port}/hola")).send(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(response.status(), 200);
    // La ruta del WebSocket sin upgrade no es de nadie, y otra ruta no hace upgrade.
    let response = timeout(
        WAIT,
        http.get(format!("http://127.0.0.1:{port}/ws/eco")).send(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(response.status(), 404);
    let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let refused = timeout(
        WAIT,
        client_async(format!("ws://127.0.0.1:{port}/otra"), tcp),
    )
    .await
    .unwrap();
    assert!(refused.is_err());
}

#[tokio::test]
async fn listener_on_the_admin_api_port() {
    use ferrored::admin::{Admin, AdminOptions};
    use ferrored::context::ContextStores;
    use ferrored::nodes::http::HttpMount;

    // Como Node-RED en su puerto 1880: el editor, los `http in` y los
    // `websocket-listener` en el mismo servidor.
    let dir = std::env::temp_dir().join(format!(
        "ferrored-websocket-admin-{}-{}",
        std::process::id(),
        fastrand::u64(..)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let flows_file = dir.join("flows.json");
    std::fs::write(&flows_file, echo_flow("false").to_string()).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mount = HttpMount::new(addr);
    let (mut registry, mut rx) = common::registry();
    http::register(
        &mut registry,
        HttpSettings {
            mount: Some(mount.clone()),
            ..HttpSettings::default()
        },
    );
    let admin = Admin::new(AdminOptions {
        flows_file,
        editor: None,
        designer: false,
        function_modules: false,
        registry,
        stores: ContextStores::default(),
        mount: Some(mount),
        allowed_hosts: Vec::new(),
        auth: None,
    })
    .unwrap();
    admin.start().await.unwrap();
    let server = admin.clone();
    tokio::spawn(async move { server.serve(listener).await });

    let mut ws = connect(addr.port(), "/ws/eco").await;
    wait_status(&mut rx, "estados", "1 conectado").await;
    ws.send(Message::text("por el puerto del editor"))
        .await
        .unwrap();
    assert_eq!(
        next_from(&mut rx, "out").await.get("payload"),
        Some(&variant!("por el puerto del editor"))
    );
    assert_eq!(
        recv(&mut ws).await,
        Message::text("por el puerto del editor")
    );

    // Al parar, el servidor cierra la conexión con orden.
    admin.shutdown().await;
    let closed = timeout(WAIT, async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                Some(Ok(_)) => continue,
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "la conexión no se cerró al parar");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Un servidor WebSocket de pruebas: entrega cada conexión aceptada, con
/// las cabeceras del saludo, y acepta el subprotocolo `uno` si se ofrece.
async fn test_server() -> (
    u16,
    tokio::sync::mpsc::UnboundedReceiver<(Client, Vec<(String, String)>)>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            let ws = accept_hdr_async(tcp, |req: &Request, mut res: Response| {
                for (name, value) in req.headers() {
                    headers.push((
                        name.to_string(),
                        value.to_str().unwrap_or_default().to_string(),
                    ));
                }
                if let Some(protocols) = req.headers().get("sec-websocket-protocol")
                    && protocols.to_str().unwrap().contains("uno")
                {
                    res.headers_mut()
                        .insert("sec-websocket-protocol", HeaderValue::from_static("uno"));
                }
                Ok(res)
            })
            .await;
            if let Ok(ws) = ws {
                let _ = tx.send((ws, headers));
            }
        }
    });
    (port, rx)
}

fn client_flow(url: &str, extra: Value) -> Value {
    let mut client = json!({
        "id": "c", "type": "websocket-client", "path": url, "tls": "", "wholemsg": "false",
        "hb": "0", "subprotocol": "", "headers": []
    });
    for (key, value) in extra.as_object().unwrap() {
        client[key] = value.clone();
    }
    json!([
        {"id": "in", "type": "websocket in", "z": "t", "name": "", "server": "", "client": "c",
         "x": 120, "y": 80, "wires": [["out"]]},
        {"id": "envia", "type": "websocket out", "z": "t", "name": "", "server": "", "client": "c",
         "x": 340, "y": 80, "wires": []},
        {"id": "st", "type": "status", "z": "t", "name": "", "scope": ["in"], "wires": [["estados"]]},
        {"id": "cat", "type": "catch", "z": "t", "name": "", "scope": null, "uncaught": false,
         "wires": [["errores"]]},
        {"id": "out", "type": "sink", "wires": []},
        {"id": "estados", "type": "sink", "wires": []},
        {"id": "errores", "type": "sink", "wires": []},
        client
    ])
}

async fn accepted(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<(Client, Vec<(String, String)>)>,
) -> (Client, Vec<(String, String)>) {
    timeout(WAIT, rx.recv())
        .await
        .expect("el cliente no se conectó")
        .unwrap()
}

#[tokio::test]
async fn client_sends_headers_and_subprotocol_and_reconnects() {
    let (port, mut conns) = test_server().await;
    let (rt, mut rx) = common::deploy(client_flow(
        &format!("ws://127.0.0.1:{port}/datos"),
        json!({
            "subprotocol": "uno, dos",
            "headers": [
                {"keyType": "other", "keyValue": "X-Prueba", "valueType": "other", "valueValue": "42"},
                {"keyType": "Authorization", "keyValue": "", "valueType": "other", "valueValue": "Bearer abc"},
                {"keyType": "other", "keyValue": "", "valueType": "other", "valueValue": "sin nombre"}
            ]
        }),
    ));

    let (mut server, headers) = accepted(&mut conns).await;
    let header = |name: &str| {
        headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(header("x-prueba"), Some("42"));
    assert_eq!(header("authorization"), Some("Bearer abc"));
    assert_eq!(header("sec-websocket-protocol"), Some("uno, dos"));
    let status = wait_status(&mut rx, "estados", "conectado").await;
    let first_session = status.get("status._session.id").cloned().unwrap();

    // Del servidor al flujo: texto y bytes intactos.
    server
        .send(Message::text("desde el servidor"))
        .await
        .unwrap();
    let msg = next_from(&mut rx, "out").await;
    assert_eq!(msg.get("payload"), Some(&variant!("desde el servidor")));
    assert_eq!(msg.get("_session.type"), Some(&variant!("websocket")));
    assert_eq!(msg.get("_session.id"), Some(&first_session));
    let data: Vec<u8> = (0..=255).collect();
    server.send(Message::binary(data.clone())).await.unwrap();
    let msg = next_from(&mut rx, "out").await;
    assert_eq!(msg.get("payload"), Some(&Variant::bytes(data.clone())));

    // Del flujo al servidor.
    rt.send("envia", Msg::with_payload(Variant::bytes(data.clone())))
        .await
        .unwrap();
    assert_eq!(recv(&mut server).await, Message::binary(data));
    rt.send("envia", Msg::with_payload(42)).await.unwrap();
    assert_eq!(recv(&mut server).await, Message::text("42"));
    // Como en Node-RED, un cliente no contesta a una `_session`: no la conoce.
    rt.send("envia", msg).await.unwrap();
    quiet(&mut server).await;

    // El servidor corta: el nodo se da por desconectado y vuelve a conectar.
    server.close(None).await.unwrap();
    drop(server);
    wait_status(&mut rx, "estados", "desconectado").await;
    let (mut server, _) = accepted(&mut conns).await;
    let status = wait_status(&mut rx, "estados", "conectado").await;
    assert_ne!(status.get("status._session.id"), Some(&first_session));
    rt.send("envia", Msg::with_payload("otra vez"))
        .await
        .unwrap();
    assert_eq!(recv(&mut server).await, Message::text("otra vez"));
}

#[tokio::test]
async fn client_retries_until_the_server_appears_and_send_failures_only_warn() {
    let port = common::free_port();
    let (rt, mut rx) = common::deploy(client_flow(
        &format!("ws://127.0.0.1:{port}/"),
        json!({"wholemsg": "true"}),
    ));
    // Sin servidor: error y desconectado.
    let status = wait_status(&mut rx, "estados", "error").await;
    assert_eq!(status.get("status.event"), Some(&variant!("error")));
    wait_status(&mut rx, "estados", "desconectado").await;

    // Enviar sin conexión solo deja un aviso en el log, como el `node.warn`
    // de Node-RED: no es un error que llegue a un `catch`. Los nodos
    // WebSocket de Node-RED no tienen errores que lleguen a un `catch`.
    rt.send("envia", Msg::with_payload("perdido"))
        .await
        .unwrap();

    // El servidor aparece y el cliente conecta en el siguiente intento (3 s).
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let (tcp, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    let mut server = accept_async(tcp).await.unwrap();
    wait_status(&mut rx, "estados", "conectado").await;

    // Con wholemsg, el mensaje entero en JSON en las dos direcciones.
    server
        .send(Message::text(r#"{"payload": {"n": 1}, "topic": "t"}"#))
        .await
        .unwrap();
    let msg = next_from(&mut rx, "out").await;
    assert_eq!(msg.get("payload"), Some(&variant!({"n": 1})));
    assert_eq!(msg.get("topic"), Some(&variant!("t")));
    let mut out = Msg::with_payload("hola");
    out.set("topic", "saludo").unwrap();
    rt.send("envia", out).await.unwrap();
    let Message::Text(text) = recv(&mut server).await else {
        panic!("se esperaba texto");
    };
    let sent: Value = serde_json::from_str(text.as_str()).unwrap();
    assert_eq!(sent["payload"], json!("hola"));
    assert_eq!(sent["topic"], json!("saludo"));

    let caught = timeout(Duration::from_millis(300), async {
        next_from(&mut rx, "errores").await
    })
    .await;
    assert!(caught.is_err(), "llegó un error inesperado: {caught:?}");
}

/// El servidor y el cliente en el mismo despliegue: el cliente no llama hasta
/// que la ruta está abierta. Si llamara antes, esperaría 3 s para reintentar y
/// se perdería lo que se enviase en ese rato. Los nodos arrancan a la vez, así
/// que se repite para dar con todos los órdenes.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn client_waits_for_a_listener_in_the_same_deploy() {
    for _ in 0..40 {
        let port = common::free_port();
        let mut flow = client_flow(&format!("ws://127.0.0.1:{port}/ws/propio"), json!({}));
        flow.as_array_mut().unwrap().push(json!(
            {"id": "s", "type": "websocket-listener", "path": "/ws/propio", "wholemsg": "false"}
        ));
        let (rt, mut rx) = deploy_on(port, flow);
        let first = next_from(&mut rx, "estados").await;
        assert_eq!(first.get("status.text"), Some(&variant!("conectado")));
        rt.shutdown().await;
    }
}

#[tokio::test]
async fn client_heartbeat_drops_a_silent_server() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    // Un ping por segundo («1» como lo guarda el editor).
    let (_rt, mut rx) = common::deploy(client_flow(
        &format!("ws://127.0.0.1:{port}/"),
        json!({"hb": "1"}),
    ));
    let (tcp, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    // Acepta el saludo y no vuelve a leer: nunca contesta a los ping.
    let server = accept_async(tcp).await.unwrap();
    wait_status(&mut rx, "estados", "conectado").await;
    let status = wait_status(&mut rx, "estados", "error").await;
    assert_eq!(status.get("status.fill"), Some(&variant!("red")));
    wait_status(&mut rx, "estados", "desconectado").await;
    drop(server);
    // Y vuelve a intentarlo.
    let reconnect = timeout(WAIT, listener.accept()).await.unwrap();
    assert!(reconnect.is_ok());
}

#[cfg(feature = "tls")]
#[tokio::test]
async fn client_wss_with_tls_config() {
    use std::sync::Arc;

    use rustls::ServerConfig;
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};

    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let (cert, key) = (certified.cert.pem(), certified.signing_key.serialize_pem());
    let config = ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        CertificateDer::pem_slice_iter(cert.as_bytes())
            .map(Result::unwrap)
            .collect(),
        PrivateKeyDer::from_pem_slice(key.as_bytes()).unwrap(),
    )
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    let mut flow = client_flow(
        &format!("wss://127.0.0.1:{port}/seguro"),
        json!({"tls": "tls"}),
    );
    flow.as_array_mut().unwrap().push(json!({
        "id": "tls", "type": "tls-config", "name": "", "cert": "", "key": "", "ca": "",
        "certname": "", "keyname": "", "caname": "", "servername": "localhost",
        "verifyservercert": true, "alpnprotocol": "", "credentials": {"cadata": cert}
    }));
    let (rt, mut rx) = common::deploy(flow);

    let (tcp, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    let tls = acceptor.accept(tcp).await.unwrap();
    let mut server = accept_async(tls).await.unwrap();
    wait_status(&mut rx, "estados", "conectado").await;
    server.send(Message::text("cifrado")).await.unwrap();
    assert_eq!(
        next_from(&mut rx, "out").await.get("payload"),
        Some(&variant!("cifrado"))
    );
    rt.send("envia", Msg::with_payload("respuesta"))
        .await
        .unwrap();
    assert_eq!(recv(&mut server).await, Message::text("respuesta"));
}

#[tokio::test]
async fn invalid_or_unsupported_config_fails_to_deploy() {
    let port = common::free_port();
    let with_config = |config: Value| {
        json!([
            {"id": "in", "type": "websocket in", "server": "l", "client": "", "wires": []},
            config
        ])
    };
    let cases = [
        // Sin nodo de configuración, o uno que no existe o no es WebSocket.
        json!([{"id": "in", "type": "websocket in", "server": "", "client": "", "wires": []}]),
        json!([{"id": "o", "type": "websocket out", "server": "nada", "client": "", "wires": []}]),
        with_config(json!({"id": "l", "type": "mqtt-broker", "broker": "localhost"})),
        // Ruta vacía, o una URL en un listener.
        with_config(
            json!({"id": "l", "type": "websocket-listener", "path": "", "wholemsg": "false"}),
        ),
        with_config(
            json!({"id": "l", "type": "websocket-listener", "path": "ws://localhost/x", "wholemsg": "false"}),
        ),
        // Un cliente sin URL ws:// o wss://, o con campos no válidos.
        with_config(json!({"id": "l", "type": "websocket-client", "path": "http://localhost/x"})),
        with_config(json!({"id": "l", "type": "websocket-client", "path": "/ruta"})),
        with_config(
            json!({"id": "l", "type": "websocket-client", "path": "ws://localhost/", "hb": "a"}),
        ),
        with_config(
            json!({"id": "l", "type": "websocket-client", "path": "ws://localhost/",
                           "wholemsg": "quizá"}),
        ),
        with_config(
            json!({"id": "l", "type": "websocket-client", "path": "ws://localhost/",
                           "headers": [{"keyType": "other", "keyValue": "mal nombre",
                                        "valueType": "other", "valueValue": "x"}]}),
        ),
        with_config(
            json!({"id": "l", "type": "websocket-client", "path": "wss://localhost/",
                           "tls": "no-existe"}),
        ),
    ];
    for flow in cases {
        let result = try_deploy_on(port, flow.clone());
        assert!(result.is_err(), "debería fallar: {flow}");
    }
}

#[tokio::test]
async fn duplicate_listener_path_keeps_the_first() {
    let port = common::free_port();
    let (_rt, mut rx) = deploy_on(
        port,
        json!([
            {"id": "in1", "type": "websocket in", "server": "l1", "client": "", "wires": [["uno"]]},
            {"id": "in2", "type": "websocket in", "server": "l2", "client": "", "wires": [["dos"]]},
            {"id": "uno", "type": "sink", "wires": []},
            {"id": "dos", "type": "sink", "wires": []},
            {"id": "l1", "type": "websocket-listener", "path": "/doble", "wholemsg": "false"},
            {"id": "l2", "type": "websocket-listener", "path": "doble", "wholemsg": "false"}
        ]),
    );
    let mut ws = connect(port, "/doble").await;
    ws.send(Message::text("x")).await.unwrap();
    let (sink, msg) = timeout(WAIT, rx.recv()).await.unwrap().unwrap();
    assert_eq!(sink, "uno");
    assert_eq!(msg.get("payload"), Some(&variant!("x")));
    let extra = timeout(Duration::from_millis(300), rx.recv()).await;
    assert!(extra.is_err(), "llegó un mensaje inesperado: {extra:?}");
}
