//! Los paneles (nodos `ui-*`) por su servidor: quién puede entrar, qué reciben
//! las páginas y qué configuraciones se rechazan. La página en sí se prueba en
//! `panel/pruebas/`, con un navegador.
#![cfg(feature = "panel")]

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrored::admin::AdminAuth;
use ferrored::nodes::http::{self, HttpSettings};
use ferrored::nodes::panel::PanelSettings;
use ferrored::{Flow, Runtime, variant};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(5);
/// «secreta» con bcrypt.
const HASH: &str = "$2b$04$Bf1i0FBsV5b3rPLmcJX3qu655r5wuK7LTPidveeNAl9dr/Njx1j..";

/// Un ferrored con su panel, en un puerto propio.
struct Server {
    settings: HttpSettings,
    addr: SocketAddr,
    runtime: Runtime,
    client: reqwest::Client,
}

fn try_start(settings: &HttpSettings, flow: &Value) -> anyhow::Result<Runtime> {
    let (mut registry, _) = common::registry();
    http::register(&mut registry, settings.clone());
    Runtime::start(&Flow::from_json(&flow.to_string())?, &registry)
}

async fn start(flow: Value, panel: PanelSettings) -> Server {
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let settings = HttpSettings {
        listen: addr,
        panel,
        ..HttpSettings::default()
    };
    let runtime = try_start(&settings, &flow).unwrap();
    wait_listening(addr).await;
    Server {
        settings,
        addr,
        runtime,
        client: reqwest::Client::new(),
    }
}

async fn wait_listening(addr: SocketAddr) {
    for _ in 0..200 {
        if TcpStream::connect(addr).await.is_ok() {
            return;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("el servidor no llegó a escuchar");
}

impl Server {
    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client.get(format!("http://{}{path}", self.addr))
    }

    async fn status(&self, path: &str) -> u16 {
        self.get(path).send().await.unwrap().status().as_u16()
    }

    async fn send(&self, id: &str, payload: ferrored::Variant) {
        let msg = ferrored::Msg::with_payload(payload);
        self.runtime.send(id, msg).await.unwrap();
    }

    async fn redeploy(&mut self, flow: Value) {
        let empty = try_start(&self.settings, &json!([])).unwrap();
        std::mem::replace(&mut self.runtime, empty).shutdown().await;
        self.runtime = try_start(&self.settings, &flow).unwrap();
        wait_listening(self.addr).await;
    }
}

/// El WebSocket de un navegador.
struct Browser(TcpStream);

impl Browser {
    /// Pide abrirlo con unas cabeceras de más; devuelve la respuesta.
    async fn handshake(addr: SocketAddr, headers: &str) -> (Browser, String) {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "GET /dashboard/_panel/ws HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n{headers}\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
        }
        (Browser(stream), String::from_utf8(head).unwrap())
    }

    async fn connect(addr: SocketAddr) -> Browser {
        let (browser, head) = Browser::handshake(addr, "").await;
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        browser
    }

    async fn send(&mut self, value: Value) {
        let payload = value.to_string().into_bytes();
        assert!(payload.len() < 126);
        let mut frame = vec![0x81, 0x80 | payload.len() as u8, 1, 2, 3, 4];
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(i, b)| b ^ (i % 4 + 1) as u8),
        );
        self.0.write_all(&frame).await.unwrap();
    }

    /// El siguiente mensaje; `None` si ferrored cierra.
    async fn read(&mut self) -> Option<Value> {
        let head = [self.0.read_u8().await.ok()?, self.0.read_u8().await.ok()?];
        if head[0] & 0x0F == 8 {
            return None;
        }
        let len = match head[1] & 0x7F {
            126 => self.0.read_u16().await.ok()? as usize,
            127 => self.0.read_u64().await.ok()? as usize,
            n => n as usize,
        };
        let mut payload = vec![0; len];
        self.0.read_exact(&mut payload).await.ok()?;
        Some(serde_json::from_slice(&payload).unwrap())
    }

    /// El siguiente mensaje con esa clave.
    async fn next(&mut self, key: &str) -> Value {
        timeout(WAIT, async {
            loop {
                let message = self.read().await.expect("ferrored ha cerrado");
                if message.get(key).is_some() {
                    return message;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no llegó «{key}»"))
    }

    /// Espera a que `widget` valga `expected`.
    async fn wait_value(&mut self, widget: &str, expected: &str) {
        timeout(WAIT, async {
            while self.next("values").await["values"][widget]["value"] != expected {}
        })
        .await
        .unwrap_or_else(|_| panic!("{widget} no llegó a valer «{expected}»"));
    }

    async fn closed(&mut self) {
        timeout(WAIT, async { while self.read().await.is_some() {} })
            .await
            .expect("ferrored no ha cerrado");
    }
}

/// Un panel como lo exporta Node-RED con Dashboard 2, y además `extra`.
fn panel(extra: Value) -> Value {
    let mut flow = json!([
        {"id": "tab", "type": "tab", "label": "Flujo"},
        {"id": "base", "type": "ui-base", "name": "Nave", "path": "/dashboard", "appIcon": "",
         "includeClientData": true, "acceptsClientConfig": ["ui-notification", "ui-control"],
         "showPathInSidebar": false, "headerContent": "page", "navigationStyle": "default", "titleBarStyle": "default"},
        {"id": "theme", "type": "ui-theme", "name": "Tema",
         "colors": {"surface": "#ffffff", "primary": "#0094ce", "bgPage": "#eeeeee", "groupBg": "#ffffff", "groupOutline": "#cccccc"},
         "sizes": {"density": "default", "pagePadding": "12px", "groupGap": "12px", "groupBorderRadius": "4px", "widgetGap": "12px"}},
        {"id": "page", "type": "ui-page", "name": "Bombas", "ui": "base", "path": "/bombas", "icon": "home",
         "layout": "grid", "theme": "theme", "breakpoints": [{"name": "Default", "px": "0", "cols": "3"},
         {"name": "Desktop", "px": "1024", "cols": "12"}], "order": 1, "className": "", "visible": "true", "disabled": "false"},
        {"id": "group", "type": "ui-group", "name": "Sala", "page": "page", "width": "6", "height": "1", "order": 1,
         "showTitle": true, "className": "", "visible": "true", "disabled": "false", "groupType": "default"},
        {"id": "text", "type": "ui-text", "z": "tab", "group": "group", "order": 1, "width": 0, "height": 0,
         "name": "", "label": "Presión", "format": "{{msg.payload}}", "layout": "row-spread", "style": false,
         "font": "", "fontSize": 16, "color": "#717171", "wrapText": false, "className": "", "value": "payload",
         "valueType": "msg", "wires": []}
    ]);
    let nodes = flow.as_array_mut().unwrap();
    for node in extra.as_array().unwrap() {
        nodes.retain(|n| n["id"] != node["id"]);
        nodes.push(node.clone());
    }
    flow
}

fn text(id: &str, fields: Value) -> Value {
    let mut node = json!({"id": id, "type": "ui-text", "z": "tab", "group": "group", "order": 2,
        "label": id, "value": "payload", "valueType": "msg", "wires": []});
    let fields = fields.as_object().unwrap().clone();
    node.as_object_mut().unwrap().extend(fields);
    node
}

fn users() -> PanelSettings {
    let users = json!({"type": "credentials", "users": [
        {"username": "ana", "password": HASH, "permissions": "*"},
        {"username": "luis", "password": HASH, "permissions": "read"},
    ]});
    let auth = AdminAuth::from_json(&users.to_string()).unwrap();
    PanelSettings {
        users: Some(Arc::new(auth.for_realm("panel"))),
        ..PanelSettings::default()
    }
}

#[tokio::test]
async fn describes_the_panel_and_sends_values() {
    let server = start(panel(json!([])), PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    let hello = browser.next("hello").await;
    assert_eq!(hello["hello"], json!({"name": "Nave", "auth": false}));
    let first = browser.next("layout").await;
    assert_eq!(first["operate"], true);
    assert_eq!(first["values"], json!({}));
    let page = &first["layout"]["pages"][0];
    assert_eq!(page["path"], "/dashboard/bombas");
    assert_eq!(page["breakpoints"], json!([[0, 3], [1024, 12]]));
    assert_eq!(page["theme"]["primary"], "#0094ce");
    let group = &page["groups"][0];
    assert_eq!(
        (&group["name"], &group["width"]),
        (&json!("Sala"), &json!(6))
    );
    assert_eq!(group["widgets"][0]["props"]["label"], "Presión");

    server.send("text", variant!(4.5)).await;
    browser.wait_value("text", "4.5").await;
    server.send("text", variant!({"a": [1, true]})).await;
    browser.wait_value("text", r#"{"a":[1,true]}"#).await;
    server
        .send("text", ferrored::Variant::bytes(&b"\x01\x02"[..]))
        .await;
    timeout(WAIT, browser.next("values")).await.unwrap();
}

#[tokio::test]
async fn text_values() {
    let flow = panel(json!([
        text("fixed", json!({"value": "v1.2", "valueType": "str"})),
        text("topic", json!({"value": "topic"})),
        text("old", json!({"value": null, "valueType": null})),
        text("long", json!({})),
    ]));
    let server = start(flow, PanelSettings::default()).await;
    let mut msg = ferrored::Msg::with_payload(variant!("uno"));
    msg.set("topic", variant!("tema")).unwrap();
    server.runtime.send("topic", msg).await.unwrap();
    // Sin `topic`, sigue el valor que había.
    server.send("topic", variant!("dos")).await;
    server.send("old", variant!("viejo")).await;
    server.send("long", variant!("ñ".repeat(50_000))).await;
    sleep(Duration::from_millis(300)).await;
    let mut browser = Browser::connect(server.addr).await;
    let values = &browser.next("layout").await["values"];
    assert_eq!(values["fixed"]["value"], "v1.2");
    assert_eq!(values["topic"]["value"], "tema");
    assert_eq!(values["old"]["value"], "viejo");
    let long = values["long"]["value"].as_str().unwrap();
    assert_eq!(long.chars().count(), 10_001);
}

/// Mil mensajes seguidos son unos pocos envíos, y el último valor llega.
#[tokio::test]
async fn fast_values_are_coalesced() {
    let server = start(panel(json!([])), PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    browser.next("layout").await;
    let started = Instant::now();
    for i in 0..=1000 {
        server.send("text", variant!(i)).await;
        if i % 100 == 0 {
            sleep(Duration::from_millis(20)).await;
        }
    }
    let mut updates = 0;
    while browser.next("values").await["values"]["text"]["value"] != "1000" {
        updates += 1;
    }
    let most = started.elapsed().as_millis() / 100 + 1;
    assert!(updates <= most, "{updates} envíos; como mucho, {most}");
}

#[tokio::test]
async fn values_survive_a_deploy_and_browsers_reconnect() {
    let mut server = start(panel(json!([])), PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    browser.next("layout").await;
    server.send("text", variant!("7")).await;
    browser.wait_value("text", "7").await;

    server
        .redeploy(panel(json!([text("new", json!({}))])))
        .await;
    browser.closed().await;
    let mut browser = Browser::connect(server.addr).await;
    let first = browser.next("layout").await;
    assert_eq!(first["values"], json!({"text": {"value": "7"}}));
    assert_eq!(
        first["layout"]["pages"][0]["groups"][0]["widgets"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn serves_the_page_only_on_its_paths() {
    let flow = panel(json!([
        {"id": "base", "type": "ui-base", "name": "<b>\"Nave\"</b>", "path": "/"},
        {"id": "in", "type": "http in", "z": "tab", "url": "/api", "method": "get", "wires": [["res"]]},
        {"id": "res", "type": "http response", "z": "tab", "wires": []}
    ]));
    let server = start(flow, PanelSettings::default()).await;
    for path in ["/", "/bombas", "/Bombas/"] {
        let response = server.get(path).send().await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        let policy = response.headers()["content-security-policy"]
            .to_str()
            .unwrap();
        assert!(policy.contains("default-src 'none'"), "{policy}");
        let body = response.text().await.unwrap();
        assert!(
            body.contains("&lt;b&gt;&quot;Nave&quot;") && !body.contains("<b>"),
            "{body}"
        );
        assert!(body.contains("\"/_panel/js/main.js\""), "{body}");
    }
    assert_eq!(server.status("/_panel/js/main.js").await, 200);
    assert_eq!(server.status("/_panel/js/dom.js").await, 200);
    assert_eq!(server.status("/_panel/../Cargo.toml").await, 404);
    assert_eq!(server.status("/_panel/index.html").await, 404);
    assert_eq!(server.status("/api").await, 200, "los http in siguen ahí");
    assert_eq!(server.status("/otra").await, 404);
}

/// Sin usuarios solo se entra desde la propia máquina, y no a través de un proxy.
#[tokio::test]
async fn without_users_only_this_machine() {
    let server = start(panel(json!([])), PanelSettings::default()).await;
    for header in ["X-Forwarded-For", "Forwarded", "Via", "X-Real-IP"] {
        let response = server
            .get("/dashboard")
            .header(header, "1.2.3.4")
            .send()
            .await;
        let response = response.unwrap();
        assert_eq!(response.status(), 403, "{header}");
        assert!(response.text().await.unwrap().contains("--panel-usuarios"));
    }
    let (_, head) = Browser::handshake(server.addr, "X-Forwarded-For: 1.2.3.4\r\n").await;
    assert!(head.starts_with("HTTP/1.1 403"), "{head}");
}

#[tokio::test]
async fn other_sites_are_rejected() {
    let panel_settings = PanelSettings {
        allowed_hosts: vec!["nave.example".into()],
        ..PanelSettings::default()
    };
    let server = start(panel(json!([])), panel_settings).await;
    let (_, head) = Browser::handshake(server.addr, "Origin: http://malo.example\r\n").await;
    assert!(head.starts_with("HTTP/1.1 403"), "{head}");
    let own = format!("Origin: http://{}\r\n", server.addr);
    let (_, head) = Browser::handshake(server.addr, &own).await;
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    for (host, status) in [("malo.example", 403), ("nave.example", 200)] {
        let response = server.get("/dashboard").header("Host", host).send().await;
        assert_eq!(response.unwrap().status(), status, "{host}");
    }
}

#[tokio::test]
async fn users_have_to_log_in() {
    let server = start(panel(json!([])), users()).await;
    server.send("text", variant!("secreto")).await;
    // La página se ve, para poder entrar, aunque venga por un proxy.
    let response = server.get("/dashboard").header("Via", "proxy").send().await;
    assert_eq!(response.unwrap().status(), 200);

    let mut browser = Browser::connect(server.addr).await;
    assert_eq!(browser.next("hello").await["hello"]["auth"], true);
    browser.send(json!({"auth": "inventado"})).await;
    assert_eq!(browser.read().await.unwrap(), json!({"auth": "fail"}));
    browser.closed().await;

    let login = |username: &str, password: &str| {
        server
            .client
            .post(format!(
                "http://{}/dashboard/_panel/auth/token",
                server.addr
            ))
            .header("content-type", "application/json")
            .body(
                json!({"client_id": "node-red-editor", "grant_type": "password",
                       "username": username, "password": password})
                .to_string(),
            )
            .send()
    };
    assert_eq!(login("ana", "mala").await.unwrap().status(), 403);
    for (username, operate) in [("ana", true), ("luis", false)] {
        let body = login(username, "secreta")
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let body: Value = serde_json::from_str(&body).unwrap();
        let token = body["access_token"].as_str().unwrap();
        let mut browser = Browser::connect(server.addr).await;
        browser.send(json!({"auth": token})).await;
        let first = browser.next("layout").await;
        assert_eq!(first["user"], username);
        assert_eq!(first["operate"], operate);
        assert_eq!(first["values"]["text"]["value"], "secreto");

        // Al salir se corta también lo que estaba abierto.
        let revoke = server
            .client
            .post(format!(
                "http://{}/dashboard/_panel/auth/revoke",
                server.addr
            ))
            .header("content-type", "application/json")
            .body(json!({"token": token}).to_string());
        assert_eq!(revoke.send().await.unwrap().status(), 200);
        assert_eq!(browser.next("auth").await["auth"], "fail");
        browser.closed().await;
    }
}

#[tokio::test]
async fn unsupported_widgets_leave_a_notice() {
    let flow = panel(json!([
        {"id": "tpl", "type": "ui-template", "z": "tab", "group": "group", "name": "", "order": 3,
         "format": "<b>hola</b>", "wires": [[]]},
        text("off", json!({"d": true})),
        {"id": "tab2", "type": "tab", "label": "Apagada", "disabled": true},
        text("off2", json!({"z": "tab2"}))
    ]));
    let server = start(flow, PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    let first = browser.next("layout").await;
    let widgets = &first["layout"]["pages"][0]["groups"][0]["widgets"];
    assert_eq!(widgets.as_array().unwrap().len(), 2, "{widgets}");
    assert_eq!(widgets[1]["type"], "ui-template");
    assert_eq!(widgets[1]["props"], Value::Null);
}

#[tokio::test]
async fn invalid_configurations_are_rejected() {
    let settings = HttpSettings::default();
    for (extra, expected) in [
        (
            text("text", json!({"group": ""})),
            "falta elegir el ui-group",
        ),
        (
            text("text", json!({"group": "nada"})),
            "no existe el ui-group",
        ),
        (
            json!({"id": "group", "type": "ui-group", "page": ""}),
            "falta elegir el ui-page",
        ),
        (
            json!({"id": "page", "type": "ui-page", "ui": "theme"}),
            "no existe el ui-base",
        ),
        (
            json!({"id": "base", "type": "ui-base", "path": "/a?b"}),
            "ruta no válida",
        ),
        (text("text", json!({"valueType": "jsonata"})), "jsonata"),
    ] {
        let result = try_start(&settings, &panel(json!([extra])));
        let error = format!("{:#}", result.err().expect("se ha desplegado"));
        assert!(error.contains(expected), "«{error}» no dice «{expected}»");
    }
}
