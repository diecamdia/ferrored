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
    arrivals: common::Arrivals,
    client: reqwest::Client,
}

fn try_start(settings: &HttpSettings, flow: &Value) -> anyhow::Result<(Runtime, common::Arrivals)> {
    let (mut registry, arrivals) = common::registry();
    http::register(&mut registry, settings.clone());
    let runtime = Runtime::start(&Flow::from_json(&flow.to_string())?, &registry)?;
    Ok((runtime, arrivals))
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
    let (runtime, arrivals) = try_start(&settings, &flow).unwrap();
    wait_listening(addr).await;
    Server {
        settings,
        addr,
        runtime,
        arrivals,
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

    /// Lo siguiente que llega a un nodo `sink`.
    async fn arrival(&mut self) -> ferrored::Msg {
        let arrival = timeout(WAIT, self.arrivals.recv()).await;
        arrival.expect("no llegó ningún mensaje").unwrap().1
    }

    fn assert_no_arrivals(&mut self) {
        if let Ok((_, msg)) = self.arrivals.try_recv() {
            panic!("no tenía que llegar nada: {msg:?}");
        }
    }

    async fn login(&self, username: &str, password: &str) -> reqwest::Response {
        self.client
            .post(format!("http://{}/dashboard/_panel/auth/token", self.addr))
            .header("content-type", "application/json")
            .body(
                json!({"client_id": "node-red-editor", "grant_type": "password",
                       "username": username, "password": password})
                .to_string(),
            )
            .send()
            .await
            .unwrap()
    }

    async fn token(&self, username: &str) -> String {
        let body = self.login(username, "secreta").await.text().await.unwrap();
        let body: Value = serde_json::from_str(&body).unwrap();
        body["access_token"].as_str().unwrap().to_string()
    }

    async fn redeploy(&mut self, flow: Value) {
        let (empty, _) = try_start(&self.settings, &json!([])).unwrap();
        std::mem::replace(&mut self.runtime, empty).shutdown().await;
        (self.runtime, self.arrivals) = try_start(&self.settings, &flow).unwrap();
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
        let mut frame = vec![0x81, 0xFE];
        frame.extend((payload.len() as u16).to_be_bytes());
        frame.extend([1, 2, 3, 4]);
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

    /// Da una orden con sus dos pasos; devuelve cómo ha ido.
    async fn order(&mut self, widget: &str, args: Value) -> Result<(), String> {
        let n = fastrand::u32(1..);
        self.send(json!({"order": n, "widget": widget, "args": args}))
            .await;
        timeout(WAIT, async {
            loop {
                let message = self.read().await.expect("ferrored ha cerrado");
                if message["confirm"] == n {
                    self.send(json!({"go": n})).await;
                } else if message["done"] == n {
                    return Ok(());
                } else if message["failed"] == n {
                    return Err(message["reason"].as_str().unwrap().to_string());
                }
            }
        })
        .await
        .expect("la orden no ha terminado")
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

/// Un mando de cada tipo, todos con salida a un `sink`.
fn controls(button: Value, switch: Value, slider: Value) -> Value {
    let mut nodes = vec![json!({"id": "sink", "type": "sink", "z": "tab", "wires": []})];
    for (id, fields, defaults) in [
        (
            "button",
            button,
            json!({"label": "Marcha", "payload": "ya", "payloadType": "str"}),
        ),
        (
            "switch",
            switch,
            json!({"label": "Bomba", "onvalue": "true", "onvalueType": "bool",
                   "offvalue": "false", "offvalueType": "bool", "decouple": false}),
        ),
        (
            "slider",
            slider,
            json!({"label": "Consigna", "min": "0", "max": "100", "step": "5", "outs": "all"}),
        ),
    ] {
        let mut node = json!({"id": id, "type": format!("ui-{id}"), "z": "tab", "group": "group",
            "topic": "topic", "topicType": "msg", "passthru": false, "wires": [["sink"]]});
        for extra in [defaults, fields] {
            node.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
        }
        nodes.push(node);
    }
    panel(Value::Array(nodes))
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
        let token = server.token(username).await;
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
        {"id": "tpl", "type": "ui-markdown", "z": "tab", "group": "group", "name": "", "order": 3,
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
    assert_eq!(widgets[1]["type"], "ui-markdown");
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
        (
            json!({"id": "b", "type": "ui-button", "group": "group", "payload": "x", "payloadType": "navigate"}),
            "no existe en este panel la página «x»",
        ),
        (
            json!({"id": "b", "type": "ui-button", "group": "group", "payload": "group", "payloadType": "popup"}),
            "no existe en este panel el grupo de tipo ventana",
        ),
        (
            json!({"id": "b", "type": "ui-button", "group": "group", "enablePointerup": true, "pointerupPayload": "_next", "pointerupPayloadType": "navigate"}),
            "solo las abre un botón, al pulsarlo",
        ),
        (
            json!({"id": "s", "type": "ui-slider", "group": "group", "min": 10, "max": 1}),
            "menor que el máximo",
        ),
        (
            json!({"id": "s", "type": "ui-chart", "group": "group", "chartType": "histogram", "xAxisType": "bins", "xmin": 5, "xmax": 5}),
            "menor que el máximo",
        ),
        (
            json!({"id": "s", "type": "ui-switch", "group": "group", "onvalue": "{", "onvalueType": "json"}),
            "JSON no válido",
        ),
    ] {
        let result = try_start(&settings, &panel(json!([extra])));
        let error = format!("{:#}", result.err().expect("se ha desplegado"));
        assert!(error.contains(expected), "«{error}» no dice «{expected}»");
    }
}

#[tokio::test]
async fn button_sends_its_payload_and_who_pressed_it() {
    let flow = controls(
        json!({"topic": "orden", "topicType": "str", "enablePointerup": true,
               "pointerupPayload": "3", "pointerupPayloadType": "num"}),
        json!({}),
        json!({}),
    );
    let mut server = start(flow, PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    let args = json!({"type": "click", "clientX": 10, "clientY": 20.5, "otro": "<x>",
        "bbox": {"left": 1, "top": 2, "right": 3, "bottom": 4}});
    browser.order("button", args).await.unwrap();
    let msg = server.arrival().await;
    assert_eq!(msg.get("payload"), Some(&variant!("ya")));
    assert_eq!(msg.get("topic"), Some(&variant!("orden")));
    assert_eq!(
        msg.get("_event").unwrap().to_json(),
        json!({"clientX": 10.0, "clientY": 20.5, "type": "click",
               "bbox": {"left": 1.0, "top": 2.0, "right": 3.0, "bottom": 4.0}})
    );
    assert_eq!(msg.get("_client.socketIp"), Some(&variant!("127.0.0.1")));

    let up = browser.order("button", json!({"type": "pointerup"})).await;
    up.unwrap();
    assert_eq!(server.arrival().await.get("payload"), Some(&variant!(3)));
    for kind in ["pointerdown", "inject", ""] {
        let refused = browser.order("button", json!({"type": kind})).await;
        assert!(refused.unwrap_err().contains("no atiende"), "{kind}");
    }
    // Un mensaje a la entrada no pulsa el botón, salvo con `emulateClick`.
    server.send("button", variant!("x")).await;
    server
        .redeploy(controls(
            json!({"emulateClick": true}),
            json!({}),
            json!({}),
        ))
        .await;
    server.send("button", variant!("x")).await;
    let msg = server.arrival().await;
    assert_eq!(msg.get("payload"), Some(&variant!("ya")));
    assert_eq!(msg.get("_event.type"), Some(&variant!("inject")));
}

#[tokio::test]
async fn switch_state_follows_orders_and_inputs() {
    let flow = controls(
        json!({}),
        json!({"onvalue": "1", "onvalueType": "num", "offvalue": "0", "offvalueType": "num"}),
        json!({}),
    );
    let mut server = start(flow, PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    let mut other = Browser::connect(server.addr).await;
    assert_eq!(
        browser.next("layout").await["values"],
        json!({}),
        "sin estado"
    );
    other.next("layout").await;

    browser.order("switch", json!({"on": true})).await.unwrap();
    assert_eq!(server.arrival().await.get("payload"), Some(&variant!(1)));
    let seen = other.next("values").await;
    assert_eq!(seen["values"], json!({"switch": {"value": true}}));

    // Lo que llega a la entrada mueve el interruptor y, sin `passthru`, no sale.
    let mut msg = ferrored::Msg::with_payload(variant!(0));
    msg.set("topic", variant!("bomba")).unwrap();
    server.runtime.send("switch", msg).await.unwrap();
    let seen = other.next("values").await;
    assert_eq!(seen["values"], json!({"switch": {"value": false}}));
    server.assert_no_arrivals();
    // Un valor que no es ninguno de los dos no lo mueve.
    server.send("switch", variant!("quizá")).await;

    // Como en Dashboard 2, la orden lleva las propiedades del último mensaje.
    browser.order("switch", json!({"on": true})).await.unwrap();
    let msg = server.arrival().await;
    assert_eq!(msg.get("topic"), Some(&variant!("bomba")));
    assert_eq!(msg.get("payload"), Some(&variant!(1)));
    let refused = browser.order("switch", json!({"on": "true"})).await;
    assert!(refused.is_err());
}

/// Con «enseñar el estado de la entrada», mandar no mueve el interruptor.
#[tokio::test]
async fn decoupled_switch_only_shows_its_input() {
    let flow = controls(json!({}), json!({"decouple": true}), json!({}));
    let mut server = start(flow, PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    browser.order("switch", json!({"on": true})).await.unwrap();
    assert_eq!(server.arrival().await.get("payload"), Some(&variant!(true)));
    let mut other = Browser::connect(server.addr).await;
    assert_eq!(other.next("layout").await["values"], json!({}));
    server.send("switch", variant!(true)).await;
    let seen = other.next("values").await;
    assert_eq!(seen["values"], json!({"switch": {"value": true}}));
}

#[tokio::test]
async fn slider_only_sends_values_in_range() {
    let flow = controls(json!({}), json!({}), json!({"passthru": true}));
    let mut server = start(flow, PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    browser.order("slider", json!({"value": 35})).await.unwrap();
    assert_eq!(server.arrival().await.get("payload"), Some(&variant!(35)));
    for bad in [json!(101), json!(-1), json!("50"), json!(null)] {
        let refused = browser.order("slider", json!({"value": bad})).await;
        assert!(refused.is_err(), "{bad}");
    }
    server.send("slider", variant!("nada")).await;
    server.send("slider", variant!("60")).await;
    let msg = server.arrival().await;
    assert_eq!(msg.get("payload"), Some(&variant!("60")), "passthru");
    let mut other = Browser::connect(server.addr).await;
    let values = &other.next("layout").await["values"];
    assert_eq!(values["slider"]["value"], 60);
}

/// El permiso lo comprueba ferrored, no la página.
#[tokio::test]
async fn read_users_cannot_operate() {
    let mut server = start(controls(json!({}), json!({}), json!({})), users()).await;
    for (username, allowed) in [("luis", false), ("ana", true)] {
        let mut browser = Browser::connect(server.addr).await;
        browser
            .send(json!({"auth": server.token(username).await}))
            .await;
        let result = browser.order("button", json!({"type": "click"})).await;
        assert_eq!(result.is_ok(), allowed, "{username}: {result:?}");
        // Saltarse el primer paso tampoco vale.
        browser.send(json!({"go": 7})).await;
        if allowed {
            let msg = server.arrival().await;
            assert_eq!(msg.get("_client.user.username"), Some(&variant!("ana")));
        }
        sleep(Duration::from_millis(50)).await;
        server.assert_no_arrivals();
    }
}

#[tokio::test]
async fn disabled_widgets_reject_orders() {
    let mut server = start(
        controls(json!({}), json!({}), json!({})),
        PanelSettings::default(),
    )
    .await;
    let mut browser = Browser::connect(server.addr).await;
    let click = json!({"type": "click"});
    for (key, value, allowed) in [
        ("enabled", false, false),
        ("enabled", true, true),
        ("visible", false, false),
        ("visible", true, true),
    ] {
        let mut msg = ferrored::Msg::new();
        msg.set(key, variant!(value)).unwrap();
        server.runtime.send("button", msg).await.unwrap();
        timeout(WAIT, async {
            while browser.next("values").await["values"]["button"][key] != value {}
        })
        .await
        .unwrap();
        let result = browser.order("button", click.clone()).await;
        assert_eq!(result.is_ok(), allowed, "{key}: {result:?}");
    }
    let group =
        json!({"id": "group", "type": "ui-group", "page": "page", "width": 6, "disabled": "true"});
    let mut flow = controls(json!({}), json!({}), json!({}));
    let nodes = flow.as_array_mut().unwrap();
    nodes.retain(|n| n["id"] != "group");
    nodes.push(group);
    server.redeploy(flow).await;
    let mut browser = Browser::connect(server.addr).await;
    assert!(browser.order("button", click.clone()).await.is_err());
    assert!(browser.order("text", click.clone()).await.is_err());
    assert!(browser.order("nada", click).await.is_err());
}

/// Lo que la página no confirma a tiempo no sale nunca.
#[tokio::test]
async fn late_orders_are_not_sent() {
    let mut server = start(
        controls(json!({}), json!({}), json!({})),
        PanelSettings::default(),
    )
    .await;
    let mut browser = Browser::connect(server.addr).await;
    let order = json!({"order": 1, "widget": "button", "args": {"type": "click"}});
    browser.send(order).await;
    browser.next("confirm").await;
    sleep(Duration::from_millis(2100)).await;
    browser.send(json!({"go": 1})).await;
    assert_eq!(browser.next("failed").await["failed"], 1);
    server.assert_no_arrivals();
}

/// Si el flujo está atascado la orden falla, y el interruptor vuelve atrás.
#[tokio::test]
async fn orders_to_a_stuck_flow_fail() {
    let mut flow = controls(json!({}), json!({"wires": [["stuck"]]}), json!({}));
    let stuck = json!({"id": "stuck", "type": "stuck", "z": "tab", "wires": []});
    flow.as_array_mut().unwrap().push(stuck);
    let server = start(flow, PanelSettings::default()).await;
    server.send("switch", variant!(false)).await;
    for _ in 0..2000 {
        let fill = server.runtime.send("stuck", ferrored::Msg::new());
        if timeout(Duration::from_millis(50), fill).await.is_err() {
            break;
        }
    }
    let mut browser = Browser::connect(server.addr).await;
    let result = browser.order("switch", json!({"on": true})).await;
    assert!(result.unwrap_err().contains("saturado"));
    let mut other = Browser::connect(server.addr).await;
    let values = &other.next("layout").await["values"];
    assert_eq!(values["switch"]["value"], false);
}

/// Un `ui-chart` como lo exporta Dashboard 2, con otros valores.
fn chart(fields: Value) -> Value {
    let mut node = json!({"id": "chart", "type": "ui-chart", "z": "tab", "group": "group", "label": "Caudal",
        "chartType": "line", "category": "topic", "categoryType": "msg", "xAxisProperty": "",
        "xAxisPropertyType": "timestamp", "xAxisType": "time", "xmin": "", "xmax": "", "yAxisProperty": "payload",
        "yAxisPropertyType": "msg", "ymin": "", "ymax": "", "action": "append", "stackSeries": false,
        "pointShape": "circle", "pointRadius": 4, "showLegend": true, "removeOlder": 1, "removeOlderUnit": "3600",
        "removeOlderPoints": "", "colors": ["#0095ff", "#ff0000"], "textColor": ["#666666"],
        "textColorDefault": true, "gridColor": ["#e5e5e5"], "gridColorDefault": true, "interpolation": "linear",
        "wires": [["sink"]]});
    let fields = fields.as_object().unwrap().clone();
    node.as_object_mut().unwrap().extend(fields);
    panel(json!([node, {"id": "sink", "type": "sink", "z": "tab", "wires": []}]))
}

impl Server {
    /// Manda un mensaje a la gráfica y espera a que salga por el otro lado.
    async fn plot(&mut self, msg: Value) {
        let ferrored::Variant::Object(msg) = ferrored::Variant::from(msg) else {
            panic!("un mensaje es un objeto");
        };
        let msg = ferrored::Msg::from_object(msg);
        self.runtime.send("chart", msg).await.unwrap();
        self.arrival().await;
    }

    /// Las series de la gráfica, como las ve una pantalla nueva.
    async fn series(&self) -> Value {
        let mut browser = Browser::connect(self.addr).await;
        let first = browser.next("layout").await;
        first["values"]["chart"]["chart"]["series"].clone()
    }
}

#[tokio::test]
async fn chart_sends_history_and_then_only_new_points() {
    let mut server = start(chart(json!({})), PanelSettings::default()).await;
    server.plot(json!({"topic": "a", "payload": 1})).await;
    server.plot(json!({"topic": "b", "payload": "2.5"})).await;
    let mut browser = Browser::connect(server.addr).await;
    let first = browser.next("layout").await["values"]["chart"]["chart"].clone();
    assert_eq!(first["reset"], true);
    assert_eq!(first["series"]["a"][1], json!([1.0]));
    assert_eq!(first["series"]["b"][1], json!([2.5]));
    let x = first["series"]["a"][0][0].as_f64().unwrap();
    assert!((x - chrono::Utc::now().timestamp_millis() as f64).abs() < 10_000.0);

    server.plot(json!({"topic": "a", "payload": 3})).await;
    let news = browser.next("values").await["values"]["chart"]["chart"].clone();
    assert_eq!(news["reset"], false);
    assert_eq!(news["series"].as_object().unwrap().len(), 1);
    assert_eq!(news["series"]["a"][1], json!([3.0]));

    // Sin números no se pinta nada, pero el mensaje sigue su camino.
    server.plot(json!({"topic": "a", "payload": "hola"})).await;
    server.plot(json!({"enabled": false})).await;
    assert_eq!(server.series().await["a"][1], json!([1.0, 3.0]));
    // Sobrevive a un despliegue.
    server.redeploy(chart(json!({"label": "Otro"}))).await;
    assert_eq!(server.series().await["a"][1], json!([1.0, 3.0]));
    // Un array vacío la borra, y `replace` cambia lo que hay.
    server.plot(json!({"payload": []})).await;
    assert_eq!(server.series().await, json!({}));
    server.plot(json!({"topic": "a", "payload": 1})).await;
    server
        .plot(json!({"topic": "a", "payload": 2, "action": "replace"}))
        .await;
    assert_eq!(server.series().await["a"][1], json!([2.0]));
}

#[tokio::test]
async fn chart_reads_points_from_objects() {
    let old = json!({"xAxisType": "linear", "xAxisProperty": "t", "xAxisPropertyType": "property",
        "yAxisProperty": "v.x", "yAxisPropertyType": "property", "category": "s", "categoryType": "property"});
    let mut server = start(chart(old), PanelSettings::default()).await;
    server
        .plot(json!({"payload": [{"t": 1, "v": {"x": 10}, "s": "a"}, {"t": 2, "v": {"x": 20}, "s": "b"}, {"t": 3}]}))
        .await;
    assert_eq!(
        server.series().await,
        json!({"a": [[1.0], [10.0]], "b": [[2.0], [20.0]]})
    );

    // Varias series de un mismo objeto, con su nombre.
    let by_keys = json!({"xAxisType": "category", "xAxisProperty": "dia", "xAxisPropertyType": "property",
        "category": r#"{"t": "Temperatura", "h": ""}"#, "categoryType": "json", "chartType": "bar"});
    server.redeploy(chart(by_keys)).await;
    server
        .plot(json!({"payload": {"dia": "lunes", "t": 20, "h": 50}}))
        .await;
    server
        .plot(json!({"payload": {"dia": "martes", "t": 21}}))
        .await;
    server
        .plot(json!({"payload": {"dia": "lunes", "t": 25}}))
        .await;
    let series = server.series().await;
    assert_eq!(series["Temperatura"], json!([[1.0, 0.0], [21.0, 25.0]]));
    assert_eq!(series["h"], json!([[0.0], [50.0]]));

    // Fechas como texto y un valor en otra propiedad.
    let dated = json!({"xAxisProperty": "cuando", "xAxisPropertyType": "msg", "yAxisProperty": "medida.valor",
        "removeOlder": 0, "category": "Nivel", "categoryType": "str"});
    server.redeploy(chart(dated)).await;
    server
        .plot(json!({"cuando": "2026-01-02T03:04:05Z", "medida": {"valor": 7}, "payload": "x"}))
        .await;
    assert_eq!(
        server.series().await,
        json!({"Nivel": [[1_767_323_045_000.0], [7.0]]})
    );
}

#[tokio::test]
async fn unsupported_chart_types_leave_a_notice() {
    let mut server = start(
        chart(json!({"chartType": "radar"})),
        PanelSettings::default(),
    )
    .await;
    server.plot(json!({"payload": 1})).await;
    let mut browser = Browser::connect(server.addr).await;
    let first = browser.next("layout").await;
    let widgets = &first["layout"]["pages"][0]["groups"][0]["widgets"];
    let widgets = widgets.as_array().unwrap();
    let chart = widgets.iter().find(|w| w["id"] == "chart").unwrap();
    assert_eq!(chart["props"], json!({"unsupported": "radar"}));
}

#[tokio::test]
async fn pies_and_histograms_store_what_they_draw() {
    // Una tarta guarda el último valor de cada trozo, aunque el eje diga otra cosa.
    let fields = json!({"chartType": "pie", "xAxisType": "radial", "category": "Hoy", "categoryType": "str",
        "xAxisProperty": "x", "xAxisPropertyType": "property", "yAxisProperty": "y", "yAxisPropertyType": "property"});
    let mut server = start(chart(fields), PanelSettings::default()).await;
    let points = json!([{"x": "a", "y": 1}, {"x": "b", "y": "2"}, {"x": "a", "y": 5}]);
    server.plot(json!({"payload": points})).await;
    assert_eq!(
        server.series().await["Hoy"],
        json!([[1.0, 0.0], [2.0, 5.0]])
    );

    // Un histograma cuenta: no hace falta Y, y X puede ser el payload.
    let fields = json!({"chartType": "histogram", "xAxisType": "bins", "xmin": "0", "xmax": "10", "bins": "2",
        "xAxisProperty": "payload", "xAxisPropertyType": "msg", "category": "", "categoryType": "str"});
    server.redeploy(chart(fields)).await;
    for value in [json!(1), json!("7"), json!(8.5), json!(20), json!("x")] {
        server.plot(json!({"payload": value})).await;
    }
    assert_eq!(server.series().await[""], json!([[0.0, 1.0], [1.0, 3.0]]));

    // Con categorías, cuántas veces ha salido cada una; aquí, de las tres últimas.
    let fields = json!({"chartType": "histogram", "xAxisType": "category", "removeOlderPoints": "3",
        "xAxisProperty": "payload", "xAxisPropertyType": "msg", "category": "", "categoryType": "str"});
    server.redeploy(chart(fields)).await;
    for value in ["rojo", "verde", "rojo", "rojo"] {
        server.plot(json!({"payload": value})).await;
    }
    assert_eq!(server.series().await[""], json!([[0.0, 1.0], [2.0, 1.0]]));
}

#[tokio::test]
async fn gauge_shows_numbers_and_forwards_them() {
    let gauge = json!({"id": "chart", "type": "ui-gauge", "z": "tab", "group": "group", "gtype": "gauge-half",
        "gstyle": "needle", "title": "Nivel", "units": "l", "min": 0, "max": "100", "value": "nivel",
        "valueType": "msg", "segments": [{"from": "50", "color": "#f00"}, {"from": 0, "color": "#0f0", "text": "bajo"}],
        "wires": [["sink"]]});
    let sink = json!({"id": "sink", "type": "sink", "z": "tab", "wires": []});
    let mut server = start(panel(json!([gauge, sink])), PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    let first = browser.next("layout").await;
    let widgets = first["layout"]["pages"][0]["groups"][0]["widgets"].clone();
    let gauge = widgets
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["id"] == "chart");
    let props = &gauge.unwrap()["props"];
    assert_eq!(props["max"], 100.0);
    assert_eq!(props["segments"][0]["text"], "bajo", "ordenados: {props}");

    let mut msg = ferrored::Msg::with_payload(variant!("otro"));
    msg.set("nivel", variant!("42.5")).unwrap();
    server.runtime.send("chart", msg).await.unwrap();
    assert_eq!(
        server.arrival().await.get("payload"),
        Some(&variant!("42.5"))
    );
    assert_eq!(
        browser.next("values").await["values"]["chart"]["value"],
        42.5
    );
    // Sin la propiedad se usa el payload; sin número no cambia.
    server.send("chart", variant!(7)).await;
    server.send("chart", variant!("nada")).await;
    server.arrival().await;
    server.arrival().await;
    let mut other = Browser::connect(server.addr).await;
    assert_eq!(other.next("layout").await["values"]["chart"]["value"], 7.0);
}

/// Un widget de los que mandan, con salida al `sink`.
fn input(kind: &str, fields: Value) -> Value {
    let mut node = json!({"id": "w", "type": kind, "z": "tab", "group": "group", "label": "Receta",
        "passthru": false, "topic": "topic", "topicType": "msg", "wires": [["sink"]]});
    let fields = fields.as_object().unwrap().clone();
    node.as_object_mut().unwrap().extend(fields);
    panel(json!([node, {"id": "sink", "type": "sink", "z": "tab", "wires": []}]))
}

impl Server {
    /// Lo que enseña el widget de [`input`], como lo ve una pantalla nueva.
    async fn shown(&self) -> Value {
        let mut browser = Browser::connect(self.addr).await;
        browser.next("layout").await["values"]["w"].clone()
    }

    /// Cómo describe ferrored el widget de [`input`] a la página.
    async fn described(&self) -> Value {
        let mut browser = Browser::connect(self.addr).await;
        let first = browser.next("layout").await;
        let widgets = &first["layout"]["pages"][0]["groups"][0]["widgets"];
        let mut widgets = widgets.as_array().unwrap().iter();
        widgets.find(|w| w["id"] == "w").unwrap()["props"].clone()
    }

    /// Manda unos valores a la entrada del widget y espera a que los atienda.
    async fn feed(&mut self, payloads: Value) {
        for payload in payloads.as_array().unwrap() {
            self.send("w", payload.clone().into()).await;
            self.arrival().await;
        }
    }
}

/// Las opciones como las guarda el editor: los números y los booleanos, como
/// tales, y su tipo en `type`.
fn options() -> Value {
    json!([{"label": "Tomate", "value": "tomate", "type": "str"}, {"label": "", "value": 2, "type": "num"},
        {"label": "Sí", "value": true, "type": "bool"}])
}

#[tokio::test]
async fn dropdown_only_sends_its_options() {
    let flow = input(
        "ui-dropdown",
        json!({"options": options(), "topic": "receta", "topicType": "str"}),
    );
    let mut server = start(flow, PanelSettings::default()).await;
    let props = server.described().await;
    assert_eq!(props["options"][1], json!({"label": "2", "value": 2}));
    assert_eq!(props["search"], true);
    assert_eq!(props["onClose"], false);
    let mut browser = Browser::connect(server.addr).await;
    for value in [json!("tomate"), json!(2), json!(true)] {
        let args = json!({"value": value});
        browser.order("w", args).await.unwrap();
        let msg = server.arrival().await;
        assert_eq!(msg.get("payload").unwrap().to_json(), value);
        assert_eq!(msg.get("topic"), Some(&variant!("receta")));
        assert_eq!(server.shown().await["value"], value);
    }
    // Ni otro valor, ni otro tipo, ni varias, ni ninguna si no se puede quitar.
    for args in [
        json!({"value": "ajo"}),
        json!({"value": "2"}),
        json!({"value": ["tomate"]}),
        json!({"value": null}),
        json!({}),
    ] {
        assert!(browser.order("w", args.clone()).await.is_err(), "{args}");
    }
    server.assert_no_arrivals();
    assert_eq!(server.shown().await["value"], true);
}

#[tokio::test]
async fn dropdown_with_several_values() {
    let flow = input(
        "ui-dropdown",
        json!({"options": options(), "multiple": "true", "clearable": true, "passthru": true}),
    );
    let mut server = start(flow, PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    for value in [json!([true, "tomate"]), json!([])] {
        browser.order("w", json!({"value": value})).await.unwrap();
        let msg = server.arrival().await;
        assert_eq!(msg.get("payload").unwrap().to_json(), value);
    }
    for value in [
        json!("tomate"),
        json!(["ajo"]),
        json!([2, 2, 2, 2]),
        json!(null),
    ] {
        let refused = browser.order("w", json!({"value": value})).await;
        assert!(refused.is_err(), "{value}");
    }
    // Lo que llega se marca en el orden de las opciones; un valor suelto vale.
    server.feed(json!([[2, "tomate", "ajo"]])).await;
    assert_eq!(server.shown().await["value"], json!(["tomate", 2]));
    server.feed(json!([true, "ajo"])).await;
    assert_eq!(server.shown().await["value"], json!([true]));
    server.feed(json!([[]])).await;
    assert_eq!(server.shown().await["value"], json!([]));
}

#[tokio::test]
async fn radio_group_follows_its_input() {
    let flow = input(
        "ui-radio-group",
        json!({"options": options(), "columns": "2", "passthru": true}),
    );
    let mut server = start(flow, PanelSettings::default()).await;
    assert_eq!(server.described().await["columns"], 2);
    assert_eq!(server.shown().await, Value::Null, "sin datos todavía");
    server.feed(json!([2, "ajo"])).await;
    assert_eq!(server.shown().await["value"], 2);
    server.feed(json!([""])).await;
    assert_eq!(server.shown().await["value"], Value::Null);
    let mut browser = Browser::connect(server.addr).await;
    browser.order("w", json!({"value": 2})).await.unwrap();
    assert_eq!(server.arrival().await.get("payload"), Some(&variant!(2)));
    for value in [json!(""), json!(null), json!([2])] {
        let refused = browser.order("w", json!({"value": value})).await;
        assert!(refused.is_err(), "{value}");
    }
}

#[tokio::test]
async fn button_group_values_have_types() {
    let flow = input(
        "ui-button-group",
        json!({"useThemeColors": false, "rounded": true, "passthru": true, "options": [
            {"label": "Uno", "icon": "", "value": "1", "valueType": "num", "color": "#009933"},
            {"label": "", "icon": "mdi-home", "value": "[1, 2]", "valueType": "json", "color": "#999999"}]}),
    );
    let mut server = start(flow, PanelSettings::default()).await;
    let props = server.described().await;
    assert_eq!(props["ownColors"], true);
    assert_eq!(
        props["options"][1],
        json!({"label": "[1,2]", "value": [1, 2], "icon": "mdi-home", "color": "#999999", "bare": true})
    );
    let mut browser = Browser::connect(server.addr).await;
    browser.order("w", json!({"value": [1, 2]})).await.unwrap();
    assert_eq!(
        server.arrival().await.get("payload"),
        Some(&variant!([1, 2]))
    );
    assert!(browser.order("w", json!({"value": "1"})).await.is_err());
    server.feed(json!([1])).await;
    assert_eq!(server.shown().await["value"], 1);
    for other in [json!("otro"), json!([])] {
        server.feed(json!([1, other])).await;
        assert_eq!(server.shown().await["value"], Value::Null, "{other}");
    }
}

#[tokio::test]
async fn invalid_options_are_rejected() {
    for (option, expected) in [
        (
            json!({"value": "x", "type": "num"}),
            "una opción no es válida",
        ),
        (
            json!({"value": "{", "valueType": "json"}),
            "una opción no es válida",
        ),
        (json!({"value": "x", "valueType": "flow"}), "de tipo «flow»"),
    ] {
        let flow = input("ui-button-group", json!({"options": [option]}));
        let result = try_start(&HttpSettings::default(), &flow);
        let error = format!("{:#}", result.err().expect("se ha desplegado"));
        assert!(error.contains(expected), "«{error}» no dice «{expected}»");
    }
}

#[tokio::test]
async fn text_input_checks_what_is_written() {
    let flow = input("ui-text-input", json!({"mode": "email"}));
    let mut server = start(flow, PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    for value in [json!("ana@nave"), json!(""), json!(null)] {
        browser.order("w", json!({"value": value})).await.unwrap();
        let msg = server.arrival().await;
        assert_eq!(msg.get("payload").unwrap().to_json(), value);
        let shown = server.shown().await["value"].clone();
        assert_eq!(shown, value.as_str().unwrap_or_default());
    }
    for (value, expected) in [
        (json!("ana"), "no es una dirección de correo"),
        (json!(7), "falta un texto"),
        (json!("a".repeat(10_001)), "pasa de 10000 caracteres"),
    ] {
        let refused = browser.order("w", json!({"value": value})).await;
        let reason = refused.unwrap_err();
        assert!(reason.contains(expected), "«{reason}»");
    }
    assert!(browser.order("w", json!({})).await.is_err());
    server.assert_no_arrivals();
}

/// Lo que llega a la entrada se enseña, y las órdenes llevan el resto del
/// último mensaje.
#[tokio::test]
async fn text_input_follows_its_input() {
    let fields = json!({"mode": "textarea", "passthru": true, "sendOnBlur": false, "height": "4"});
    let mut server = start(input("ui-text-input", fields), PanelSettings::default()).await;
    let props = server.described().await;
    assert_eq!(
        (&props["onBlur"], &props["rows"]),
        (&json!(true), &json!(4.0))
    );
    let mut msg = ferrored::Msg::with_payload(variant!("<b>dos</b>\nlíneas"));
    msg.set("topic", variant!("nota")).unwrap();
    server.runtime.send("w", msg).await.unwrap();
    server.arrival().await;
    assert_eq!(server.shown().await["value"], "<b>dos</b>\nlíneas");
    let mut browser = Browser::connect(server.addr).await;
    let args = json!({"value": "otra"});
    browser.order("w", args).await.unwrap();
    assert_eq!(server.arrival().await.get("topic"), Some(&variant!("nota")));
    // Lo que no es texto se enseña como texto, y lo muy largo se corta.
    server.feed(json!([{"a": 1}])).await;
    assert_eq!(server.shown().await["value"], "{\"a\":1}");
    server.feed(json!(["ñ".repeat(10_005)])).await;
    let shown = server.shown().await;
    assert_eq!(shown["value"].as_str().unwrap().chars().count(), 10_000);
}

/// Una contraseña sale hacia el flujo, y nada más: ninguna pantalla la recibe.
#[tokio::test]
async fn passwords_are_not_shown() {
    let fields = json!({"mode": "password", "passthru": true});
    let mut server = start(input("ui-text-input", fields), PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    let args = json!({"value": "secreta"});
    browser.order("w", args).await.unwrap();
    assert_eq!(
        server.arrival().await.get("payload"),
        Some(&variant!("secreta"))
    );
    assert_eq!(server.shown().await["value"], "");
    server.feed(json!(["otra"])).await;
    assert_eq!(server.shown().await["value"], "");
    // Lo que ya se veía deja de verse si el campo pasa a ser de contraseña.
    let plain = input("ui-text-input", json!({"passthru": true}));
    server.redeploy(plain).await;
    server.feed(json!(["a la vista"])).await;
    assert_eq!(server.shown().await["value"], "a la vista");
    let secret = input("ui-text-input", json!({"mode": "password"}));
    server.redeploy(secret).await;
    assert_eq!(server.shown().await["value"], "");
}

#[tokio::test]
async fn number_input_only_sends_values_in_range() {
    let fields = json!({"min": "0", "max": "10", "step": "0.5", "passthru": true});
    let mut server = start(input("ui-number-input", fields), PanelSettings::default()).await;
    assert_eq!(server.described().await["step"], 0.5);
    let mut browser = Browser::connect(server.addr).await;
    for value in [json!(2.5), json!(10), json!(null)] {
        browser.order("w", json!({"value": value})).await.unwrap();
        let msg = server.arrival().await;
        assert_eq!(msg.get("payload").unwrap().to_json(), value);
        assert_eq!(server.shown().await["value"], value);
    }
    for value in [json!(10.1), json!(-1), json!("5"), json!([5])] {
        let refused = browser.order("w", json!({"value": value})).await;
        assert!(refused.is_err(), "{value}");
    }
    // De la entrada vale también lo que está fuera de los límites, como en
    // Dashboard 2; lo que no es un número no cambia nada.
    server.feed(json!(["12", "nada"])).await;
    assert_eq!(server.shown().await["value"], 12);
    server.feed(json!([""])).await;
    assert_eq!(server.shown().await["value"], Value::Null);
}

/// Un formulario con un campo de cada clase.
fn form(fields: Value) -> Value {
    let mut form = json!({
        "options": [
            {"label": "Referencia", "key": "ref", "type": "text", "required": true},
            {"label": "Kilos", "key": "kilos", "type": "number", "required": false},
            {"label": "Envase", "key": "envase", "type": "dropdown", "required": false},
            {"label": "Destinos", "key": "destinos", "type": "multiselect", "required": false},
            {"label": "Clave", "key": "clave", "type": "password", "required": false},
            {"label": "Día", "key": "dia", "type": "date", "required": false},
            {"label": "Urgente", "key": "urgente", "type": "switch", "required": true}],
        "dropdownOptions": [
            {"dropdown": "envase", "value": "lata", "label": "Lata"},
            {"dropdown": "envase", "value": "brik", "label": ""},
            {"dropdown": "destinos", "value": "es", "label": "España"},
            {"dropdown": "destinos", "value": "pt", "label": "Portugal"}],
    });
    let extra = fields.as_object().unwrap().clone();
    form.as_object_mut().unwrap().extend(extra);
    input("ui-form", form)
}

#[tokio::test]
async fn form_sends_all_its_fields_together() {
    let mut server = start(form(json!({})), PanelSettings::default()).await;
    let props = server.described().await;
    assert_eq!(
        props["fields"][2]["options"][1],
        json!({"label": "brik", "value": "brik"})
    );
    let mut msg = ferrored::Msg::new();
    msg.set("topic", variant!("lote")).unwrap();
    server.runtime.send("w", msg).await.unwrap();
    // El mensaje de antes no sale por ningún sitio: se espera a su efecto.
    sleep(Duration::from_millis(100)).await;

    let mut browser = Browser::connect(server.addr).await;
    let args = json!({"values": {"ref": "L-1", "otro": "no está"}});
    browser.order("w", args).await.unwrap();
    let msg = server.arrival().await;
    assert_eq!(
        msg.get("payload").unwrap().to_json(),
        json!({"ref": "L-1", "kilos": null, "envase": "", "destinos": [], "clave": "", "dia": "",
            "urgente": false})
    );
    assert_eq!(msg.get("topic"), Some(&variant!("lote")));
    assert_eq!(msg.get("_event"), Some(&variant!("submit")));

    let full = json!({"ref": "L-2", "kilos": 12.5, "envase": "lata", "destinos": ["es", "pt"],
        "clave": "secreta", "dia": "2026-12-29", "urgente": true});
    browser.order("w", json!({"values": full})).await.unwrap();
    let msg = server.arrival().await;
    assert_eq!(msg.get("payload").unwrap().to_json(), full);
    assert_eq!(server.shown().await, Value::Null, "enviar no guarda nada");
}

#[tokio::test]
async fn form_checks_each_field() {
    let mut server = start(form(json!({})), PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    for (field, value, expected) in [
        ("ref", json!(""), "«Referencia»: hay que rellenarlo"),
        ("ref", json!(7), "«Referencia»: no es un texto"),
        ("ref", json!("a".repeat(10_001)), "pasa de 10000"),
        ("kilos", json!("12"), "«Kilos»: no es un número"),
        ("envase", json!("saco"), "no es una de las opciones"),
        ("destinos", json!(["fr"]), "no es una de las opciones"),
        ("destinos", json!(["es", "es", "es"]), "no es una de las"),
        ("destinos", json!("es"), "se esperaba un array"),
        ("dia", json!("mañana"), "«Día»: no es una fecha"),
        ("urgente", json!("sí"), "se esperaba sí o no"),
    ] {
        let mut values = json!({"ref": "L-1"});
        values[field] = value;
        let refused = browser.order("w", json!({"values": values})).await;
        let reason = refused.unwrap_err();
        assert!(reason.contains(expected), "«{reason}» no dice «{expected}»");
    }
    assert!(browser.order("w", json!({"values": [1]})).await.is_err());
    server.assert_no_arrivals();
}

/// Un mensaje rellena los campos, sumándose a los de antes. La contraseña no
/// llega a las pantallas.
#[tokio::test]
async fn form_is_filled_from_its_input() {
    let mut server = start(form(json!({})), PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    browser.next("layout").await;
    let filled = |shown: &Value| {
        let fields = shown["value"].as_object().unwrap().clone();
        Value::Object(fields.into_iter().map(|(k, v)| (k, v[1].clone())).collect())
    };
    server
        .send(
            "w",
            variant!({"ref": 7, "clave": "x", "otro": 1, "envase": "saco", "urgente": true}),
        )
        .await;
    let first = browser.next("values").await["values"]["w"].clone();
    assert_eq!(
        filled(&first),
        json!({"ref": "7", "envase": null, "urgente": true})
    );
    server
        .send("w", variant!({"kilos": "3", "destinos": ["pt", "fr"]}))
        .await;
    let second = browser.next("values").await["values"]["w"].clone();
    assert_eq!(second["value"]["ref"], first["value"]["ref"], "la misma");
    assert_eq!(filled(&second)["destinos"], json!(["pt"]));
    assert_eq!(filled(&second)["kilos"], 3.0);
    // Al desplegar, un campo que ya no está se olvida.
    let only = json!({"options": [{"label": "", "key": "kilos", "type": "number"}]});
    server.redeploy(form(only)).await;
    assert_eq!(filled(&server.shown().await), json!({"kilos": 3.0}));
}

#[tokio::test]
async fn invalid_inputs_are_rejected() {
    let field = |key: &str, kind: &str| json!({"label": "Kilos", "key": key, "type": kind});
    for (kind, fields, expected) in [
        ("ui-text-input", json!({"mode": "file"}), "«file»"),
        (
            "ui-number-input",
            json!({"min": 5, "max": 1}),
            "no puede ser mayor",
        ),
        (
            "ui-form",
            json!({"options": [field("", "text")]}),
            "no tiene nombre",
        ),
        (
            "ui-form",
            json!({"options": [field("a", "text"), field("a", "date")]}),
            "dos campos",
        ),
        (
            "ui-form",
            json!({"options": [field("a", "file")]}),
            "no está soportado",
        ),
    ] {
        let result = try_start(&HttpSettings::default(), &input(kind, fields));
        let error = format!("{:#}", result.err().expect("se ha desplegado"));
        assert!(error.contains(expected), "«{error}» no dice «{expected}»");
    }
}

/// Quien solo puede mirar no rellena un formulario ni escribe en un campo.
#[tokio::test]
async fn read_users_cannot_write() {
    let mut server = start(form(json!({})), users()).await;
    let mut browser = Browser::connect(server.addr).await;
    let token = server.token("luis").await;
    browser.send(json!({"auth": token})).await;
    let args = json!({"values": {"ref": "L-1"}});
    let refused = browser.order("w", args).await.unwrap_err();
    assert!(refused.contains("solo puede mirar"), "{refused}");
    server.assert_no_arrivals();
}

/// Las filas de una pantalla nueva: `(número, fila)`.
fn table_rows(shown: &Value) -> Vec<(u64, Value)> {
    let rows = shown["rows"]["rows"].as_array().unwrap().iter();
    rows.map(|row| (row[0].as_u64().unwrap(), row[1].clone()))
        .collect()
}

#[tokio::test]
async fn table_appends_replaces_and_clears() {
    let flow = input("ui-table", json!({"action": "append", "uniqueKey": "id"}));
    let mut server = start(flow, PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    let first = browser.next("layout").await;
    assert_eq!(first["values"], json!({}), "sin datos todavía");
    server
        .send("w", variant!([{"id": 1, "t": "a"}, {"id": 2, "t": "b"}]))
        .await;
    let news = browser.next("values").await["values"]["w"]["rows"].clone();
    assert_eq!(news["all"], true);
    // Después solo llega lo que cambia.
    server.send("w", variant!({"id": 1, "t": "<b>"})).await;
    let news = browser.next("values").await["values"]["w"]["rows"].clone();
    assert_eq!(news["all"], false);
    assert_eq!(news["rows"][0][1], json!({"id": 1, "t": "<b>"}));
    assert_eq!(news["rows"].as_array().unwrap().len(), 1);
    // Ni un texto ni lo que no es un objeto son filas, y sin payload no cambia.
    server.send("w", variant!("texto")).await;
    server.send("w", variant!([3, "x"])).await;
    let mut off = ferrored::Msg::new();
    off.set("enabled", true).unwrap();
    server.runtime.send("w", off).await.unwrap();
    browser.next("values").await;
    let rows = table_rows(&server.shown().await);
    let values: Vec<&Value> = rows.iter().map(|(_, row)| row).collect();
    assert_eq!(
        json!(values),
        json!([{"id": 1, "t": "<b>"}, {"id": 2, "t": "b"}])
    );
    server.send("w", variant!([])).await;
    browser.next("values").await;
    assert_eq!(table_rows(&server.shown().await), []);
    server.assert_no_arrivals();
}

#[tokio::test]
async fn table_orders_send_the_row_ferrored_has() {
    let columns = json!([{"title": "Id", "key": "id", "keyType": "key", "type": "text"},
        {"title": "", "key": "Parar", "keyType": "str", "type": "button"}]);
    let fields = json!({"action": "replace", "autocols": false, "columns": columns,
        "selectionType": "click", "topic": "", "topicType": ""});
    let mut server = start(input("ui-table", fields), PanelSettings::default()).await;
    server.send("w", variant!([{"id": 1}, {"id": 2}])).await;
    sleep(Duration::from_millis(100)).await;
    let rows = table_rows(&server.shown().await);
    let mut browser = Browser::connect(server.addr).await;
    let args = json!({"action": "row_click", "row": rows[1].0, "payload": {"id": 9}});
    browser.order("w", args.clone()).await.unwrap();
    let msg = server.arrival().await;
    assert_eq!(msg.get("payload"), Some(&variant!({"id": 2})));
    assert_eq!(msg.get("action"), Some(&variant!("row_click")));
    assert_eq!(msg.get("topic"), None);
    let args2 = json!({"action": "button_click", "row": rows[0].0, "column": "Parar"});
    browser.order("w", args2).await.unwrap();
    let msg = server.arrival().await;
    assert_eq!(msg.get("column"), Some(&variant!("Parar")));
    assert_eq!(msg.get("payload"), Some(&variant!({"id": 1})));
    // La que se acaba de ir vale todavía: es la que tenía delante.
    server.send("w", variant!([{"id": 3}])).await;
    browser.order("w", args).await.unwrap();
    assert_eq!(
        server.arrival().await.get("payload"),
        Some(&variant!({"id": 2}))
    );
    let row = rows[0].0;
    for (args, expected) in [
        (json!({"action": "row_click", "row": 7}), "ya no está"),
        (json!({"action": "row_click"}), "falta la fila"),
        (
            json!({"action": "button_click", "row": row, "column": "id"}),
            "no hay botones",
        ),
        (
            json!({"action": "multi_select", "rows": [row]}),
            "no atiende a",
        ),
    ] {
        let reason = browser.order("w", args).await.unwrap_err();
        assert!(reason.contains(expected), "«{reason}» no dice «{expected}»");
    }
    server.assert_no_arrivals();
}

#[tokio::test]
async fn table_with_checkboxes_sends_all_the_chosen_rows() {
    let fields = json!({"selectionType": "checkbox", "autocols": true, "maxrows": "10",
        "mobileBreakpointType": "defaults", "mobileBreakpoint": "sm"});
    let mut server = start(input("ui-table", fields), PanelSettings::default()).await;
    let props = server.described().await;
    assert_eq!(
        (&props["pageSize"], &props["narrow"], &props["columns"]),
        (&json!(10), &json!(576.0), &Value::Null)
    );
    server.send("w", variant!([{"id": 1}, {"id": 2}])).await;
    sleep(Duration::from_millis(100)).await;
    let rows = table_rows(&server.shown().await);
    let mut browser = Browser::connect(server.addr).await;
    for (numbers, expected) in [
        (json!([rows[1].0, rows[0].0]), json!([{"id": 2}, {"id": 1}])),
        (json!([]), json!([])),
    ] {
        let args = json!({"action": "multi_select", "rows": numbers});
        browser.order("w", args).await.unwrap();
        let msg = server.arrival().await;
        assert_eq!(msg.get("payload").unwrap().to_json(), expected);
        assert_eq!(msg.get("action"), Some(&variant!("multi_select")));
    }
    let twice = json!({"action": "multi_select", "rows": [rows[0].0, rows[0].0]});
    assert!(browser.order("w", twice).await.is_err());
}

/// Solo un panel con una columna de imágenes deja pedirlas a otros sitios.
#[tokio::test]
async fn images_from_other_sites_need_an_image_column() {
    for (kind, allowed) in [("text", false), ("image", true)] {
        let columns = json!([{"title": "Foto", "key": "foto", "type": kind}]);
        let flow = input("ui-table", json!({"autocols": false, "columns": columns}));
        let server = start(flow, PanelSettings::default()).await;
        let url = format!("http://{}/dashboard", server.addr);
        let response = server.client.get(url).send().await.unwrap();
        let policy = response.headers()["content-security-policy"]
            .to_str()
            .unwrap();
        assert_eq!(policy.contains("https:"), allowed, "{policy}");
        assert!(policy.contains("script-src 'self';"), "{policy}");
    }
}

#[tokio::test]
async fn progress_shows_a_percentage() {
    let mut server = start(
        input("ui-progress", json!({"color": "warning"})),
        PanelSettings::default(),
    )
    .await;
    assert_eq!(server.described().await["color"], "#ff8e00");
    let mut browser = Browser::connect(server.addr).await;
    browser.next("layout").await;
    for (given, shown) in [(json!(42.5), 42.5), (json!("7"), 7.0), (json!(130), 100.0)] {
        server.send("w", given.into()).await;
        let seen = browser.next("values").await;
        assert_eq!(seen["values"]["w"]["value"], shown);
    }
    server.send("w", variant!("nada")).await;
    sleep(Duration::from_millis(100)).await;
    assert_eq!(server.shown().await["value"], 100.0);
    assert!(browser.order("w", json!({"value": 1})).await.is_err());
    server.assert_no_arrivals();
}

/// Un aviso con salida al `sink`.
fn notification(fields: Value) -> Value {
    let mut node = json!({"id": "w", "type": "ui-notification", "z": "tab", "ui": "base",
        "name": "Aviso", "displayTime": "3", "wires": [["sink"]]});
    let fields = fields.as_object().unwrap().clone();
    node.as_object_mut().unwrap().extend(fields);
    panel(json!([node, {"id": "sink", "type": "sink", "z": "tab", "wires": []}]))
}

#[tokio::test]
async fn notifications_are_events_and_remember_their_message() {
    let flow = notification(json!({"allowConfirm": true}));
    let mut server = start(flow, PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    let first = browser.next("layout").await;
    assert_eq!(first["events"], json!([]));
    let props = &first["layout"]["notices"][0]["props"];
    assert_eq!(
        (&props["position"], &props["seconds"], &props["input"]),
        (&json!("top right"), &json!(3.0), &Value::Null)
    );
    let mut msg = ferrored::Msg::with_payload(variant!("Nivel alto"));
    msg.set("topic", "silo").unwrap();
    server.runtime.send("w", msg).await.unwrap();
    let event = browser.next("events").await["events"][0].clone();
    assert_eq!(
        (&event["widget"], &event["open"], &event["text"]),
        (&json!("w"), &json!(true), &json!("Nivel alto"))
    );
    // Lo que entra también sale.
    assert_eq!(
        server.arrival().await.get("payload"),
        Some(&variant!("Nivel alto"))
    );
    for close in ["confirm_clicked", "dismiss_clicked", "timeout"] {
        let args = json!({"close": close, "mark": event["mark"]});
        browser.order("w", args).await.unwrap();
        let msg = server.arrival().await;
        assert_eq!(msg.get("payload").and_then(|p| p.as_str()), Some(close));
        assert_eq!(msg.get("topic"), Some(&variant!("silo")));
    }
    for args in [
        json!({"close": "timeout", "mark": 1}),
        json!({"close": "otra", "mark": event["mark"]}),
        json!({"mark": event["mark"]}),
    ] {
        assert!(browser.order("w", args.clone()).await.is_err(), "{args}");
    }
    // A quien conecta ahora se le dice que acaba de pasar; no es un valor.
    let mut other = Browser::connect(server.addr).await;
    let first = other.next("layout").await;
    assert_eq!(first["values"], json!({}));
    assert_eq!(first["events"][0]["mark"], event["mark"]);
    server.assert_no_arrivals();
}

#[tokio::test]
async fn notifications_can_go_to_one_screen() {
    let mut server = start(notification(json!({})), PanelSettings::default()).await;
    let mut one = Browser::connect(server.addr).await;
    let mut two = Browser::connect(server.addr).await;
    two.next("layout").await;
    one.next("layout").await;
    server.send("w", variant!("a todas")).await;
    server.arrival().await;
    let mark = one.next("events").await["events"][0]["mark"].clone();
    two.next("events").await;
    let args = json!({"close": "dismiss_clicked", "mark": mark});
    one.order("w", args).await.unwrap();
    // Con el mensaje de esa pantalla, la contestación solo va a ella.
    let mut msg = server.arrival().await;
    msg.set("payload", "solo a ti").unwrap();
    server.runtime.send("w", msg).await.unwrap();
    let event = one.next("events").await["events"][0].clone();
    assert_eq!(event["text"], "solo a ti");
    server.send("w", variant!("otra vez a todas")).await;
    let event = two.next("events").await["events"][0].clone();
    assert_eq!(event["text"], "otra vez a todas");
}

#[tokio::test]
async fn notifications_check_what_is_written() {
    let fields = json!({"showInput": true, "inputType": "number", "allowDismiss": false,
        "displayTime": "0"});
    let mut server = start(notification(fields), PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    browser.next("layout").await;
    server.send("w", variant!("¿Cuántos?")).await;
    server.arrival().await;
    let mark = browser.next("events").await["events"][0]["mark"].clone();
    let args = |close: &str, value: Value| json!({"close": close, "mark": mark, "value": value});
    for value in [json!(12.5), json!(null)] {
        let args = args("confirm_clicked", value.clone());
        browser.order("w", args).await.unwrap();
        let msg = server.arrival().await;
        assert_eq!(msg.get("payload").unwrap().to_json(), value);
    }
    for args in [
        args("confirm_clicked", json!("12")),
        args("dismiss_clicked", json!(null)),
        args("timeout", json!(null)),
    ] {
        assert!(browser.order("w", args.clone()).await.is_err(), "{args}");
    }
    server.assert_no_arrivals();
    for (fields, expected) in [
        (json!({"ui": ""}), "falta elegir el ui-base"),
        (json!({"showInput": true, "inputType": "file"}), "«file»"),
    ] {
        let result = try_start(&HttpSettings::default(), &notification(fields));
        let error = format!("{:#}", result.err().expect("se ha desplegado"));
        assert!(error.contains(expected), "«{error}» no dice «{expected}»");
    }
}

impl Server {
    /// Manda un mensaje entero al widget de [`input`].
    async fn message(&self, fields: Value) {
        let mut msg = ferrored::Msg::new();
        for (key, value) in fields.as_object().unwrap() {
            msg.set(key, value.clone()).unwrap();
        }
        self.runtime.send("w", msg).await.unwrap();
        sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn ui_update_changes_how_it_looks_and_what_it_accepts() {
    let flow = input("ui-slider", json!({"min": 0, "max": 10, "step": 1}));
    let mut server = start(flow.clone(), PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    browser.next("layout").await;
    server
        .message(json!({"payload": 4, "ui_update": {"max": "50", "label": 7}}))
        .await;
    let values = browser.next("values").await["values"]["w"].clone();
    assert_eq!(values["value"], 4);
    assert_eq!(values["props"]["max"], 50.0);
    assert_eq!(values["props"]["label"], "7");
    browser.order("w", json!({"value": 40})).await.unwrap();
    assert_eq!(server.arrival().await.get("payload"), Some(&variant!(40)));
    // Lo que no vale no cambia nada, y lo demás de un mensaje con campos que no
    // existen, sí.
    for update in [
        json!({"max": -1, "label": "no"}),
        json!("texto"),
        json!({"className": "x"}),
    ] {
        server.message(json!({"ui_update": update})).await;
        assert_eq!(server.shown().await["props"]["label"], "7");
    }
    server
        .message(json!({"ui_update": {"nada": 1, "color": "red"}}))
        .await;
    assert_eq!(server.shown().await["props"]["color"], "red");
    // Sigue tras un despliegue, encima de lo que traiga el nodo.
    server.redeploy(flow).await;
    let shown = server.shown().await;
    assert_eq!(shown["props"]["max"], 50.0);
    let mut browser = Browser::connect(server.addr).await;
    browser.order("w", json!({"value": 45})).await.unwrap();
    server.arrival().await;
    // Si con el nodo nuevo ya no vale, se olvida.
    let other = input("ui-slider", json!({"min": 60, "max": 100}));
    server.redeploy(other).await;
    assert_eq!(server.shown().await["props"], Value::Null);
}

#[tokio::test]
async fn options_can_change() {
    let flow = input("ui-dropdown", json!({"options": ["a", "b"]}));
    let mut server = start(flow, PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    server
        .message(json!({"options": ["b", {"label": "C", "value": 3}], "payload": 3}))
        .await;
    assert_eq!(server.shown().await["value"], 3);
    browser.order("w", json!({"value": "b"})).await.unwrap();
    server.arrival().await;
    assert!(browser.order("w", json!({"value": "a"})).await.is_err());
    // El valor pasa a ser un array, y vuelve.
    server
        .message(json!({"ui_update": {"multiple": true}}))
        .await;
    assert_eq!(server.shown().await["value"], json!(["b"]));
    browser
        .order("w", json!({"value": ["b", 3]}))
        .await
        .unwrap();
    server.arrival().await;
    server
        .message(json!({"ui_update": {"multiple": false}}))
        .await;
    assert_eq!(server.shown().await["value"], "b");
    let bad = json!({"ui_update": {"options": "x"}, "options": {"a": 1}});
    server.message(bad).await;
    assert_eq!(
        server.shown().await["props"]["options"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn form_fields_can_change() {
    let mut server = start(form(json!({})), PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    let options = json!([{"label": "Uno", "key": "uno", "type": "text", "required": true}]);
    server
        .message(json!({"ui_update": {"options": options, "label": "Otro"}}))
        .await;
    let props = server.shown().await["props"].clone();
    assert_eq!(props["label"], "Otro");
    assert_eq!(props["fields"][0]["key"], "uno");
    let args = json!({"values": {"uno": "1"}, "secret": []});
    browser.order("w", args).await.unwrap();
    assert_eq!(
        server.arrival().await.get("payload"),
        Some(&variant!({"uno": "1"}))
    );
}

#[tokio::test]
async fn an_input_can_become_a_password() {
    let flow = input("ui-text-input", json!({"mode": "text"}));
    let mut server = start(flow, PanelSettings::default()).await;
    server.message(json!({"payload": "a la vista"})).await;
    server
        .message(json!({"ui_update": {"mode": "password"}}))
        .await;
    assert_eq!(server.shown().await["value"], "");
    server.message(json!({"ui_update": {"mode": "text"}})).await;
    // Escrito cuando todavía lo era.
    let mut browser = Browser::connect(server.addr).await;
    let args = json!({"value": "secreta", "secret": true});
    browser.order("w", args).await.unwrap();
    server.arrival().await;
    assert_eq!(server.shown().await["value"], "");
}

#[tokio::test]
async fn gauges_change_their_scale() {
    let flow = input("ui-gauge", json!({"title": "Presión", "min": 0, "max": 10}));
    let server = start(flow, PanelSettings::default()).await;
    server
        .message(json!({"ui_update": {"label": "Caudal", "max": 90, "segments": [{"from": "5", "color": "red"}]}}))
        .await;
    let props = server.shown().await["props"].clone();
    assert_eq!(props["label"], "Caudal");
    assert_eq!(props["max"], 90.0);
    assert_eq!(props["segments"][0]["from"], 5.0);
}

#[tokio::test]
async fn a_notification_can_change_for_one_screen() {
    let fields = json!({"allowDismiss": true, "allowConfirm": false, "displayTime": "0"});
    let mut server = start(notification(fields), PanelSettings::default()).await;
    let mut one = Browser::connect(server.addr).await;
    one.next("layout").await;
    server
        .message(json!({"payload": "hola", "ui_update": {"allowConfirm": true, "color": "red"}}))
        .await;
    server.arrival().await;
    let props = one.next("values").await["values"]["w"]["props"].clone();
    assert_eq!(props["confirm"], "Confirmar");
    assert_eq!(props["color"], "red");
    let event = one.next("events").await["events"][0].clone();
    assert_eq!(event["props"], Value::Null);
    let args = json!({"close": "confirm_clicked", "mark": event["mark"]});
    one.order("w", args).await.unwrap();
    // Solo para esa pantalla: no se guarda.
    let mut msg = server.arrival().await;
    msg.set("payload", "a ti").unwrap();
    msg.set(
        "ui_update",
        json!({"allowConfirm": false, "allowDismiss": false}),
    )
    .unwrap();
    server.runtime.send("w", msg).await.unwrap();
    server.arrival().await;
    let event = one.next("events").await["events"][0].clone();
    assert_eq!(event["props"]["confirm"], Value::Null);
    for close in ["confirm_clicked", "dismiss_clicked"] {
        let args = json!({"close": close, "mark": event["mark"]});
        assert!(one.order("w", args).await.is_err());
    }
    assert_eq!(server.shown().await["props"]["confirm"], "Confirmar");
}

/// Dos páginas con un grupo cada una, un enlace, un `ui-control` («w») y un
/// `ui-event`; todo sale al `sink`.
fn steered(fields: Value) -> Value {
    let mut node = json!({"id": "w", "type": "ui-control", "z": "tab", "ui": "base",
        "events": "none", "inputMode": "payload", "wires": [["sink"]]});
    let fields = fields.as_object().unwrap().clone();
    node.as_object_mut().unwrap().extend(fields);
    panel(json!([
        node,
        {"id": "link", "type": "ui-link", "ui": "base", "name": "Manual", "path": "https://example.com", "order": 2, "target": "_blank"},
        {"id": "page2", "type": "ui-page", "name": "Lotes", "ui": "base", "path": "/lotes", "order": 3},
        {"id": "group2", "type": "ui-group", "name": "Sala", "page": "page2", "order": 1, "visible": "false"},
        {"id": "button", "type": "ui-button", "z": "tab", "group": "group", "name": "Marcha", "payload": "ya", "wires": [["sink"]]},
        {"id": "button2", "type": "ui-button", "z": "tab", "group": "group2", "name": "Marcha", "payload": "dos", "wires": [["sink"]]},
        {"id": "sink", "type": "sink", "z": "tab", "wires": []}
    ]))
}

#[tokio::test]
async fn ui_control_shows_hides_and_disables() {
    let mut server = start(steered(json!({})), PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    let layout = browser.next("layout").await["layout"].clone();
    assert_eq!(layout["pages"][1]["groups"][0]["visible"], false);
    assert_eq!(layout["links"][0]["at"], 1);
    let click = json!({"type": "click"});
    assert!(browser.order("button2", click.clone()).await.is_err());
    let payload = json!({"groups": {"show": ["Lotes:Sala"]}, "pages": {"disable": [{"page": "Bombas"}]},
        "widgets": {"hide": ["text"]}});
    server.message(json!({"payload": payload})).await;
    // Como en Dashboard 2, avisa por su salida de que ha hecho algo.
    for _ in 0..2 {
        let payload = server.arrival().await.get("payload").cloned();
        assert_eq!(payload, Some(variant!("input")));
    }
    let values = browser.next("values").await["values"].clone();
    assert_eq!(values["group2"], json!({"visible": true}));
    assert_eq!(values["page"], json!({"enabled": false}));
    assert_eq!(values["text"]["visible"], false);
    browser.order("button2", click.clone()).await.unwrap();
    server.arrival().await;
    assert!(browser.order("button", click.clone()).await.is_err());
    // Por los widgets también, y sigue tras un despliegue.
    let payload =
        json!({"pages": {"enable": ["Bombas"]}, "widgets": {"disable": ["Lotes:Sala:Marcha"]}});
    server.message(json!({"payload": payload})).await;
    server.arrival().await;
    server.redeploy(steered(json!({}))).await;
    let mut browser = Browser::connect(server.addr).await;
    browser.order("button", click.clone()).await.unwrap();
    server.arrival().await;
    assert!(browser.order("button2", click).await.is_err());
}

#[tokio::test]
async fn ui_control_only_for_one_screen() {
    let mut server = start(steered(json!({})), PanelSettings::default()).await;
    let mut one = Browser::connect(server.addr).await;
    let mut two = Browser::connect(server.addr).await;
    one.next("layout").await;
    two.next("layout").await;
    let click = json!({"type": "click"});
    one.order("button", click.clone()).await.unwrap();
    let client = server.arrival().await.get("_client").unwrap().to_json();
    let payload = json!({"page": "Lotes", "groups": {"hide": ["group"], "show": ["group2"]}});
    server
        .message(json!({"payload": payload, "_client": client}))
        .await;
    server.arrival().await;
    let mine = one.next("mine").await["mine"].clone();
    assert_eq!(mine["group"], json!({"visible": false}));
    let event = one.next("events").await["events"][0].clone();
    assert_eq!(event["page"], "page2");
    assert!(one.order("button", click.clone()).await.is_err());
    one.order("button2", click.clone()).await.unwrap();
    server.arrival().await;
    // La otra sigue igual, y las que se abran después también.
    two.order("button", click.clone()).await.unwrap();
    server.arrival().await;
    assert!(two.order("button2", click.clone()).await.is_err());
    // Lo último que se dice para todas también vale para esa.
    let payload = json!({"groups": {"show": ["group"]}});
    server.message(json!({"payload": payload})).await;
    server.arrival().await;
    one.order("button", click).await.unwrap();
    // Un `clientId` no se atiende, en vez de ir a todas.
    server
        .message(json!({"payload": "Bombas", "_client": {"clientId": "x"}}))
        .await;
    server.message(json!({"payload": "+1"})).await;
    let event = two.next("events").await["events"][0].clone();
    assert_eq!(event["page"], "+1");
}

#[tokio::test]
async fn ui_control_navigates() {
    let server = start(steered(json!({})), PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    browser.next("layout").await;
    for (payload, expected) in [
        (json!("Lotes"), json!("page2")),
        // El enlace cuenta, como en Dashboard 2.
        (json!(2), json!("page2")),
        (json!({"tab": 0, "query": {"n": 1}}), json!("page")),
        (json!({"page": "-1"}), json!("-1")),
        (json!(""), json!("")),
    ] {
        server.message(json!({"payload": payload})).await;
        let event = browser.next("events").await["events"][0].clone();
        assert_eq!(event["page"], expected, "{payload}");
    }
    let payload = json!({"url": "https://example.com/a", "target": "_blank"});
    server.message(json!({"payload": payload})).await;
    let event = browser.next("events").await["events"][0].clone();
    assert_eq!(event["url"], "https://example.com/a");
    // Lo que no vale no llega a ninguna pantalla.
    for payload in [
        json!("Nada"),
        json!(1),
        json!(9),
        json!(-1),
        json!([1]),
        json!(null),
        json!({"url": "javascript:alert(1)"}),
        json!({"groups": {"show": "Sala"}}),
        json!({"groups": {"show": ["Nada:Sala"]}}),
        json!({"widgets": {"hide": ["a:b:c:d"]}}),
        json!({"pages": {"hide": [""]}}),
    ] {
        server.message(json!({"payload": payload})).await;
    }
    server.message(json!({"payload": "Bombas"})).await;
    let events = browser.next("events").await["events"].clone();
    assert_eq!(events[0]["page"], "page");
}

#[tokio::test]
async fn ui_control_runs_its_actions() {
    let actions = json!([
        {"action": "hide", "targetType": "group", "target": "group"},
        {"action": "show", "targetType": "msg", "target": "ver"},
        {"action": "navigate", "targetType": "page", "target": "page2"},
    ]);
    let flow = steered(json!({"inputMode": "actions", "actions": actions}));
    let server = start(flow, PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    browser.next("layout").await;
    server
        .message(json!({"payload": "da igual", "ver": ["Lotes:Sala", "button2"]}))
        .await;
    let values = browser.next("values").await["values"].clone();
    assert_eq!(values["group"]["visible"], false);
    assert_eq!(values["group2"]["visible"], true);
    assert_eq!(values["button2"]["visible"], true);
    assert_eq!(browser.next("events").await["events"][0]["page"], "page2");
    // Un nombre que es de dos cosas distintas no se adivina.
    for ver in [json!("Nada"), json!(null)] {
        server.message(json!({"ver": ver})).await;
    }
    browser.assert_quiet().await;
}

#[tokio::test]
async fn tabs_and_windows_are_steered() {
    let mut flow = steered(json!({"events": "change"}));
    let nodes = flow.as_array_mut().unwrap();
    let page = nodes.iter_mut().find(|n| n["id"] == "page").unwrap();
    page["layout"] = json!("tabs");
    page["tabs"] = json!([{"id": "t1", "name": "Uno"}, {"id": "t2", "name": "Dos"}]);
    let group = nodes.iter_mut().find(|n| n["id"] == "group").unwrap();
    group["tab"] = json!("t1");
    nodes.extend([
        json!({"id": "window", "type": "ui-group", "name": "Límites", "page": "page", "groupType": "dialog", "visible": "false"}),
        json!({"id": "inside", "type": "ui-button", "z": "tab", "group": "window", "payload": "Límites", "payloadType": "str"}),
        json!({"id": "opens", "type": "ui-button", "z": "tab", "group": "group", "payload": "window", "payloadType": "modal",
               "topic": "", "topicType": "str", "wires": [["sink"]]}),
    ]);
    let mut server = start(flow, PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    let layout = browser.next("layout").await["layout"].clone();
    let page = &layout["pages"][0];
    assert_eq!(page["layout"], "tabs");
    assert_eq!(
        page["tabs"][0],
        json!({"id": "t1", "key": "page:t1", "name": "Uno"})
    );
    let groups = page["groups"].as_array().unwrap();
    let group = groups.iter().find(|g| g["id"] == "group").unwrap();
    assert_eq!(group["tab"], "page:t1");

    // Un botón que abre una ventana manda su nombre.
    let click = || json!({"type": "click"});
    browser.order("opens", click()).await.unwrap();
    assert_eq!(server.json().await["payload"], "Límites");
    // Lo de una ventana vale aunque la configuración diga que no se ve.
    browser.order("inside", click()).await.unwrap();

    // Lo que cuenta la página de sus pestañas; una que no existe, no.
    browser
        .send(json!({"at": "page", "query": {}, "tab": {"id": "t1", "index": 0}}))
        .await;
    assert_eq!(server.json().await["payload"], "change");
    let seen = server.json().await;
    assert_eq!(
        (
            &seen["payload"],
            &seen["tab"],
            &seen["id"],
            &seen["name"],
            &seen["page"]
        ),
        (
            &json!("tab"),
            &json!(0),
            &json!("t1"),
            &json!("Uno"),
            &json!("Bombas")
        )
    );
    for tab in [
        json!({"id": "nada", "index": 0}),
        json!({"id": "t1", "index": 99}),
        json!("t1"),
    ] {
        let message = json!({"at": "page", "query": {}, "again": true, "tab": tab});
        browser.send(message).await;
        tokio::time::sleep(Duration::from_millis(110)).await;
    }

    // Una ventana se abre ahora; no se guarda para quien venga después.
    let payload = json!({"groups": {"show": ["Bombas:Límites"]}});
    server.message(json!({"payload": payload})).await;
    let event = browser.next("events").await["events"][0].clone();
    assert_eq!(event["windows"], json!({"window": true}));
    assert_eq!(server.json().await["payload"], "input");
    // Una pestaña escondida no acepta órdenes.
    for hide in [
        json!("Bombas:Uno"),
        json!({"page": "page", "tab": "t1"}),
        json!("t1"),
    ] {
        let payload = json!({"pageTabs": {"hide": [hide]}});
        server.message(json!({"payload": payload})).await;
        let values = browser.next("values").await["values"].clone();
        assert_eq!(values, json!({"page:t1": {"visible": false}}));
        let refused = browser.order("opens", click()).await;
        assert!(refused.unwrap_err().contains("deshabilitado"));
        let payload = json!({"pageTabs": {"show": ["Uno"]}});
        server.message(json!({"payload": payload})).await;
        browser.next("values").await;
    }
    for wrong in [
        json!("Tres"),
        json!("Nada:Uno"),
        json!({"page": "page"}),
        json!("a:b:c"),
        json!(1),
    ] {
        let payload = json!({"pageTabs": {"hide": [wrong]}, "groups": {"hide": ["Sala"]}});
        server.message(json!({"payload": payload})).await;
    }
    browser.assert_quiet().await;
    browser.order("opens", click()).await.unwrap();
}

impl Browser {
    /// No llega nada más que los latidos.
    async fn assert_quiet(&mut self) {
        let next = timeout(Duration::from_millis(300), self.next("events")).await;
        assert!(next.is_err(), "ha llegado {next:?}");
    }
}

#[tokio::test]
async fn screens_are_reported_to_the_flow() {
    let mut flow = steered(json!({"events": "all"}));
    flow.as_array_mut().unwrap().push(
        json!({"id": "event", "type": "ui-event", "z": "tab", "ui": "base", "wires": [["sink"]]}),
    );
    let mut server = start(flow, PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    browser.next("layout").await;
    let msg = server.arrival().await;
    assert_eq!(msg.get("payload"), Some(&variant!("connect")));
    let screen = msg.get("_client.socketId").cloned();
    assert!(screen.is_some());
    browser
        .send(json!({"at": "page", "query": {"lote": "7"}}))
        .await;
    let seen = server.two_arrivals().await;
    assert_eq!(seen[0]["payload"], "change");
    assert_eq!(
        (&seen[0]["tab"], &seen[0]["name"]),
        (&json!(0), &json!("Bombas"))
    );
    assert_eq!(seen[1]["topic"], "$pageview");
    assert_eq!(seen[1]["payload"]["page"]["name"], "Bombas");
    assert_eq!(seen[1]["payload"]["query"], json!({"lote": "7"}));
    browser
        .send(json!({"at": "page2", "query": {"a": [1]}}))
        .await;
    let mut seen = server.two_arrivals().await;
    seen.push(server.json().await);
    seen.sort_by_key(|msg| msg["topic"].to_string());
    assert_eq!(seen[0]["topic"], "$pageleave");
    assert_eq!(seen[0]["payload"]["page"]["id"], "page");
    assert_eq!(seen[1]["topic"], "$pageview");
    // La consulta no es de textos.
    assert_eq!(seen[1]["payload"]["query"], json!({}));
    assert_eq!(seen[2]["tab"], 2);
    // La misma tras un corte no cuenta, ni una que no existe.
    browser.send(json!({"at": "page2", "again": true})).await;
    browser.send(json!({"at": "nada"})).await;
    drop(browser);
    let msg = server.arrival().await;
    assert_eq!(msg.get("payload"), Some(&variant!("lost")));
    assert_eq!(msg.get("_client.socketId").cloned(), screen);
}

impl Server {
    async fn json(&mut self) -> Value {
        let msg = self.arrival().await;
        ferrored::Variant::Object(msg.as_object().clone()).to_json()
    }

    /// Dos mensajes, con el que lleva `topic` detrás: salen de nodos distintos.
    async fn two_arrivals(&mut self) -> Vec<Value> {
        let mut found = vec![self.json().await, self.json().await];
        found.sort_by_key(|msg| msg.get("topic").is_some());
        found
    }
}

#[tokio::test]
async fn invalid_controls_are_rejected() {
    let settings = HttpSettings::default();
    for (fields, expected) in [
        (json!({"ui": "nada"}), "no existe el ui-base"),
        (json!({"events": "clients"}), "no están soportados"),
        (
            json!({"inputMode": "actions", "actions": [{"action": "saltar", "targetType": "page", "target": "page"}]}),
            "no está soportada",
        ),
    ] {
        let error = try_start(&settings, &steered(fields)).err().unwrap();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
    }
}

#[tokio::test]
async fn widgets_inside_subflows_go_to_the_group_of_each_instance() {
    let mut inner = text("sub-text", json!({"z": "sub", "group": "${GRUPO}", "label": "${ETIQUETA}"}));
    inner["x"] = json!(1);
    inner["y"] = json!(1);
    let flow = panel(json!([
        {"id": "g2", "type": "ui-group", "name": "Patio", "page": "page", "width": "6", "height": "1", "order": 2,
         "showTitle": true, "className": "", "visible": "true", "disabled": "false", "groupType": "default"},
        {"id": "sub", "type": "subflow", "name": "Medida", "in": [{"wires": [{"id": "sub-text"}]}], "out": [],
         "env": [{"name": "GRUPO", "type": "ui-group", "value": "group", "ui": {"type": "conf-types"}},
                 {"name": "ETIQUETA", "type": "str", "value": "Nivel"}]},
        inner,
        {"id": "a", "type": "subflow:sub", "z": "tab", "wires": []},
        {"id": "b", "type": "subflow:sub", "z": "tab", "wires": [], "env": [
            {"name": "GRUPO", "type": "ui-group", "value": "g2"}, {"name": "ETIQUETA", "type": "str", "value": "Caudal"}]},
    ]));
    let server = start(flow, PanelSettings::default()).await;
    let mut browser = Browser::connect(server.addr).await;
    let layout = browser.next("layout").await;
    let groups = layout["layout"]["pages"][0]["groups"].as_array().unwrap();
    let widgets = |i: usize| -> Vec<(String, String)> {
        let list = groups[i]["widgets"].as_array().unwrap();
        list.iter()
            .map(|w| {
                let label = w["props"]["label"].as_str().unwrap_or_default();
                (w["id"].as_str().unwrap().to_string(), label.to_string())
            })
            .collect()
    };
    let named = |id: &str, label: &str| (id.to_string(), label.to_string());
    assert_eq!(widgets(0), [named("text", "Presión"), named("a-sub-text", "Nivel")]);
    assert_eq!(widgets(1), [named("b-sub-text", "Caudal")]);

    server.send("b", variant!("12")).await;
    browser.wait_value("b-sub-text", "12").await;

    // Si el grupo no existe, el error señala la instancia.
    let mut flow = panel(json!([inner_without_group(), {"id": "a", "type": "subflow:sub", "z": "tab", "wires": []}]));
    flow.as_array_mut().unwrap().push(json!({"id": "sub", "type": "subflow", "name": "Medida", "in": [], "out": []}));
    let error = try_start(&server.settings, &flow).err().unwrap();
    assert!(format!("{error:#}").contains("subflujo «Medida»"), "{error:#}");
}

/// Un widget de un subflujo con una variable que nadie define.
fn inner_without_group() -> Value {
    text("sub-text", json!({"z": "sub", "group": "${NO_EXISTE_FERRORED}"}))
}

#[tokio::test]
async fn a_led_has_the_color_of_its_value() {
    let states = json!([
        {"value": "marcha", "valueType": "str", "color": "green"},
        {"value": "2", "valueType": "num", "color": "blue"},
        {"value": true, "valueType": "bool", "color": "lime"},
        {"value": "{\"a\": 1, \"b\": [2]}", "valueType": "json", "color": "pink"},
        {"value": "[1, 2]", "valueType": "bin", "color": "red"},
        {"value": "true", "valueType": "str", "color": "gold"},
    ]);
    let flow = input("ui-led", json!({"states": states, "shape": "square"}));
    let mut server = start(flow.clone(), PanelSettings::default()).await;
    let props = server.described().await;
    assert_eq!(
        (&props["shape"], &props["glow"], &props["border"]),
        (&json!("square"), &json!(true), &json!(true))
    );
    assert_eq!(server.shown().await, Value::Null);
    for (payload, color) in [
        (variant!("marcha"), json!("green")),
        (variant!(2.0), json!("blue")),
        (variant!(true), json!("lime")),
        (variant!("true"), json!("gold")),
        (variant!({"b": [2.0], "a": 1}), json!("pink")),
        (ferrored::Variant::bytes(vec![1, 2]), json!("red")),
        (variant!([1, 2]), json!("red")),
        (variant!("2"), Value::Null),
        (variant!(null), Value::Null),
    ] {
        server.send("w", payload.clone()).await;
        // El mensaje sigue igual.
        assert_eq!(server.arrival().await.get("payload"), Some(&payload));
        assert_eq!(server.shown().await["color"], color, "{payload:?}");
    }
    // Sin payload no cambia.
    server.send("w", variant!(true)).await;
    server.message(json!({"enabled": false})).await;
    let shown = server.shown().await;
    assert_eq!(
        (&shown["value"], &shown["color"], &shown["enabled"]),
        (&json!(true), &json!("lime"), &json!(false))
    );

    // Cambiar los estados cambia el color de lo que ya había.
    let states = json!([{"value": true, "valueType": "bool", "color": "navy"}]);
    server
        .message(json!({"ui_update": {"states": states, "label": "Motor"}}))
        .await;
    let shown = server.shown().await;
    assert_eq!(shown["color"], "navy");
    assert_eq!(shown["props"]["label"], "Motor");
    let bad = json!([{"value": "x", "valueType": "num", "color": "red"}]);
    server.message(json!({"ui_update": {"states": bad}})).await;
    assert_eq!(server.shown().await["color"], "navy");
    server.redeploy(flow).await;
    assert_eq!(server.shown().await["color"], "navy");

    let long = "x".repeat(20_000);
    server.send("w", long.as_str().into()).await;
    server.arrival().await;
    let shown = server.shown().await;
    assert_eq!(shown["color"], Value::Null);
    assert!(shown["value"].as_str().unwrap().chars().count() < 10_010);
}

#[tokio::test]
async fn a_led_needs_fixed_values() {
    for (value, kind) in [("x", "num"), ("{", "json"), ("nivel", "flow"), ("a", "msg")] {
        let states = json!([{"value": value, "valueType": kind, "color": "red"}]);
        let flow = input("ui-led", json!({"states": states}));
        let settings = HttpSettings {
            listen: "127.0.0.1:0".parse().unwrap(),
            ..HttpSettings::default()
        };
        assert!(try_start(&settings, &flow).is_err(), "{kind}");
    }
    // Sin estados, los de serie.
    let mut server = start(input("ui-led", json!({})), PanelSettings::default()).await;
    server.feed(json!([false])).await;
    assert_eq!(server.shown().await["color"], "#FF0000");
}

/// Una template con este HTML.
fn template(format: &str) -> Value {
    input("ui-template", json!({"format": format, "passthru": true}))
}

#[tokio::test]
async fn a_template_shows_the_last_message() {
    let format = "<template><p v-if=\"msg.payload\">{{ msg.topic }}: {{ msg.payload }}</p>\n\
                  <p v-else>nada</p></template><style>p { color: red }</style>";
    let mut server = start(template(format), PanelSettings::default()).await;
    assert_eq!(server.described().await["css"], "p { color: red }\n");
    let tree = |text: &str| json!([{"tag": "p", "in": [text]}]);
    // Antes del primer mensaje ya se ve, como en Dashboard 2.
    assert_eq!(server.shown().await["tree"], tree("nada"));
    server.message(json!({"payload": "<b>5</b>", "topic": "a"})).await;
    assert_eq!(server.arrival().await.get("payload"), Some(&variant!("<b>5</b>")));
    assert_eq!(server.shown().await["tree"], tree("a: <b>5</b>"));
    // Un mensaje sin datos no borra lo que había; y el HTML no se cambia así.
    server
        .message(json!({"visible": false, "ui_update": {"format": "<h1>otra</h1>"}}))
        .await;
    server.arrival().await;
    let shown = server.shown().await;
    assert_eq!(shown["tree"], tree("a: <b>5</b>"));
    assert_eq!(shown["visible"], false);
    assert_eq!(shown["props"], Value::Null);
    // Al desplegar otra, se rellena con el mismo mensaje.
    server.redeploy(template("<i>{{ value.length }}</i>")).await;
    let shown = server.shown().await;
    assert_eq!(shown["tree"], json!([{"tag": "i", "in": ["8"]}]));
}

#[tokio::test]
async fn a_template_that_cannot_be_shown_does_not_stop_the_deploy() {
    let bad = "<script>export default {}</script><v-data-table :items='msg.x'/><p @click='send(1)'>{{ alert(1) }}a";
    let mut server = start(template(bad), PanelSettings::default()).await;
    let tree = server.shown().await["tree"].to_string();
    assert!(tree.contains("v-data-table") && tree.contains("\"a\""), "{tree}");
    for word in ["script", "click", "alert"] {
        assert!(!tree.contains(word), "{tree}");
    }
    server.message(json!({"payload": 1})).await;
    server.arrival().await;

    for scope in ["widget:page", "widget:ui", "page:style", "site:style"] {
        let fields = json!({"format": "<p>hola</p>", "templateScope": scope, "page": "page", "passthru": scope != "site:style"});
        server.redeploy(input("ui-template", fields)).await;
        server.message(json!({"payload": 1})).await;
        if scope == "site:style" {
            sleep(Duration::from_millis(100)).await;
            server.assert_no_arrivals();
        } else {
            server.arrival().await;
        }
        let mut browser = Browser::connect(server.addr).await;
        let layout = browser.next("layout").await["layout"].to_string();
        assert!(!layout.contains("ui-template"), "{scope}");
    }
}

/// Junta los trozos de una foto; contesta a los `acks` primeros.
async fn read_image(browser: &mut Browser, acks: usize) -> (Value, String) {
    let mut data = String::new();
    for n in 0.. {
        let message = browser.next("image").await;
        data.push_str(message["part"].as_str().unwrap());
        if n < acks {
            browser.send(json!({"got": 1})).await;
        }
        if message["end"] == true {
            return (message, data);
        }
    }
    unreachable!()
}

#[tokio::test]
async fn photos_arrive_in_parts_and_only_once() {
    let format = "<img :src=\"'data:image/jpeg;base64,' + msg.payload\"><p>{{ msg.n }}</p>";
    let mut server = start(template(format), PanelSettings::default()).await;
    let photo = |letter: &str| letter.repeat(1_000_000);
    let mut browser = Browser::connect(server.addr).await;
    browser.next("layout").await;
    server.message(json!({"payload": photo("A"), "n": 1})).await;
    let tree = browser.next("values").await["values"]["w"]["tree"].clone();
    let (last, data) = read_image(&mut browser, 100).await;
    assert_eq!(tree[0]["image"], last["image"]);
    assert_eq!(data, format!("data:image/jpeg;base64,{}", photo("A")));

    // La misma foto con otro dato: solo llega el dato.
    server.message(json!({"payload": photo("A"), "n": 2})).await;
    let again = browser.next("values").await["values"]["w"]["tree"].clone();
    assert_eq!(again[0], tree[0]);
    assert_eq!(again[1]["in"], json!(["2"]));
    server.message(json!({"payload": photo("B"), "n": 2})).await;
    let other = browser.next("values").await["values"]["w"]["tree"].clone();
    let (last, data) = read_image(&mut browser, 100).await;
    assert_ne!(last["image"], tree[0]["image"]);
    assert_eq!(other[0]["image"], last["image"]);
    assert!(data.ends_with("BBB"));

    // Una pantalla nueva recibe solo la última.
    let mut second = Browser::connect(server.addr).await;
    second.next("layout").await;
    let (_, data) = read_image(&mut second, 100).await;
    assert!(data.ends_with("BBB"));
    for _ in 0..3 {
        server.arrival().await;
    }
}

/// Una pantalla en una red lenta no contesta a los trozos: sigue recibiendo los
/// valores, y las demás no se enteran.
#[tokio::test]
async fn a_photo_does_not_hold_up_the_rest() {
    let nodes = json!([
        {"id": "w", "type": "ui-template", "z": "tab", "group": "group", "wires": [],
         "format": "<img :src=\"'data:image/png;base64,' + value\">"},
    ]);
    let server = start(panel(nodes), PanelSettings::default()).await;
    let mut slow = Browser::connect(server.addr).await;
    let mut fast = Browser::connect(server.addr).await;
    slow.next("layout").await;
    fast.next("layout").await;
    server.send("w", "C".repeat(5_000_000).as_str().into()).await;
    for _ in 0..4 {
        slow.next("image").await;
    }
    let (_, data) = read_image(&mut fast, 1000).await;
    assert_eq!(data.len(), 5_000_022);
    server.send("text", variant!("hola")).await;
    for browser in [&mut slow, &mut fast] {
        loop {
            let values = browser.next("values").await["values"].clone();
            if values["text"]["value"] == "hola" {
                break;
            }
        }
    }
    // Ni un trozo más hasta que conteste.
    sleep(Duration::from_millis(200)).await;
    slow.send(json!({"got": 1})).await;
    let part = slow.next("image").await;
    assert_eq!(part["end"], false);
}
