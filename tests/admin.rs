//! API de administración (la del editor de Node-RED) contra un servidor real
//! en 127.0.0.1: leer y desplegar flujos, credenciales, botones de `inject` y
//! `debug`, el WebSocket `/comms`, los `http in` en el mismo puerto y el
//! editor servido desde una instalación (de juguete) de Node-RED.
//!
//! Las rutas y respuestas son las que usa el editor de Node-RED 5.0
//! (`@node-red/editor-api`), comprobadas con el editor de verdad.
#![cfg(feature = "http")]

mod common;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::Arrivals;
use ferrored::admin::{Admin, AdminAuth, AdminOptions};
use ferrored::context::ContextStores;
use ferrored::nodes::http::{self, HttpMount, HttpSettings};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(5);

/// Un directorio vacío para cada test.
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ferrored-admin-{name}-{}-{}",
        std::process::id(),
        fastrand::u64(..)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct Server {
    admin: Admin,
    addr: SocketAddr,
    flows_file: PathBuf,
    arrivals: Arrivals,
    client: reqwest::Client,
}

impl Server {
    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    async fn get(&self, path: &str) -> (u16, String) {
        let response = self
            .client
            .get(self.url(path))
            .header("Node-RED-API-Version", "v2")
            .send()
            .await
            .unwrap();
        (response.status().as_u16(), response.text().await.unwrap())
    }

    async fn get_json(&self, path: &str) -> Value {
        let (status, body) = self.get(path).await;
        assert_eq!(status, 200, "GET {path}: {body}");
        serde_json::from_str(&body).unwrap()
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let response = self
            .client
            .post(self.url(path))
            .header("Node-RED-API-Version", "v2")
            .header("Node-RED-Deployment-Type", "full")
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// Despliega como el editor: con la revisión que tiene.
    async fn deploy(&self, flows: Value) -> (u16, Value) {
        let rev = self.get_json("/flows").await["rev"].clone();
        self.post("/flows", json!({"flows": flows, "rev": rev}))
            .await
    }
}

/// Arranca la API con los `http in` en el mismo puerto.
async fn start(name: &str, flows: Value, editor: Option<&Path>) -> Server {
    start_with(name, flows, editor, None).await
}

async fn start_with(name: &str, flows: Value, editor: Option<&Path>, auth: Option<AdminAuth>) -> Server {
    let dir = temp_dir(name);
    let flows_file = dir.join("flows.json");
    std::fs::write(&flows_file, flows.to_string()).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mount = HttpMount::new(addr);
    let (mut registry, arrivals) = common::registry();
    http::register(
        &mut registry,
        HttpSettings {
            mount: Some(mount.clone()),
            ..HttpSettings::default()
        },
    );
    let admin = Admin::new(AdminOptions {
        flows_file: flows_file.clone(),
        editor: editor.map(Path::to_path_buf),
        designer: false,
        function_modules: true,
        registry,
        stores: ContextStores::default(),
        mount: Some(mount),
        allowed_hosts: Vec::new(),
        auth,
    })
    .unwrap();
    admin.start().await.unwrap();
    let server = admin.clone();
    tokio::spawn(async move { server.serve(listener).await });
    Server {
        admin,
        addr,
        flows_file,
        arrivals,
        client: reqwest::Client::new(),
    }
}

async fn next(rx: &mut Arrivals) -> (String, ferrored::Msg) {
    timeout(WAIT, rx.recv())
        .await
        .expect("no llegó ningún mensaje")
        .expect("canal cerrado")
}

fn inject_to_sink() -> Value {
    json!([
        {"id": "t1", "type": "tab", "label": "Flujo 1"},
        {"id": "i1", "type": "inject", "z": "t1", "props": [{"p": "payload"}],
         "payload": "hola", "payloadType": "str", "repeat": "", "once": false, "wires": [["s1", "d1"]]},
        {"id": "s1", "type": "sink", "z": "t1", "wires": []},
        {"id": "d1", "type": "debug", "z": "t1", "active": true, "tosidebar": true,
         "complete": "false", "wires": []}
    ])
}

#[tokio::test]
async fn get_flows_in_both_api_versions() {
    let server = start("get", inject_to_sink(), None).await;
    let v2 = server.get_json("/flows").await;
    assert_eq!(v2["flows"], inject_to_sink());
    assert!(v2["rev"].is_string());

    // Sin la cabecera de la versión 2, solo el array.
    let v1: Value = server
        .client
        .get(server.url("/flows"))
        .send()
        .await
        .unwrap()
        .json_text()
        .await;
    assert_eq!(v1, inject_to_sink());
    assert_eq!(
        server.get_json("/flows/state").await,
        json!({"state": "start"})
    );
    server.admin.shutdown().await;
}

/// Un fichero con un nodo inválido no impide arrancar: queda parado y se
/// arregla desplegando.
#[tokio::test]
async fn an_invalid_node_leaves_the_flows_stopped_until_it_is_fixed() {
    let mut flows = inject_to_sink();
    flows.as_array_mut().unwrap().push(json!(
        {"id": "j1", "type": "json", "z": "t1", "name": "malo", "property": "a..b", "wires": [[]]}
    ));
    let mut server = start("stopped", flows.clone(), None).await;

    let state = server.get_json("/flows/state").await;
    assert_eq!(state["state"], "stop");
    assert_eq!(state["node"], "j1");
    assert!(state["message"].as_str().unwrap().contains("malo"), "{state}");
    assert_eq!(server.get_json("/flows").await["flows"], flows);
    assert_eq!(server.admin.node_count().await, 0);

    // Un despliegue que tampoco vale no cambia nada.
    let deploy = |flows: Value| {
        server
            .client
            .post(server.url("/flows"))
            .header("content-type", "application/json")
            .body(flows.to_string())
            .send()
    };
    assert_eq!(deploy(flows.clone()).await.unwrap().status(), 400);
    assert_eq!(server.get_json("/flows/state").await["state"], "stop");

    flows[4]["property"] = json!("payload");
    assert!(deploy(flows).await.unwrap().status().is_success());
    assert_eq!(server.get_json("/flows/state").await, json!({"state": "start"}));
    let inject = server.client.post(server.url("/inject/i1")).send().await.unwrap();
    assert_eq!(inject.status(), 200);
    assert_eq!(next(&mut server.arrivals).await.0, "s1");
    server.admin.shutdown().await;
}

/// Un fichero que no se entiende sí impide arrancar, y no se toca.
#[tokio::test]
async fn an_unreadable_file_is_still_an_error() {
    let flows_file = temp_dir("unreadable").join("flows.json");
    std::fs::write(&flows_file, "[{\"id\":").unwrap();
    let admin = Admin::new(AdminOptions {
        flows_file: flows_file.clone(),
        editor: None,
        designer: false,
        function_modules: false,
        registry: ferrored::Registry::with_builtins(),
        stores: ContextStores::default(),
        mount: None,
        allowed_hosts: Vec::new(),
        auth: None,
    })
    .unwrap();
    assert!(admin.start().await.is_err());
    assert_eq!(std::fs::read_to_string(&flows_file).unwrap(), "[{\"id\":");
}

#[tokio::test]
async fn deploy_replaces_the_running_flows_and_saves_them() {
    let mut server = start("deploy", json!([]), None).await;
    let (status, body) = server.deploy(inject_to_sink()).await;
    assert_eq!(status, 200, "{body}");
    let rev = body["rev"].as_str().unwrap().to_string();
    assert_eq!(server.get_json("/flows").await["rev"], rev);

    // Lo desplegado está en marcha: el botón del inject llega al sink.
    let response = server
        .client
        .post(server.url("/inject/i1"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let (id, msg) = next(&mut server.arrivals).await;
    assert_eq!(id, "s1");
    assert_eq!(msg.get("payload").and_then(|v| v.as_str()), Some("hola"));

    // Y está guardado.
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(&server.flows_file).unwrap()).unwrap();
    assert_eq!(saved, inject_to_sink());

    // Un inject que no existe.
    let response = server
        .client
        .post(server.url("/inject/nada"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 404);
    server.admin.shutdown().await;
}

#[tokio::test]
async fn stale_revision_is_rejected() {
    let server = start("rev", json!([]), None).await;
    let (status, body) = server
        .post("/flows", json!({"flows": inject_to_sink(), "rev": "otra"}))
        .await;
    assert_eq!(status, 409);
    assert_eq!(body["code"], "version_mismatch");
    assert_eq!(server.get_json("/flows").await["flows"], json!([]));
    server.admin.shutdown().await;
}

#[tokio::test]
async fn invalid_flows_keep_the_previous_deployment() {
    let mut server = start("invalid", inject_to_sink(), None).await;
    let before = server.get_json("/flows").await;

    // Un nodo conocido con una configuración que no se puede desplegar.
    let bad = json!([{"id": "d9", "type": "debug", "targetType": "jsonata", "complete": "payload", "wires": []}]);
    let (status, body) = server.deploy(bad).await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["message"].as_str().unwrap().contains("JSONata"),
        "{body}"
    );

    // Algo que ni siquiera son flujos.
    let (status, _) = server
        .post("/flows", json!({"flows": "no", "rev": before["rev"]}))
        .await;
    assert_eq!(status, 400);

    // Sigue lo anterior, en marcha.
    assert_eq!(server.get_json("/flows").await, before);
    server
        .client
        .post(server.url("/inject/i1"))
        .send()
        .await
        .unwrap();
    assert_eq!(next(&mut server.arrivals).await.0, "s1");
    server.admin.shutdown().await;
}

#[tokio::test]
async fn link_nodes_can_be_deployed_from_the_editor() {
    // Como los guarda el editor, con el enlace en los dos extremos.
    let flows = json!([
        {"id": "t1", "type": "tab", "label": "Uno", "disabled": false, "info": ""},
        {"id": "t2", "type": "tab", "label": "Dos", "disabled": false, "info": ""},
        {"id": "i1", "type": "inject", "z": "t1", "name": "", "props": [{"p": "payload"}], "repeat": "",
         "crontab": "", "once": false, "onceDelay": 0.1, "topic": "", "payload": "1", "payloadType": "num",
         "x": 100, "y": 40, "wires": [["lc"]]},
        {"id": "lc", "type": "link call", "z": "t1", "name": "", "links": ["li1"], "linkType": "static",
         "timeout": "30", "x": 250, "y": 40, "wires": [["lo2"]]},
        {"id": "li1", "type": "link in", "z": "t2", "name": "servicio", "links": [], "x": 60, "y": 40, "wires": [["lo1"]]},
        {"id": "lo1", "type": "link out", "z": "t2", "name": "", "mode": "return", "links": [], "x": 200, "y": 40, "wires": []},
        {"id": "lo2", "type": "link out", "z": "t1", "name": "", "mode": "link", "links": ["li2"], "x": 400, "y": 40, "wires": []},
        {"id": "li2", "type": "link in", "z": "t2", "name": "", "links": ["lo2"], "x": 60, "y": 100, "wires": [["s1"]]},
        {"id": "s1", "type": "sink", "z": "t2", "x": 200, "y": 100, "wires": []}
    ]);
    let mut server = start("link", json!([]), None).await;
    let (status, body) = server.deploy(flows.clone()).await;
    assert_eq!(status, 200, "{body}");
    // Vuelven tal cual: los cables de los enlaces son cosa del runtime.
    assert_eq!(server.get_json("/flows").await["flows"], flows);
    let response = server.client.post(server.url("/inject/i1")).send().await;
    assert_eq!(response.unwrap().status().as_u16(), 200);
    let (sink, msg) = next(&mut server.arrivals).await;
    assert_eq!(sink, "s1");
    assert_eq!(msg.get("payload"), Some(&ferrored::Variant::from(1)));
    server.admin.shutdown().await;
}

#[tokio::test]
async fn credentials_stay_on_the_server() {
    let flows = json!([
        {"id": "b1", "type": "mqtt-broker", "broker": "127.0.0.1", "port": "1",
         "credentials": {"user": "ana", "password": "secreto"}}
    ]);
    let server = start("cred", flows.clone(), None).await;
    let got = server.get_json("/flows").await;
    assert_eq!(
        got["flows"],
        json!([{"id": "b1", "type": "mqtt-broker", "broker": "127.0.0.1", "port": "1"}])
    );
    assert_eq!(
        server.get_json("/credentials/mqtt-broker/b1").await,
        json!({"has_user": true, "user": "ana", "has_password": true})
    );

    // El editor cambia el broker sin tocar la contraseña.
    let sent = json!([{"id": "b1", "type": "mqtt-broker", "broker": "localhost", "port": "1",
                       "credentials": {"user": "ana", "password": "__PWRD__", "has_password": true}}]);
    let (status, _) = server.deploy(sent).await;
    assert_eq!(status, 200);
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(&server.flows_file).unwrap()).unwrap();
    assert_eq!(saved[0]["broker"], "localhost");
    assert_eq!(
        saved[0]["credentials"],
        json!({"user": "ana", "password": "secreto"})
    );
    server.admin.shutdown().await;
}

/// Los valores de las variables `cred` de una pestaña no salen nunca, tenga el
/// nombre que tenga la variable, y no se quedan en el fichero cuando sobran.
#[tokio::test]
async fn tab_credentials_never_leave_and_do_not_linger() {
    let flows = json!([
        {"id": "t1", "type": "tab", "label": "T", "env": [
            {"name": "CLAVE_API", "type": "cred"}, {"name": "OTRA", "type": "cred"},
            {"name": "MANO", "type": "cred", "value": "secreto-3"}, {"name": "URL", "type": "str", "value": "x"}],
         "credentials": {"CLAVE_API": "secreto-1", "OTRA": "secreto-2"}},
        {"id": "f1", "type": "function", "z": "t1", "func": "msg.payload = [env.get('CLAVE_API'), env.get('MANO')]; return msg;",
         "outputs": 1, "wires": [["s1"]]},
        {"id": "i1", "type": "inject", "z": "t1", "props": [], "repeat": "", "once": false, "wires": [["f1"]]},
        {"id": "s1", "type": "sink", "z": "t1", "wires": []}
    ]);
    let mut server = start("cred-tab", flows, None).await;
    let saved = |server: &Server| -> Value {
        serde_json::from_str(&std::fs::read_to_string(&server.flows_file).unwrap()).unwrap()
    };
    for path in ["/flows", "/credentials/tab/t1", "/credentials/tab/t1?valores=CLAVE_API,OTRA,MANO"] {
        let (_, body) = server.get(path).await;
        assert!(!body.contains("secreto"), "GET {path}: {body}");
    }
    assert_eq!(
        server.get_json("/credentials/tab/t1").await,
        json!({"has_CLAVE_API": true, "has_OTRA": true, "has_MANO": true})
    );

    // Desplegar lo mismo que se ha leído conserva los tres valores.
    let mut got = server.get_json("/flows").await["flows"].clone();
    assert_eq!(server.deploy(got.clone()).await.0, 200);
    let all = json!({"MANO": "secreto-3", "CLAVE_API": "secreto-1", "OTRA": "secreto-2"});
    assert_eq!(saved(&server)[0]["credentials"], all);
    server.post("/inject/i1", json!({})).await;
    let (_, msg) = next(&mut server.arrivals).await;
    assert_eq!(msg.get("payload"), Some(&ferrored::variant!(["secreto-1", "secreto-3"])));

    // Una cambia de nombre, otra de tipo y a la tercera se le pone otro valor.
    got[0]["env"] = json!([
        {"name": "CLAVE_NUEVA", "type": "cred"}, {"name": "OTRA", "type": "str", "value": "a la vista"},
        {"name": "MANO", "type": "cred"}]);
    got[0]["credentials"] = json!({"CLAVE_NUEVA": "__PWRD__", "MANO": "secreto-4", "has_MANO": true, "SOBRA": "x"});
    assert_eq!(server.deploy(got.clone()).await.0, 200);
    assert_eq!(saved(&server)[0]["credentials"], json!({"MANO": "secreto-4"}));

    // Vaciarla la borra.
    got[0]["credentials"] = json!({"MANO": ""});
    assert_eq!(server.deploy(got).await.0, 200);
    assert_eq!(saved(&server)[0].get("credentials"), None);
    server.admin.shutdown().await;
}

#[tokio::test]
async fn reload_reads_the_file_again() {
    let mut server = start("reload", json!([]), None).await;
    std::fs::write(&server.flows_file, inject_to_sink().to_string()).unwrap();
    let response = server
        .client
        .post(server.url("/flows"))
        .header("Node-RED-API-Version", "v2")
        .header("Node-RED-Deployment-Type", "reload")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(server.get_json("/flows").await["flows"], inject_to_sink());
    server
        .client
        .post(server.url("/inject/i1"))
        .send()
        .await
        .unwrap();
    assert_eq!(next(&mut server.arrivals).await.0, "s1");
    server.admin.shutdown().await;
}

#[tokio::test]
async fn http_in_shares_the_admin_port() {
    let flows = json!([
        {"id": "h1", "type": "http in", "url": "/hola", "method": "get", "wires": [["c1"]]},
        {"id": "c1", "type": "change", "rules": [{"t": "set", "p": "payload", "pt": "msg", "to": "mundo", "tot": "str"}],
         "wires": [["r1"]]},
        {"id": "r1", "type": "http response", "statusCode": "", "headers": {}, "wires": []}
    ]);
    let server = start("httpin", flows.clone(), None).await;
    assert_eq!(server.get("/hola").await, (200, "mundo".to_string()));
    // Las rutas de la API van antes que las del flujo.
    assert_eq!(server.get_json("/flows").await["flows"], flows);

    // Tras desplegar otra cosa, la ruta ya no existe.
    let (status, _) = server.deploy(json!([])).await;
    assert_eq!(status, 200);
    assert_eq!(server.get("/hola").await.0, 404);
    server.admin.shutdown().await;
}

#[tokio::test]
async fn context_can_be_read_from_the_editor() {
    let flows = json!([
        {"id": "i1", "type": "inject", "z": "t1", "props": [{"p": "payload"}], "payload": "7",
         "payloadType": "num", "wires": [["c1"]]},
        {"id": "c1", "type": "change", "z": "t1",
         "rules": [{"t": "set", "p": "cuenta", "pt": "global", "to": "payload", "tot": "msg"}], "wires": [["s1"]]},
        {"id": "s1", "type": "sink", "z": "t1", "wires": []}
    ]);
    let mut server = start("context", flows, None).await;
    server
        .client
        .post(server.url("/inject/i1"))
        .send()
        .await
        .unwrap();
    next(&mut server.arrivals).await;
    assert_eq!(
        server.get_json("/context/global").await,
        json!({"memory": {"cuenta": {"msg": "7", "format": "number"}}})
    );
    assert_eq!(
        server.get_json("/context/global/cuenta?store=memory").await,
        json!({"msg": "7", "format": "number"})
    );
    let response = server
        .client
        .delete(server.url("/context/global/cuenta?store=memory"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 204);
    assert_eq!(
        server.get_json("/context/global").await,
        json!({"memory": {}})
    );
    server.admin.shutdown().await;
}

// ---------------------------------------------------------------------------
// WebSocket `/comms`

/// Un cliente de WebSocket mínimo, como el del editor.
struct Comms(TcpStream);

impl Comms {
    async fn connect(addr: SocketAddr) -> Comms {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "GET /comms HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
        }
        let head = String::from_utf8(head).unwrap();
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        assert!(
            head.to_lowercase()
                .contains("sec-websocket-accept: s3pplmbitxaq9kygzzhzrbk+xoo="),
            "{head}"
        );
        Comms(stream)
    }

    async fn send(&mut self, value: Value) {
        let payload = value.to_string().into_bytes();
        assert!(payload.len() < 126);
        let mask = [1u8, 2, 3, 4];
        let mut frame = vec![0x81, 0x80 | payload.len() as u8];
        frame.extend_from_slice(&mask);
        frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.0.write_all(&frame).await.unwrap();
    }

    async fn subscribe(&mut self, topic: &str) {
        self.send(json!({"subscribe": topic})).await;
    }

    /// El siguiente evento de ese tema (salta los demás, como el latido).
    async fn next(&mut self, topic: &str) -> Value {
        timeout(WAIT, async {
            loop {
                let head = [
                    self.0.read_u8().await.unwrap(),
                    self.0.read_u8().await.unwrap(),
                ];
                assert_eq!(head[0] & 0x0F, 1, "se esperaba texto");
                let len = match head[1] & 0x7F {
                    126 => self.0.read_u16().await.unwrap() as usize,
                    127 => self.0.read_u64().await.unwrap() as usize,
                    n => n as usize,
                };
                let mut payload = vec![0; len];
                self.0.read_exact(&mut payload).await.unwrap();
                let events: Value = serde_json::from_slice(&payload).unwrap();
                if let Some(event) = events
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|e| e["topic"] == topic)
                {
                    return event["data"].clone();
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no llegó ningún evento «{topic}»"))
    }
}

#[tokio::test]
async fn comms_sends_deploys_debug_and_status() {
    let server = start("comms", json!([]), None).await;
    let mut comms = Comms::connect(server.addr).await;

    // Lo último desplegado se recuerda para quien se suscribe después.
    comms.subscribe("notification/#").await;
    let rev = server.get_json("/flows").await["rev"].clone();
    assert_eq!(
        comms.next("notification/runtime-deploy").await,
        json!({"revision": rev})
    );

    comms.subscribe("debug").await;
    comms.subscribe("status/#").await;
    let flows = json!([
        {"id": "t1", "type": "tab", "label": "Flujo 1"},
        {"id": "i1", "type": "inject", "z": "t1", "props": [{"p": "payload"}],
         "payload": "{\"a\":1}", "payloadType": "json", "wires": [["d1", "f1"]]},
        {"id": "d1", "type": "debug", "z": "t1", "name": "ver", "active": true, "complete": "false", "wires": []},
        {"id": "f1", "type": "function", "z": "t1",
         "func": "node.status({fill: 'green', shape: 'dot', text: 'visto'});\nthrow new Error('mal');", "outputs": 1, "wires": [[]]}
    ]);
    let (status, body) = server.deploy(flows).await;
    assert_eq!(status, 200);
    assert_eq!(
        comms.next("notification/runtime-deploy").await,
        json!({"revision": body["rev"]})
    );

    server
        .client
        .post(server.url("/inject/i1"))
        .send()
        .await
        .unwrap();
    let debug = comms.next("debug").await;
    assert_eq!(debug["id"], "d1");
    assert_eq!(debug["z"], "t1");
    assert_eq!(debug["name"], "ver");
    assert_eq!(debug["property"], "payload");
    assert_eq!(debug["format"], "Object");
    assert_eq!(debug["msg"], r#"{"a":1}"#);

    assert_eq!(
        comms.next("status/f1").await,
        json!({"fill": "green", "shape": "dot", "text": "visto"})
    );
    // El error del function también va a la barra de depuración.
    let error = comms.next("debug").await;
    assert_eq!(error["id"], "f1");
    assert_eq!(error["level"], 20);
    assert!(error["msg"].as_str().unwrap().contains("mal"), "{error}");

    // Con el debug desactivado desde el editor, no llega nada de él.
    let response = server
        .client
        .post(server.url("/debug/d1/disable"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 201);
    server
        .client
        .post(server.url("/inject/i1"))
        .send()
        .await
        .unwrap();
    assert_eq!(comms.next("debug").await["id"], "f1");
    let response = server
        .client
        .post(server.url("/debug/d1/enable"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    server
        .client
        .post(server.url("/inject/i1"))
        .send()
        .await
        .unwrap();
    assert_eq!(comms.next("debug").await["id"], "d1");
    server.admin.shutdown().await;
}

// ---------------------------------------------------------------------------
// El editor

/// Una instalación de Node-RED de juguete, con la misma estructura de
/// carpetas que deja `npm install node-red`.
fn fake_node_red() -> PathBuf {
    let root = temp_dir("node-red");
    let scope = root.join("node_modules/@node-red");
    let write = |rel: &str, text: &str| {
        let path = scope.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "nodes/package.json",
        r#"{"name": "@node-red/nodes", "version": "9.9.9"}"#,
    );
    write(
        "nodes/core/common/20-inject.html",
        "<script type=\"text/javascript\">RED.nodes.registerType('inject', {});</script>",
    );
    write("nodes/core/common/20-inject.js", "");
    write(
        "nodes/locales/en-US/common/20-inject.html",
        "<script data-help-name=\"inject\">ayuda en</script>",
    );
    write(
        "nodes/locales/es-ES/common/20-inject.html",
        "<script data-help-name=\"inject\">ayuda es</script>",
    );
    write(
        "nodes/locales/en-US/messages.json",
        r#"{"inject": {"label": "inject"}}"#,
    );
    write("nodes/icons/inject.svg", "<svg/>");
    write(
        "nodes/core/common/lib/debug/debug-utils.js",
        "// utilidades",
    );
    write(
        "editor-client/templates/index.mst",
        "<title>{{ page.title }}</title><script src=\"{{{ asset.red }}}?v={{ cacheBuster }}\"></script>",
    );
    write("editor-client/public/red/red.min.js", "var RED = {};");
    write(
        "editor-client/locales/en-US/editor.json",
        r#"{"common": {}}"#,
    );
    write(
        "editor-client/locales/es-ES/editor.json",
        r#"{"comun": {}}"#,
    );
    std::fs::create_dir_all(root.join("node_modules/node-red")).unwrap();
    std::fs::write(
        root.join("node_modules/node-red/package.json"),
        r#"{"name": "node-red", "version": "9.9.9"}"#,
    )
    .unwrap();

    // Un módulo de terceros.
    let contrib = root.join("node_modules/node-red-contrib-prueba");
    std::fs::create_dir_all(contrib.join("nodos/locales/en-US")).unwrap();
    std::fs::create_dir_all(contrib.join("resources")).unwrap();
    std::fs::write(
        contrib.join("package.json"),
        r#"{"name": "node-red-contrib-prueba", "version": "1.2.3", "node-red": {"nodes": {"prueba": "nodos/prueba.js"}}}"#,
    )
    .unwrap();
    std::fs::write(contrib.join("nodos/prueba.js"), "").unwrap();
    std::fs::write(
        contrib.join("nodos/prueba.html"),
        "<script>RED.nodes.registerType(\"prueba\", {});</script>",
    )
    .unwrap();
    std::fs::write(
        contrib.join("nodos/locales/en-US/prueba.json"),
        r#"{"prueba": {"hola": "hello"}}"#,
    )
    .unwrap();
    std::fs::write(contrib.join("resources/lib.js"), "// recurso").unwrap();
    root
}

#[tokio::test]
async fn serves_the_editor_from_a_node_red_install() {
    let install = fake_node_red();
    let server = start("editor", json!([]), Some(&install)).await;

    let (status, page) = server.get("/").await;
    assert_eq!(status, 200);
    assert_eq!(
        page,
        "<title>ferrored</title><script src=\"red/red.min.js?v=9.9.9\"></script>"
    );
    assert_eq!(
        server.get("/red/red.min.js").await,
        (200, "var RED = {};".to_string())
    );
    assert_eq!(server.get("/red/../../nodes/package.json").await.0, 404);
    assert_eq!(
        server.get("/debug/view/debug-utils.js").await,
        (200, "// utilidades".to_string())
    );
    assert_eq!(
        server
            .get("/resources/node-red-contrib-prueba/lib.js")
            .await,
        (200, "// recurso".to_string())
    );
    assert_eq!(
        server.get("/icons/node-red/inject.svg").await,
        (200, "<svg/>".to_string())
    );

    let settings = server.get_json("/settings").await;
    assert_eq!(settings["version"], "9.9.9");
    // Sin esto el editor quita a los `function` los módulos que piden.
    assert_eq!(settings["functionExternalModules"], true);
    assert_eq!(
        settings["editorTheme"]["languages"],
        json!(["en-US", "es-ES"])
    );
    assert_eq!(
        server.get_json("/locales/editor?lng=es-ES").await,
        json!({"comun": {}})
    );
    assert_eq!(
        server.get_json("/locales/node-red?lng=en-US").await,
        json!({"inject": {"label": "inject"}})
    );
    assert_eq!(
        server.get_json("/locales/editor?lng=xx").await,
        json!({"common": {}})
    );
    assert_eq!(
        server.get_json("/icons").await["node-red"],
        json!(["inject.svg"])
    );
    assert_eq!(
        server.get_json("/nodes/messages?lng=en-US").await,
        json!({"node-red-contrib-prueba": {"prueba": {"hola": "hello"}}})
    );

    let list = server
        .client
        .get(server.url("/nodes"))
        .header("Accept", "application/json")
        .send()
        .await
        .unwrap()
        .json_text()
        .await;
    assert_eq!(list[0]["id"], "node-red/inject");
    assert_eq!(list[0]["types"], json!(["inject"]));
    assert_eq!(list[1]["id"], "node-red-contrib-prueba/prueba");
    assert_eq!(list[1]["version"], "1.2.3");

    let html = server
        .client
        .get(server.url("/nodes"))
        .header("Accept", "text/html")
        .header("Accept-Language", "es-ES,es;q=0.9")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        html.contains("<!-- --- [red-module:node-red/inject] --- -->"),
        "{html}"
    );
    assert!(html.contains("ayuda es"), "{html}");
    assert!(html.contains("registerType(\"prueba\""), "{html}");
    server.admin.shutdown().await;
}

#[tokio::test]
async fn without_editor_only_the_api() {
    let server = start("api", json!([]), None).await;
    let (status, page) = server.get("/").await;
    assert_eq!(status, 200);
    assert!(page.contains("--editor"), "{page}");
    assert_eq!(server.get("/red/red.min.js").await.0, 404);
    assert_eq!(server.get_json("/nodes").await, json!([]));
    server.admin.shutdown().await;
}

#[test]
fn a_folder_without_node_red_is_an_error() {
    let dir = temp_dir("vacio");
    let error = Admin::new(AdminOptions {
        flows_file: dir.join("flows.json"),
        editor: Some(dir.clone()),
        designer: false,
        function_modules: false,
        registry: ferrored::Registry::with_builtins(),
        stores: ContextStores::default(),
        mount: None,
        allowed_hosts: Vec::new(),
        auth: None,
    })
    .err()
    .expect("debería fallar");
    assert!(
        error.to_string().contains("npm install node-red"),
        "{error}"
    );
}

/// `Response::json` necesita una feature de reqwest que no usamos.
trait JsonText {
    async fn json_text(self) -> Value;
}

impl JsonText for reqwest::Response {
    async fn json_text(self) -> Value {
        serde_json::from_str(&self.text().await.unwrap()).unwrap()
    }
}

/// Una página ajena no puede desplegar con un POST «simple» (CSRF), aunque la
/// API escuche en 127.0.0.1; el propio editor (mismo origen) sí.
#[tokio::test]
async fn cross_site_deploys_are_rejected() {
    let server = start("csrf", inject_to_sink(), None).await;
    let flows = json!([{"id": "t9", "type": "tab", "label": "ajeno"}]);
    let response = server
        .client
        .post(server.url("/flows"))
        .header("content-type", "text/plain")
        .header("origin", "http://evil.example")
        .body(flows.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 403);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&server.flows_file).unwrap()).unwrap();
    assert_eq!(saved, inject_to_sink(), "no debe haber desplegado nada");

    let response = server
        .client
        .post(server.url("/inject/i1"))
        .header("origin", format!("http://{}", server.addr))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
}

/// Con DNS rebinding, el navegador manda el nombre del atacante en `Host`.
#[tokio::test]
async fn unknown_host_names_are_rejected() {
    let server = start("rebinding", inject_to_sink(), None).await;
    let response = server
        .client
        .get(server.url("/flows"))
        .header("host", format!("evil.example:{}", server.addr.port()))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 403);
    let response = server
        .client
        .get(server.url("/flows"))
        .header("host", format!("localhost:{}", server.addr.port()))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
}

/// El WebSocket `/comms` desde otra web no se abre (los WebSocket no siguen
/// la política del mismo origen).
#[tokio::test]
async fn cross_site_websocket_is_rejected() {
    let server = start("cswsh", inject_to_sink(), None).await;
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    let request = format!(
        "GET /comms HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Origin: http://evil.example\r\n\r\n",
        server.addr
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut buf = [0u8; 64];
    let n = timeout(WAIT, stream.read(&mut buf)).await.unwrap().unwrap();
    let head = String::from_utf8_lossy(&buf[..n]);
    assert!(head.starts_with("HTTP/1.1 403"), "{head}");
}

// ---------------------------------------------------------------------------
// Usuarios y contraseñas (`--admin-usuarios`)

/// Dos usuarios: «ana», con todos los permisos, y «leo», que solo lee. Los
/// hashes son los de «clave-ana» y «clave-leo» con el coste mínimo.
fn users(session_seconds: u64) -> AdminAuth {
    let hash = |password: &str| bcrypt::hash(password, 4).unwrap();
    let config = json!({
        "type": "credentials",
        "sessionExpiryTime": session_seconds,
        "users": [
            {"username": "ana", "password": hash("clave-ana"), "permissions": "*"},
            {"username": "leo", "password": hash("clave-leo"), "permissions": "read"},
        ],
    });
    AdminAuth::from_json(&config.to_string()).unwrap()
}

impl Server {
    /// Como la pantalla de acceso del editor: un formulario.
    async fn login(&self, username: &str, password: &str) -> (u16, Value) {
        let body = form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", "node-red-editor")
            .append_pair("grant_type", "password")
            .append_pair("scope", "")
            .append_pair("username", username)
            .append_pair("password", password)
            .finish();
        let request = self.client.post(self.url("/auth/token"));
        let request = request.header("content-type", "application/x-www-form-urlencoded; charset=UTF-8");
        let response = request.body(body).send().await.unwrap();
        (response.status().as_u16(), response.json_text().await)
    }

    async fn token(&self, username: &str, password: &str) -> String {
        let (status, body) = self.login(username, password).await;
        assert_eq!(status, 200, "{body}");
        body["access_token"].as_str().unwrap().to_string()
    }

    /// Una petición con un token (vacío: sin él).
    async fn with_token(&self, method: &str, path: &str, token: &str, body: Value) -> (u16, String) {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut request = self
            .client
            .request(method, self.url(path))
            .header("Node-RED-API-Version", "v2")
            .header("content-type", "application/json");
        if !token.is_empty() {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let response = request.body(body.to_string()).send().await.unwrap();
        (response.status().as_u16(), response.text().await.unwrap())
    }

    async fn read(&self, path: &str, token: &str) -> Value {
        let (status, body) = self.with_token("GET", path, token, json!({})).await;
        assert_eq!(status, 200, "GET {path}: {body}");
        serde_json::from_str(&body).unwrap()
    }
}

const READS: &[&str] = &[
    "/flows", "/flows/state", "/settings", "/settings/user", "/nodes", "/nodes/messages", "/icons",
    "/plugins", "/plugins/messages", "/credentials/mqtt-broker/b1", "/context/global",
];

const WRITES: &[(&str, &str)] = &[
    ("POST", "/flows"),
    ("POST", "/settings/user"),
    ("DELETE", "/context/global/x?store=memory"),
    ("POST", "/inject/i1"),
    ("POST", "/debug/disable"),
    ("POST", "/debug/d1/disable"),
];

#[tokio::test]
async fn the_api_needs_a_token_and_the_right_permission() {
    let install = fake_node_red();
    let server = start_with("auth", inject_to_sink(), Some(&install), Some(users(60))).await;

    // Sin token, o con uno inventado, nada de la API.
    for token in ["", "inventado"] {
        for path in READS {
            assert_eq!(server.with_token("GET", path, token, json!({})).await.0, 401, "GET {path}");
        }
        for (method, path) in WRITES {
            assert_eq!(server.with_token(method, path, token, json!([])).await.0, 401, "{method} {path}");
        }
        assert_eq!(server.with_token("POST", "/auth/revoke", token, json!({})).await.0, 401);
        // Ni disimulando la ruta.
        for path in ["//flows", "/%66lows", "/flows%2Fstate", "/flows?access_token=x"] {
            assert_eq!(server.with_token("GET", path, token, json!({})).await.0, 401, "GET {path}");
        }
    }

    // Lo que carga el navegador antes de entrar sí es público.
    for path in [
        "/", "/red/red.min.js", "/theme", "/locales/editor?lng=es-ES", "/icons/node-red/inject.svg",
        "/resources/node-red-contrib-prueba/lib.js", "/debug/view/debug-utils.js", "/auth/login",
    ] {
        assert_eq!(server.get(path).await.0, 200, "GET {path}");
    }

    // «leo» lee todo y no cambia nada.
    let leo = server.token("leo", "clave-leo").await;
    for path in READS {
        assert_eq!(server.with_token("GET", path, &leo, json!({})).await.0, 200, "GET {path}");
    }
    for (method, path) in WRITES {
        assert_eq!(server.with_token(method, path, &leo, json!([])).await.0, 401, "{method} {path}");
    }
    assert_eq!(server.read("/flows", &leo).await["flows"], inject_to_sink());
    assert_eq!(
        server.read("/settings", &leo).await["user"],
        json!({"username": "leo", "permissions": ["read"]})
    );

    // «ana» puede con todo.
    let ana = server.token("ana", "clave-ana").await;
    let rev = server.read("/flows", &ana).await["rev"].clone();
    let deploy = json!({"flows": inject_to_sink(), "rev": rev});
    assert_eq!(server.with_token("POST", "/flows", &ana, deploy).await.0, 200);
    assert_eq!(server.with_token("POST", "/inject/i1", &ana, json!({})).await.0, 200);
    assert_eq!(server.with_token("POST", "/debug/d1/disable", &ana, json!({})).await.0, 201);

    // Los ajustes del editor son de cada usuario.
    assert_eq!(server.with_token("POST", "/settings/user", &ana, json!({"a": 1})).await.0, 204);
    assert_eq!(server.read("/settings/user", &ana).await, json!({"a": 1}));
    assert_eq!(server.read("/settings/user", &leo).await, json!({}));
    server.admin.shutdown().await;
}

#[tokio::test]
async fn login_answers_like_node_red() {
    let server = start_with("login", json!([]), None, Some(users(60))).await;
    let login = server.get_json("/auth/login").await;
    assert_eq!(login["type"], "credentials");
    assert_eq!(login["prompts"][0], json!({"id": "username", "type": "text", "label": "user.username"}));
    assert_eq!(login["prompts"][1]["type"], "password");

    let (status, body) = server.login("ana", "clave-ana").await;
    assert_eq!(status, 200);
    assert_eq!(body["token_type"], "Bearer");
    assert_eq!(body["expires_in"], 60);

    for (user, password) in [("ana", "clave-leo"), ("nadie", "clave-ana"), ("ana", "CLAVE-ANA")] {
        let (status, body) = server.login(user, password).await;
        assert_eq!((status, &body["error"]), (403, &json!("invalid_grant")), "{user}");
    }
    assert_eq!(server.login("", "x").await.0, 400);

    // También como JSON, como node-red-admin, y pidiendo menos permisos.
    let ask = |client: &str, grant: &str, scope: &str| {
        json!({"client_id": client, "grant_type": grant, "scope": scope,
               "username": "ana", "password": "clave-ana"})
    };
    let token = |body: Value| server.with_token("POST", "/auth/token", "", body);
    let (status, body) = token(ask("node-red-admin", "password", "flows.read")).await;
    assert_eq!(status, 200, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    let narrow = body["access_token"].as_str().unwrap();
    assert_eq!(server.with_token("GET", "/flows", narrow, json!({})).await.0, 200);
    assert_eq!(server.with_token("GET", "/settings", narrow, json!({})).await.0, 401);
    assert_eq!(token(ask("otro", "password", "*")).await.0, 401);
    assert_eq!(token(ask("node-red-admin", "refresh_token", "*")).await.0, 501);
    assert_eq!(token(json!({"client_id": 1})).await.0, 400);
    let huge = json!({"client_id": "x".repeat(100_000)});
    assert_eq!(token(huge).await.0, 413);
    server.admin.shutdown().await;
}

#[tokio::test]
async fn too_many_failed_logins_are_blocked() {
    let server = start_with("intentos", json!([]), None, Some(users(60))).await;
    // A la vez, para que ninguno se cuele antes de contar los demás.
    let tries = futures(8, || server.login("ana", "mala")).await;
    assert_eq!(tries.iter().filter(|(status, _)| *status == 403).count(), 5, "{tries:?}");
    assert_eq!(tries.iter().filter(|(status, _)| *status == 429).count(), 3, "{tries:?}");
    // Ni con la contraseña buena, hasta que pase el tiempo; los demás, sí.
    assert_eq!(server.login("ana", "clave-ana").await.0, 429);
    assert_eq!(server.login("leo", "clave-leo").await.0, 200);
    server.admin.shutdown().await;
}

/// Lanza `n` peticiones a la vez y espera a todas.
async fn futures<F: Future>(n: usize, make: impl Fn() -> F) -> Vec<F::Output> {
    let mut pending: Vec<_> = (0..n).map(|_| (Box::pin(make()), None)).collect();
    std::future::poll_fn(|cx| {
        for (future, output) in &mut pending {
            if output.is_none()
                && let std::task::Poll::Ready(value) = future.as_mut().poll(cx)
            {
                *output = Some(value);
            }
        }
        if pending.iter().all(|(_, output)| output.is_some()) {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
    pending.into_iter().filter_map(|(_, output)| output).collect()
}

#[tokio::test]
async fn read_only_users_never_see_credentials() {
    // «dsn» no parece un secreto por el nombre, pero puede llevar uno.
    let flows = json!([
        {"id": "b1", "type": "mqtt-broker", "broker": "127.0.0.1", "port": "1",
         "credentials": {"user": "usuario-mqtt", "password": "secreto-1", "dsn": "x://y:secreto-2@z"}}
    ]);
    let server = start_with("secretos", flows, None, Some(users(60))).await;
    let leo = server.token("leo", "clave-leo").await;
    assert_eq!(
        server.read("/credentials/mqtt-broker/b1", &leo).await,
        json!({"has_user": true, "has_password": true, "has_dsn": true})
    );
    for path in READS {
        let (_, body) = server.with_token("GET", path, &leo, json!({})).await;
        assert!(!body.contains("secreto") && !body.contains("usuario-mqtt"), "GET {path}: {body}");
    }
    let ana = server.token("ana", "clave-ana").await;
    assert_eq!(server.read("/credentials/mqtt-broker/b1", &ana).await["user"], "usuario-mqtt");
    server.admin.shutdown().await;
}

/// Los `http in` del mismo puerto no piden autenticación, tampoco los que
/// tienen una ruta o un método que la API no usa.
#[tokio::test]
async fn http_in_stays_public_with_users() {
    let mut flows = vec![
        json!({"id": "r1", "type": "http response", "statusCode": "", "headers": {}, "wires": []}),
    ];
    for (i, (method, url)) in
        [("get", "/hola"), ("get", "/auth/callback"), ("post", "/auth/login"), ("put", "/flows")]
            .iter()
            .enumerate()
    {
        flows.push(json!({"id": format!("h{i}"), "type": "http in", "url": url, "method": method,
                          "wires": [["r1"]]}));
    }
    let server = start_with("publicos", Value::Array(flows), None, Some(users(60))).await;
    for (method, path) in [
        ("GET", "/hola?x=1"), ("GET", "/auth/callback"), ("POST", "/auth/login"), ("PUT", "/flows"),
    ] {
        assert_eq!(server.with_token(method, path, "", json!({"x": 1})).await.0, 200, "{method} {path}");
    }
    assert_eq!(server.get("/flows").await.0, 401);
    server.admin.shutdown().await;
}

/// `Origin` y `Host` se comprueban igual, también en `/auth/*`.
#[tokio::test]
async fn origin_and_host_are_checked_with_users() {
    let server = start_with("auth-origen", inject_to_sink(), None, Some(users(60))).await;
    let ana = server.token("ana", "clave-ana").await;
    let evil = [("origin", "http://evil.example"), ("host", "evil.example")];
    for (name, value) in evil {
        for path in ["/inject/i1", "/auth/token", "/auth/revoke"] {
            let request = self::request(&server, path, &ana).header(name, value);
            assert_eq!(request.send().await.unwrap().status().as_u16(), 403, "{name} {path}");
        }
    }
    let own = format!("http://{}", server.addr);
    let response = request(&server, "/inject/i1", &ana).header("origin", own).send().await.unwrap();
    assert_eq!(response.status().as_u16(), 200);
    server.admin.shutdown().await;
}

fn request(server: &Server, path: &str, token: &str) -> reqwest::RequestBuilder {
    server.client.post(server.url(path)).header("authorization", format!("Bearer {token}"))
}

impl Comms {
    /// El siguiente mensaje de texto tal cual, o `None` si se cierra.
    async fn next_raw(&mut self) -> Option<Value> {
        timeout(WAIT, async {
            let opcode = self.0.read_u8().await.ok()? & 0x0F;
            let len = match self.0.read_u8().await.ok()? & 0x7F {
                126 => self.0.read_u16().await.ok()? as usize,
                127 => self.0.read_u64().await.ok()? as usize,
                n => n as usize,
            };
            let mut payload = vec![0; len];
            self.0.read_exact(&mut payload).await.ok()?;
            (opcode == 1).then(|| serde_json::from_slice(&payload).unwrap())
        })
        .await
        .expect("ni mensaje ni cierre")
    }

    async fn assert_rejected(&mut self) {
        assert_eq!(self.next_raw().await, Some(json!({"auth": "fail"})));
        assert_eq!(self.next_raw().await, None);
    }
}

#[tokio::test]
async fn comms_needs_a_token() {
    let mut server = start_with("auth-comms", inject_to_sink(), None, Some(users(60))).await;
    let ana = server.token("ana", "clave-ana").await;
    let leo = server.token("leo", "clave-leo").await;

    // Suscribirse sin entrar, o con un token que no vale.
    for first in [
        json!({"subscribe": "#"}), json!({"auth": "inventado"}), json!({"auth": ""}), json!({"auth": null}),
        json!({"auth": 1, "subscribe": "#"}),
    ] {
        let mut comms = Comms::connect(server.addr).await;
        comms.send(first).await;
        comms.assert_rejected().await;
    }

    // Quien no se identifica no recibe nada, ni el latido; quien sí, todo.
    let mut silent = Comms::connect(server.addr).await;
    let mut comms = Comms::connect(server.addr).await;
    comms.send(json!({"auth": leo})).await;
    assert_eq!(comms.next_raw().await, Some(json!({"auth": "ok"})));
    comms.subscribe("notification/#").await;
    comms.next("notification/runtime-deploy").await;
    comms.subscribe("debug").await;
    // Otro token por la misma conexión también se comprueba.
    comms.send(json!({"auth": ana})).await;
    while comms.next_raw().await != Some(json!({"auth": "ok"})) {}
    assert_eq!(server.with_token("POST", "/inject/i1", &ana, json!({})).await.0, 200);
    next(&mut server.arrivals).await;
    assert_eq!(comms.next("debug").await["id"], "d1");
    silent.send(json!({"auth": leo})).await;
    assert_eq!(silent.next_raw().await, Some(json!({"auth": "ok"})), "sin nada antes");

    // Al cerrar la sesión, el token deja de valer y su `/comms` se corta.
    let (status, _) = server.with_token("POST", "/auth/revoke", &ana, json!({"token": ana})).await;
    assert_eq!(status, 200);
    while let Some(message) = comms.next_raw().await {
        if message == json!({"auth": "fail"}) {
            break;
        }
    }
    assert_eq!(comms.next_raw().await, None);
    assert_eq!(server.with_token("GET", "/flows", &ana, json!({})).await.0, 401);
    assert_eq!(server.with_token("GET", "/flows", &leo, json!({})).await.0, 200, "la otra sigue");
    server.admin.shutdown().await;
}

#[tokio::test]
async fn sessions_expire() {
    let server = start_with("caduca", json!([]), None, Some(users(1))).await;
    let ana = server.token("ana", "clave-ana").await;
    let mut comms = Comms::connect(server.addr).await;
    comms.send(json!({"auth": ana})).await;
    // Al caducar, `/comms` avisa y se cierra, y el token ya no vale.
    loop {
        match comms.next_raw().await {
            Some(message) if message == json!({"auth": "fail"}) => break,
            Some(_) => {}
            None => panic!("se cerró sin avisar"),
        }
    }
    assert_eq!(server.with_token("GET", "/settings", &ana, json!({})).await.0, 401);
    server.admin.shutdown().await;
}

/// Sin la opción, `/auth/*` no existe y nada pide un token.
#[tokio::test]
async fn without_users_there_is_no_login() {
    let server = start("sin-auth", json!([]), None).await;
    assert_eq!(server.get("/auth/login").await.0, 404);
    assert!(server.get_json("/settings").await.get("user").is_none());
    server.admin.shutdown().await;
}
