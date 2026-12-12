//! Nodos HTTP (`http in`, `http response` y `http request`) contra un
//! servidor real en 127.0.0.1. El servidor de las pruebas de `http request` es
//! el propio `http in` del flujo.
#![cfg(feature = "http")]

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use common::Arrivals;
use ferrored::nodes::http::{self, HttpSettings};
use ferrored::{Flow, Msg, Runtime, Variant, variant};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(5);

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn try_deploy_on(port: u16, flow: Value) -> anyhow::Result<(Runtime, Arrivals)> {
    let (mut registry, rx) = common::registry();
    let listen = SocketAddr::from(([127, 0, 0, 1], port));
    http::register(
        &mut registry,
        HttpSettings {
            listen,
            ..HttpSettings::default()
        },
    );
    let flow = Flow::from_json(&flow.to_string())?;
    Ok((Runtime::start(&flow, &registry)?, rx))
}

fn deploy_on(port: u16, flow: Value) -> (Runtime, Arrivals) {
    try_deploy_on(port, flow).unwrap()
}

async fn next(rx: &mut Arrivals) -> (String, Msg) {
    timeout(WAIT, rx.recv())
        .await
        .expect("no llegó ningún mensaje")
        .expect("canal cerrado")
}

/// Espera a que el servidor del flujo acepte conexiones.
async fn wait_listening(port: u16) {
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            return;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("el servidor HTTP no llegó a escuchar en el puerto {port}");
}

async fn client(port: u16) -> reqwest::Client {
    wait_listening(port).await;
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

fn url(port: u16, path: &str) -> String {
    format!("http://127.0.0.1:{port}{path}")
}

#[tokio::test]
async fn http_in_get_with_params_and_query() {
    let port = free_port();
    // Configuración tal como la exporta Node-RED 4.
    let (_rt, mut rx) = deploy_on(
        port,
        json!([
            {"id": "in", "type": "http in", "z": "t", "name": "", "url": "/usuario/:id", "method": "get",
             "upload": false, "swaggerDoc": "", "x": 100, "y": 100, "wires": [["out", "res"]]},
            {"id": "res", "type": "http response", "z": "t", "name": "", "statusCode": "", "headers": {},
             "x": 300, "y": 100, "wires": []},
            {"id": "out", "type": "sink", "wires": []}
        ]),
    );

    let http = client(port).await;
    let response = timeout(
        WAIT,
        http.get(url(port, "/usuario/a%20b?x=1&y=dos&x=3"))
            .header("Cookie", "sesion=abc")
            .send(),
    )
    .await
    .unwrap()
    .unwrap();

    let (_, msg) = next(&mut rx).await;
    assert_eq!(
        msg.get("payload"),
        Some(&variant!({"x": ["1", "3"], "y": "dos"}))
    );
    assert_eq!(msg.get("req.params"), Some(&variant!({"id": "a b"})));
    assert_eq!(msg.get("req.method"), Some(&variant!("GET")));
    assert_eq!(msg.get("req.path"), Some(&variant!("/usuario/a%20b")));
    assert_eq!(msg.get("req.cookies"), Some(&variant!({"sesion": "abc"})));
    assert_eq!(msg.get("req.headers.cookie"), Some(&variant!("sesion=abc")));
    assert_eq!(msg.get("req.ip"), Some(&variant!("127.0.0.1")));
    assert!(msg.get("res._res").is_some_and(Variant::is_string));

    // La consulta vuelve como JSON, porque es un objeto.
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.headers()["content-type"],
        "application/json; charset=utf-8"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap(),
        json!({"x": ["1", "3"], "y": "dos"})
    );
}

#[tokio::test]
async fn http_in_post_json_and_response_with_status_and_headers() {
    let port = free_port();
    let (_rt, mut rx) = deploy_on(
        port,
        json!([
            {"id": "in", "type": "http in", "url": "datos", "method": "post", "upload": "false", "wires": [["out", "f"]]},
            {"id": "f", "type": "change", "rules": [
                {"t": "set", "p": "payload", "pt": "msg", "to": "creado", "tot": "str"},
                {"t": "set", "p": "headers", "pt": "msg", "to": "{\"X-Desde-Msg\":\"1\",\"x-fija\":\"msg\"}", "tot": "json"},
                {"t": "set", "p": "cookies", "pt": "msg", "to": "{\"c\":{\"value\":\"v 1\",\"httpOnly\":true}}", "tot": "json"}
             ], "wires": [["res"]]},
            {"id": "res", "type": "http response", "statusCode": "201", "headers": {"x-fija": "nodo"}, "wires": []},
            {"id": "out", "type": "sink", "wires": []}
        ]),
    );

    let http = client(port).await;
    let response = timeout(
        WAIT,
        http.post(url(port, "/datos/"))
            .header("content-type", "application/json")
            .body(r#"{"a": 1, "b": [true]}"#)
            .send(),
    )
    .await
    .unwrap()
    .unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!({"a": 1, "b": [true]})));
    assert_eq!(msg.get("req.body"), Some(&variant!({"a": 1, "b": [true]})));

    assert_eq!(response.status(), 201);
    let headers = response.headers();
    assert_eq!(headers["x-fija"], "nodo");
    assert_eq!(headers["x-desde-msg"], "1");
    assert_eq!(headers["content-type"], "text/html; charset=utf-8");
    assert_eq!(headers["set-cookie"], "c=v%201; Path=/; HttpOnly");
    assert_eq!(response.text().await.unwrap(), "creado");
}

#[tokio::test]
async fn http_in_forms_text_and_status_from_msg() {
    let port = free_port();
    let (_rt, mut rx) = deploy_on(
        port,
        json!([
            {"id": "in", "type": "http in", "url": "/x", "method": "put", "wires": [["out", "f"]]},
            {"id": "f", "type": "change", "rules": [
                {"t": "set", "p": "statusCode", "pt": "msg", "to": "418", "tot": "str"}
             ], "wires": [["res"]]},
            {"id": "res", "type": "http response", "wires": []},
            {"id": "out", "type": "sink", "wires": []}
        ]),
    );
    let http = client(port).await;

    let response = http
        .put(url(port, "/x"))
        .header("content-type", "application/x-www-form-urlencoded")
        .body("a=1&b=x+y")
        .send()
        .await
        .unwrap();
    assert_eq!(
        next(&mut rx).await.1.get("payload"),
        Some(&variant!({"a": "1", "b": "x y"}))
    );
    assert_eq!(response.status(), 418);

    http.put(url(port, "/x"))
        .header("content-type", "text/plain")
        .body("hola")
        .send()
        .await
        .unwrap();
    assert_eq!(
        next(&mut rx).await.1.get("payload"),
        Some(&variant!("hola"))
    );
}

#[tokio::test]
async fn http_in_bytes_round_trip() {
    let port = free_port();
    let (_rt, mut rx) = deploy_on(
        port,
        json!([
            {"id": "in", "type": "http in", "url": "/bin", "method": "post", "wires": [["out", "res"]]},
            {"id": "res", "type": "http response", "statusCode": "", "wires": []},
            {"id": "out", "type": "sink", "wires": []}
        ]),
    );
    let data: Vec<u8> = (0..=255).collect();
    let http = client(port).await;
    let response = http
        .post(url(port, "/bin"))
        .header("content-type", "application/octet-stream")
        .body(data.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(
        next(&mut rx).await.1.get("payload"),
        Some(&Variant::bytes(data.clone()))
    );
    assert_eq!(
        response.headers()["content-type"],
        "application/octet-stream"
    );
    assert_eq!(response.bytes().await.unwrap().to_vec(), data);
}

#[tokio::test]
async fn unknown_routes_get_404() {
    let port = free_port();
    let (_rt, _rx) = deploy_on(
        port,
        json!([
            {"id": "in", "type": "http in", "url": "/si", "method": "get", "wires": [["res"]]},
            {"id": "res", "type": "http response", "wires": []}
        ]),
    );
    let http = client(port).await;
    let response = http.get(url(port, "/no")).send().await.unwrap();
    assert_eq!(response.status(), 404);
    assert_eq!(response.text().await.unwrap(), "Cannot GET /no");
    // Una ruta GET no atiende un POST.
    assert_eq!(
        http.post(url(port, "/si")).send().await.unwrap().status(),
        404
    );
}

#[tokio::test]
async fn http_request_against_http_in() {
    let port = free_port();
    // Configuración de http request tal como la exporta Node-RED 4.
    let (rt, mut rx) = deploy_on(
        port,
        json!([
            {"id": "in", "type": "http in", "url": "/eco/:id", "method": "post", "wires": [["f"]]},
            {"id": "f", "type": "change", "rules": [
                {"t": "set", "p": "payload", "pt": "msg", "to": "{\"id\":\"\",\"body\":null,\"auth\":\"\"}", "tot": "json"},
                {"t": "set", "p": "payload.id", "pt": "msg", "to": "req.params.id", "tot": "msg"},
                {"t": "set", "p": "payload.body", "pt": "msg", "to": "req.body", "tot": "msg"},
                {"t": "set", "p": "payload.auth", "pt": "msg", "to": "req.headers.x-token", "tot": "msg"}
             ], "wires": [["res"]]},
            {"id": "res", "type": "http response", "statusCode": "", "headers": {}, "wires": []},
            {"id": "req", "type": "http request", "name": "", "method": "POST", "ret": "obj", "paytoqs": "ignore",
             "url": format!("127.0.0.1:{port}/eco/{{{{{{id}}}}}}"), "tls": "", "persist": false, "proxy": "",
             "insecureHTTPParser": false, "authType": "", "senderr": false,
             "headers": [{"keyType": "other", "keyValue": "X-Token", "valueType": "msg", "valueValue": "token"}],
             "wires": [["out"]]},
            {"id": "out", "type": "sink", "wires": []}
        ]),
    );
    wait_listening(port).await;

    let mut msg = Msg::with_payload(variant!({"n": 5}));
    msg.set("id", "a1").unwrap();
    msg.set("token", "secreto").unwrap();
    rt.send("req", msg).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("statusCode"), Some(&variant!(200)));
    assert_eq!(
        msg.get("payload"),
        Some(&variant!({"id": "a1", "body": {"n": 5}, "auth": "secreto"}))
    );
    assert_eq!(
        msg.get("headers.content-type"),
        Some(&variant!("application/json; charset=utf-8"))
    );
    assert!(msg.get("headers.x-node-red-request-node").is_some());
    assert_eq!(
        msg.get("responseUrl"),
        Some(&variant!(format!("http://127.0.0.1:{port}/eco/a1")))
    );
    assert_eq!(msg.get("redirectList"), Some(&variant!([])));
}

#[tokio::test]
async fn http_request_text_binary_query_and_method_from_msg() {
    let port = free_port();
    let (rt, mut rx) = deploy_on(
        port,
        json!([
            {"id": "g", "type": "http in", "url": "/q", "method": "get", "wires": [["res"]]},
            {"id": "b", "type": "http in", "url": "/b", "method": "delete", "wires": [["bin"]]},
            {"id": "bin", "type": "change", "rules": [
                {"t": "set", "p": "payload", "pt": "msg", "to": "[0,1,255]", "tot": "bin"}
             ], "wires": [["res"]]},
            {"id": "res", "type": "http response", "wires": []},
            {"id": "txt", "type": "http request", "method": "GET", "ret": "txt", "paytoqs": "query",
             "url": format!("http://127.0.0.1:{port}/q?a=0"), "wires": [["out"]]},
            {"id": "raw", "type": "http request", "method": "use", "ret": "bin", "paytoqs": false, "url": "", "wires": [["out"]]},
            {"id": "out", "type": "sink", "wires": []}
        ]),
    );
    wait_listening(port).await;

    rt.send(
        "txt",
        Msg::with_payload(variant!({"b": "x y", "c": [1, 2]})),
    )
    .await
    .unwrap();
    let (_, msg) = next(&mut rx).await;
    // La respuesta es la propia consulta, en JSON, pero se pide como texto.
    let text = msg.get("payload").and_then(Variant::as_str).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        json!({"a": "0", "b": "x y", "c": ["1", "2"]})
    );

    let mut msg = Msg::new();
    msg.set("url", format!("http://127.0.0.1:{port}/b"))
        .unwrap();
    msg.set("method", "delete").unwrap();
    rt.send("raw", msg).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&Variant::bytes(vec![0u8, 1, 255])));
}

#[tokio::test]
async fn http_request_follows_redirects() {
    let port = free_port();
    let (rt, mut rx) = deploy_on(
        port,
        json!([
            {"id": "a", "type": "http in", "url": "/viejo", "method": "get", "wires": [["redir"]]},
            {"id": "redir", "type": "http response", "statusCode": 302, "headers": {"location": "/nuevo"}, "wires": []},
            {"id": "n", "type": "http in", "url": "/nuevo", "method": "get", "wires": [["ok"]]},
            {"id": "ok", "type": "change", "rules": [
                {"t": "set", "p": "payload", "pt": "msg", "to": "aquí", "tot": "str"}
             ], "wires": [["res"]]},
            {"id": "res", "type": "http response", "wires": []},
            {"id": "req", "type": "http request", "method": "GET", "ret": "txt",
             "url": format!("http://127.0.0.1:{port}/viejo"), "wires": [["out"]]},
            {"id": "out", "type": "sink", "wires": []}
        ]),
    );
    wait_listening(port).await;

    rt.send("req", Msg::new()).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!("aquí")));
    assert_eq!(
        msg.get("responseUrl"),
        Some(&variant!(format!("http://127.0.0.1:{port}/nuevo")))
    );
    assert_eq!(
        msg.get("redirectList[0].location"),
        Some(&variant!(format!("http://127.0.0.1:{port}/nuevo")))
    );

    // Con `msg.followRedirects = false` llega la redirección tal cual.
    let mut msg = Msg::new();
    msg.set("followRedirects", false).unwrap();
    rt.send("req", msg).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("statusCode"), Some(&variant!(302)));
    assert_eq!(msg.get("headers.location"), Some(&variant!("/nuevo")));
}

#[tokio::test]
async fn http_request_connection_error_reaches_catch_and_output() {
    let port = free_port();
    let (rt, mut rx) = deploy_on(
        port,
        json!([
            {"id": "req", "type": "http request", "method": "GET", "ret": "txt",
             "url": format!("http://127.0.0.1:{port}/nada"), "wires": [["out"]]},
            {"id": "c", "type": "catch", "scope": ["req"], "wires": [["caught"]]},
            {"id": "out", "type": "sink", "wires": []},
            {"id": "caught", "type": "sink", "wires": []}
        ]),
    );
    rt.send("req", Msg::with_payload("hola")).await.unwrap();
    let mut seen = Vec::new();
    for _ in 0..2 {
        seen.push(next(&mut rx).await);
    }
    seen.sort_by(|a, b| a.0.cmp(&b.0));
    let (_, caught) = &seen[0];
    let (_, out) = &seen[1];
    assert_eq!(caught.get("error.source.id"), Some(&variant!("req")));
    assert_eq!(out.get("statusCode"), Some(&variant!("ECONNREFUSED")));
    assert!(
        out.get("payload")
            .and_then(Variant::as_str)
            .unwrap()
            .ends_with(&format!(": http://127.0.0.1:{port}/nada"))
    );
}

#[tokio::test]
async fn http_request_senderr_sends_non_2xx_to_catch() {
    let port = free_port();
    let (rt, mut rx) = deploy_on(
        port,
        json!([
            {"id": "in", "type": "http in", "url": "/mal", "method": "get", "wires": [["res"]]},
            {"id": "res", "type": "http response", "statusCode": "500", "wires": []},
            {"id": "req", "type": "http request", "method": "GET", "ret": "txt", "senderr": "true",
             "url": format!("http://127.0.0.1:{port}/mal"), "wires": [["out"]]},
            {"id": "c", "type": "catch", "scope": ["req"], "wires": [["caught"]]},
            {"id": "out", "type": "sink", "wires": []},
            {"id": "caught", "type": "sink", "wires": []}
        ]),
    );
    wait_listening(port).await;
    rt.send("req", Msg::new()).await.unwrap();
    let (id, msg) = next(&mut rx).await;
    assert_eq!(id, "caught");
    assert_eq!(msg.get("statusCode"), Some(&variant!(500)));
    let extra = timeout(Duration::from_millis(300), rx.recv()).await;
    assert!(extra.is_err(), "llegó un mensaje inesperado: {extra:?}");
}

#[tokio::test]
async fn http_response_without_res_is_ignored_and_late_reply_fails() {
    let port = free_port();
    let (rt, mut rx) = deploy_on(
        port,
        json!([
            {"id": "res", "type": "http response", "wires": []},
            {"id": "c", "type": "catch", "scope": ["res"], "wires": [["caught"]]},
            {"id": "caught", "type": "sink", "wires": []}
        ]),
    );
    // Sin `msg.res` solo avisa en el log.
    rt.send("res", Msg::with_payload("x")).await.unwrap();
    // Con un `msg.res` que ya no espera, es un error.
    let mut msg = Msg::with_payload("x");
    msg.set("res._res", "no-existe").unwrap();
    rt.send("res", msg).await.unwrap();
    let (id, msg) = next(&mut rx).await;
    assert_eq!(id, "caught");
    assert_eq!(msg.get("res._res"), Some(&variant!("no-existe")));
}

#[tokio::test]
async fn invalid_or_unsupported_config_fails_to_deploy() {
    let bad = [
        json!({"id": "n", "type": "http in", "url": "/a", "method": "connect", "wires": []}),
        json!({"id": "n", "type": "http in", "url": "/a", "method": "post", "upload": true, "wires": []}),
        json!({"id": "n", "type": "http in", "url": "/a/(b|c)", "method": "get", "wires": []}),
        json!({"id": "n", "type": "http in", "url": "", "method": "get", "wires": []}),
        json!({"id": "n", "type": "http response", "statusCode": "abc", "wires": []}),
        json!({"id": "n", "type": "http response", "statusCode": "99", "wires": []}),
        json!({"id": "n", "type": "http request", "method": "GET", "authType": "basic", "wires": []}),
        json!({"id": "n", "type": "http request", "method": "GET", "tls": "t1", "wires": []}),
        json!({"id": "n", "type": "http request", "method": "GET", "proxy": "p1", "wires": []}),
        json!({"id": "n", "type": "http request", "method": "GET", "ret": "xml", "wires": []}),
        json!({"id": "n", "type": "http request", "method": "TRACE", "wires": []}),
    ];
    for node in bad {
        let result = try_deploy_on(free_port(), json!([node.clone()]));
        assert!(result.is_err(), "debería fallar al desplegar: {node}");
    }
}

#[tokio::test]
async fn http_request_without_url_reaches_catch() {
    let (rt, mut rx) = deploy_on(
        free_port(),
        json!([
            {"id": "req", "type": "http request", "method": "GET", "url": "", "wires": [["out"]]},
            {"id": "c", "type": "catch", "scope": ["req"], "wires": [["caught"]]},
            {"id": "out", "type": "sink", "wires": []},
            {"id": "caught", "type": "sink", "wires": []}
        ]),
    );
    rt.send("req", Msg::new()).await.unwrap();
    let (id, msg) = next(&mut rx).await;
    assert_eq!(id, "caught");
    assert!(
        msg.get("error.message")
            .and_then(Variant::as_str)
            .unwrap()
            .contains("URL")
    );
}

#[cfg(not(feature = "https"))]
#[tokio::test]
async fn https_needs_the_feature() {
    let (rt, mut rx) = deploy_on(
        free_port(),
        json!([
            {"id": "req", "type": "http request", "method": "GET", "url": "https://127.0.0.1:1/", "wires": [[]]},
            {"id": "c", "type": "catch", "scope": ["req"], "wires": [["caught"]]},
            {"id": "caught", "type": "sink", "wires": []}
        ]),
    );
    rt.send("req", Msg::new()).await.unwrap();
    let (_, msg) = next(&mut rx).await;
    assert!(
        msg.get("error.message")
            .and_then(Variant::as_str)
            .unwrap()
            .contains("https")
    );
}
