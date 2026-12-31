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
    let port = common::free_port();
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
    let port = common::free_port();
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
    let port = common::free_port();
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
    let port = common::free_port();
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
    let port = common::free_port();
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
    let port = common::free_port();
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
    let port = common::free_port();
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
    let port = common::free_port();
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
    let port = common::free_port();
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
    // Al catch va el mensaje como llegó, sin el payload ni el código del error.
    assert_eq!(caught.get("payload"), Some(&variant!("hola")));
    assert_eq!(caught.get("statusCode"), None);
}

#[tokio::test]
async fn http_request_senderr_sends_failures_only_to_catch() {
    let closed = common::free_port();
    // Un servidor que acepta y no contesta nunca.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let silent_port = silent.local_addr().unwrap().port();
    let (rt, mut rx) = deploy_on(
        common::free_port(),
        json!([
            {"id": "req", "type": "http request", "method": "POST", "ret": "txt", "senderr": true,
             "url": "", "wires": [["out"]]},
            {"id": "c", "type": "catch", "scope": ["req"], "wires": [["caught"]]},
            {"id": "out", "type": "sink", "wires": []},
            {"id": "caught", "type": "sink", "wires": []}
        ]),
    );
    for port in [closed, silent_port] {
        let mut msg = Msg::with_payload("foto");
        msg.set("url", format!("http://127.0.0.1:{port}/")).unwrap();
        msg.set("requestTimeout", 200).unwrap();
        rt.send("req", msg).await.unwrap();
        let (id, msg) = next(&mut rx).await;
        assert_eq!(id, "caught");
        assert_eq!(msg.get("payload"), Some(&variant!("foto")));
        assert_eq!(msg.get("statusCode"), None);
        assert_eq!(msg.get("error.source.id"), Some(&variant!("req")));
    }
    let extra = timeout(Duration::from_millis(300), rx.recv()).await;
    assert!(extra.is_err(), "llegó un mensaje inesperado: {extra:?}");
}

/// En Node-RED (`throwHttpErrors = false`) un 4xx o un 5xx es una respuesta
/// más: sale por la salida y no pasa por el `catch`, con `senderr` o sin él.
#[tokio::test]
async fn http_request_non_2xx_is_a_normal_response() {
    let port = common::free_port();
    let (rt, mut rx) = deploy_on(
        port,
        json!([
            {"id": "in", "type": "http in", "url": "/mal", "method": "post", "wires": [["estado"]]},
            {"id": "res", "type": "http response", "statusCode": "", "headers": {"x-motivo": "prueba"}, "wires": []},
            {"id": "con", "type": "http request", "method": "POST", "ret": "txt", "senderr": "true",
             "url": format!("http://127.0.0.1:{port}/mal"), "wires": [["out"]]},
            {"id": "sin", "type": "http request", "method": "POST", "ret": "txt", "senderr": false,
             "url": format!("http://127.0.0.1:{port}/mal"), "wires": [["out"]]},
            {"id": "estado", "type": "change", "rules": [
                {"t": "set", "p": "statusCode", "pt": "msg", "to": "payload.estado", "tot": "msg"}], "wires": [["res"]]},
            {"id": "c", "type": "catch", "scope": ["con", "sin"], "wires": [["caught"]]},
            {"id": "out", "type": "sink", "wires": []},
            {"id": "caught", "type": "sink", "wires": []}
        ]),
    );
    wait_listening(port).await;
    for node in ["con", "sin"] {
        for status in [400, 401, 429, 500] {
            rt.send(node, Msg::with_payload(variant!({"estado": status})))
                .await
                .unwrap();
            let (id, msg) = next(&mut rx).await;
            assert_eq!(id, "out");
            assert_eq!(msg.get("statusCode"), Some(&variant!(status)));
            assert_eq!(msg.get("headers.x-motivo"), Some(&variant!("prueba")));
            assert!(msg.get("payload").and_then(Variant::as_str).unwrap().contains("estado"));
            assert_eq!(msg.get("error"), None);
        }
    }
    let extra = timeout(Duration::from_millis(300), rx.recv()).await;
    assert!(extra.is_err(), "llegó un mensaje inesperado: {extra:?}");
}

#[tokio::test]
async fn http_response_without_res_is_ignored_and_late_reply_fails() {
    let port = common::free_port();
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
        let result = try_deploy_on(common::free_port(), json!([node.clone()]));
        assert!(result.is_err(), "debería fallar al desplegar: {node}");
    }
}

#[tokio::test]
async fn http_request_without_url_reaches_catch() {
    let (rt, mut rx) = deploy_on(
        common::free_port(),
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
        common::free_port(),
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

/// Sin las features `https` y `tls`, un `http request` con `tls-config`
/// falla al desplegar con un error que dice qué features faltan.
#[cfg(not(all(feature = "https", feature = "tls")))]
#[tokio::test]
async fn tls_config_needs_the_features() {
    let error = try_deploy_on(
        common::free_port(),
        json!([
            {"id": "tls", "type": "tls-config", "name": "", "cert": "", "key": "", "ca": "", "certname": "",
             "keyname": "", "caname": "", "servername": "", "verifyservercert": true, "alpnprotocol": ""},
            {"id": "req", "type": "http request", "method": "GET", "url": "https://127.0.0.1:1/", "tls": "tls",
             "wires": [[]]}
        ]),
    )
    .err()
    .expect("debería fallar al desplegar");
    let text = format!("{error:#}");
    assert!(text.contains("https") && text.contains("tls"), "{text}");
}

/// `http request` con un `tls-config` (features `https` y `tls`): el
/// servidor es el `http in` del flujo detrás de un terminador TLS con un
/// certificado autofirmado que genera cada test. Comportamiento de
/// `21-httprequest.js` y `05-tls.js` del núcleo de Node-RED 4.x.
#[cfg(all(feature = "https", feature = "tls"))]
mod tls {
    use super::common;
    use std::sync::Arc;

    use rustls::RootCertStore;
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use rustls::server::WebPkiClientVerifier;
    use serde_json::{Value, json};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_rustls::TlsAcceptor;

    use super::{next, try_deploy_on, wait_listening};
    use ferrored::{Msg, Runtime, Variant, variant};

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

    /// Un aceptador TLS con la identidad dada que, si hay `client_ca`, exige
    /// a los clientes un certificado firmado por ella.
    fn acceptor(id: &Identity, client_ca: Option<&str>) -> TlsAcceptor {
        let builder = rustls::ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap();
        let builder = match client_ca {
            Some(ca) => {
                let mut roots = RootCertStore::empty();
                for cert in CertificateDer::pem_slice_iter(ca.as_bytes()) {
                    roots.add(cert.unwrap()).unwrap();
                }
                builder.with_client_cert_verifier(
                    WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider())
                        .build()
                        .unwrap(),
                )
            }
            None => builder.with_no_client_auth(),
        };
        let certs = CertificateDer::pem_slice_iter(id.cert.as_bytes())
            .map(Result::unwrap)
            .collect();
        let key = PrivateKeyDer::from_pem_slice(id.key.as_bytes()).unwrap();
        TlsAcceptor::from(Arc::new(builder.with_single_cert(certs, key).unwrap()))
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

    /// Despliega un servidor de eco (`http in` → `http response`) y un
    /// `http request` con el `tls-config` dado hacia `url`, con un `catch`.
    /// Devuelve también el puerto del servidor en claro.
    fn deploy_with(tls: Value, request: Value) -> anyhow::Result<(Runtime, super::Arrivals, u16)> {
        let port = common::free_port();
        let mut req = json!({
            "id": "req", "type": "http request", "name": "", "method": "POST", "ret": "bin",
            "paytoqs": "ignore", "url": "", "tls": "tls", "persist": false, "proxy": "",
            "insecureHTTPParser": false, "authType": "", "senderr": false, "headers": [],
            "wires": [["out"]]
        });
        req.as_object_mut()
            .unwrap()
            .extend(request.as_object().unwrap().clone());
        let (rt, rx) = try_deploy_on(
            port,
            json!([
                {"id": "in", "type": "http in", "url": "/eco", "method": "post", "wires": [["res"]]},
                {"id": "res", "type": "http response", "statusCode": "", "headers": {}, "wires": []},
                tls,
                req,
                {"id": "c", "type": "catch", "scope": ["req"], "wires": [["caught"]]},
                {"id": "out", "type": "sink", "wires": []},
                {"id": "caught", "type": "sink", "wires": []}
            ]),
        )?;
        Ok((rt, rx, port))
    }

    /// Un mensaje con bytes que no son UTF-8.
    fn binary_msg() -> Msg {
        let mut msg = Msg::with_payload(Variant::bytes(vec![0u8, 159, 255, 10]));
        msg.set(
            "headers",
            variant!({"content-type": "application/octet-stream"}),
        )
        .unwrap();
        msg
    }

    #[tokio::test]
    async fn ca_and_servername_from_tls_config() {
        let server = identity();
        // El certificado es para «localhost» y se conecta a 127.0.0.1: hace
        // falta `servername`. Los booleanos llegan como cadenas.
        let (rt, mut rx, port) = deploy_with(
            tls_node(
                json!({"caname": "ca.pem", "servername": "localhost", "verifyservercert": "true",
                            "credentials": {"cadata": server.cert}}),
            ),
            json!({}),
        )
        .unwrap();
        wait_listening(port).await;
        let tls_port = tls_terminator(acceptor(&server, None), port).await;
        // Sin esquema, con tls-config la URL es https, como en Node-RED.
        let mut msg = binary_msg();
        msg.set("url", format!("127.0.0.1:{tls_port}/eco")).unwrap();
        rt.send("req", msg).await.unwrap();
        let (id, msg) = next(&mut rx).await;
        assert_eq!(id, "out");
        assert_eq!(msg.get("statusCode"), Some(&variant!(200)));
        assert_eq!(
            msg.get("payload"),
            Some(&Variant::bytes(vec![0u8, 159, 255, 10]))
        );
        assert_eq!(
            msg.get("responseUrl"),
            Some(&variant!(format!("https://127.0.0.1:{tls_port}/eco")))
        );
    }

    #[tokio::test]
    async fn ca_and_client_certificate_from_files() {
        let server = identity();
        let client = identity();
        let dir = std::env::temp_dir().join(format!(
            "ferrored-http-tls-{}-{}",
            std::process::id(),
            common::free_port()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = |name: &str, data: &str| {
            let path = dir.join(name);
            std::fs::write(&path, data).unwrap();
            path.to_string_lossy().into_owned()
        };
        let (rt, mut rx, port) = deploy_with(
            tls_node(json!({"cert": path("cliente.pem", &client.cert), "key": path("cliente.key", &client.key),
                            "ca": path("ca.pem", &server.cert), "servername": "localhost"})),
            json!({}),
        )
        .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        wait_listening(port).await;
        // El servidor solo acepta clientes con el certificado de `client`.
        let tls_port = tls_terminator(acceptor(&server, Some(&client.cert)), port).await;
        let mut msg = binary_msg();
        msg.set("url", format!("https://127.0.0.1:{tls_port}/eco"))
            .unwrap();
        rt.send("req", msg).await.unwrap();
        let (id, msg) = next(&mut rx).await;
        assert_eq!(id, "out");
        assert_eq!(
            msg.get("payload"),
            Some(&Variant::bytes(vec![0u8, 159, 255, 10]))
        );
    }

    #[tokio::test]
    async fn untrusted_server_reaches_catch_even_with_reject_unauthorized_false() {
        let server = identity();
        let other = identity();
        let (rt, mut rx, port) = deploy_with(
            tls_node(json!({"servername": "localhost", "credentials": {"cadata": other.cert}})),
            json!({}),
        )
        .unwrap();
        wait_listening(port).await;
        let tls_port = tls_terminator(acceptor(&server, None), port).await;
        // Con tls-config, Node-RED no mira `msg.rejectUnauthorized`.
        let mut msg = binary_msg();
        msg.set("url", format!("https://127.0.0.1:{tls_port}/eco"))
            .unwrap();
        msg.set("rejectUnauthorized", false).unwrap();
        rt.send("req", msg).await.unwrap();
        let mut seen = [next(&mut rx).await, next(&mut rx).await];
        seen.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(seen[0].0, "caught");
        assert_eq!(seen[0].1.get("error.source.id"), Some(&variant!("req")));
        assert_eq!(seen[1].0, "out");
        let payload = seen[1].1.get("payload").and_then(Variant::as_str).unwrap();
        assert!(
            payload.contains("certificate")
                && payload.ends_with(&format!(": https://127.0.0.1:{tls_port}/eco")),
            "{payload}"
        );
    }

    #[tokio::test]
    async fn verifyservercert_off_accepts_any_certificate() {
        let server = identity();
        let (rt, mut rx, port) = deploy_with(
            tls_node(json!({"verifyservercert": "false"})),
            json!({"ret": "txt"}),
        )
        .unwrap();
        wait_listening(port).await;
        let tls_port = tls_terminator(acceptor(&server, None), port).await;
        let mut msg = Msg::with_payload("hola");
        msg.set("url", format!("https://127.0.0.1:{tls_port}/eco"))
            .unwrap();
        rt.send("req", msg).await.unwrap();
        let (id, msg) = next(&mut rx).await;
        assert_eq!(id, "out");
        assert_eq!(msg.get("payload"), Some(&variant!("hola")));
    }

    #[tokio::test]
    async fn invalid_tls_configurations_fail_at_deploy() {
        let cases = [
            // El id no existe.
            (json!({"id": "otro", "type": "tls-config"}), json!({})),
            // No es un tls-config.
            (
                json!({"id": "tls", "type": "mqtt-broker", "broker": "localhost"}),
                json!({}),
            ),
            // Certificado sin clave.
            (
                tls_node(json!({"credentials": {"certdata": identity().cert}})),
                json!({}),
            ),
            // CA que no es PEM.
            (
                tls_node(json!({"credentials": {"cadata": "no es un certificado"}})),
                json!({}),
            ),
            // PFX, todavía no soportado.
            (tls_node(json!({"certType": "pfx"})), json!({})),
        ];
        for (tls, request) in cases {
            let result = deploy_with(tls.clone(), request);
            assert!(result.is_err(), "debería fallar al desplegar: {tls}");
        }
    }
}

/// Un servidor que contesta 201 a todo y entrega cada petición entera:
/// cabeceras (en minúsculas) y cuerpo. El `http in` no admite `multipart`.
async fn raw_server() -> (u16, tokio::sync::mpsc::UnboundedReceiver<(String, Vec<u8>)>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut data = Vec::new();
            let head = loop {
                assert_ne!(tcp.read_buf(&mut data).await.unwrap(), 0);
                if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let headers = String::from_utf8(data[..head].to_vec()).unwrap();
            let length: usize = headers
                .lines()
                .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:")?.trim().parse().ok())
                .expect("falta content-length");
            while data.len() < head + length {
                assert_ne!(tcp.read_buf(&mut data).await.unwrap(), 0);
            }
            tcp.write_all(b"HTTP/1.1 201 Created\r\nconnection: close\r\ncontent-length: 2\r\n\r\nok")
                .await
                .unwrap();
            let _ = tx.send((headers, data.split_off(head)));
        }
    });
    (port, rx)
}

#[tokio::test]
async fn http_request_sends_multipart_forms() {
    let (port, mut seen) = raw_server().await;
    let (rt, mut rx) = deploy_on(
        common::free_port(),
        json!([
            {"id": "req", "type": "http request", "method": "POST", "ret": "txt",
             "url": format!("http://127.0.0.1:{port}/fotos"), "wires": [["out"]],
             "headers": [{"keyType": "Content-Type", "keyValue": "", "valueType": "other", "valueValue": "multipart/form-data"}]},
            {"id": "msg", "type": "http request", "method": "PUT", "ret": "txt",
             "url": format!("http://127.0.0.1:{port}/fotos"), "wires": [["out"]]},
            {"id": "c", "type": "catch", "scope": null, "wires": [["caught"]]},
            {"id": "out", "type": "sink", "wires": []},
            {"id": "caught", "type": "sink", "wires": []}
        ]),
    );
    // Dos «fotos» de 4 MB con todos los bytes posibles, saltos de línea incluidos.
    let photo: Vec<u8> = (0..4 * 1024 * 1024u32).map(|i| (i % 251 + i / 65536) as u8).collect();
    let field = |filename: &str| {
        let mut field = variant!({"options": {"filename": filename, "contentType": "image/jpeg"}});
        let bytes = Variant::bytes(photo.clone());
        field.as_object_mut().unwrap().insert("value".into(), bytes);
        field
    };
    let mut payload = variant!({"nota": "añil", "vacio": null});
    let fields = payload.as_object_mut().unwrap();
    fields.insert("izquierda".into(), field("a\"b\r\nX-Mala: 1.jpg"));
    fields.insert("derecha".into(), field("cámara 2.jpg"));

    for (node, content_type) in [("req", "text/plain"), ("msg", "Multipart/Form-Data")] {
        let mut msg = Msg::with_payload(payload.clone());
        let mut headers = variant!({"content-type": content_type, "X-Api-Key": "clave"});
        if node == "msg" {
            // Un tamaño que venía de otro cuerpo no cuenta.
            headers.as_object_mut().unwrap().insert("content-length".into(), variant!(3));
        }
        msg.set("headers", headers).unwrap();
        msg.set("followRedirects", false).unwrap();
        msg.set("requestTimeout", 5000).unwrap();
        rt.send(node, msg).await.unwrap();
        let (id, reply) = next(&mut rx).await;
        assert_eq!((id.as_str(), reply.get("statusCode")), ("out", Some(&variant!(201))));

        let (headers, body) = seen.recv().await.unwrap();
        assert_eq!(headers.matches("content-type:").count(), 1, "{headers}");
        assert!(headers.contains("x-api-key: clave\r\n"), "{headers}");
        let boundary = headers
            .lines()
            .find_map(|l| l.strip_prefix("content-type: multipart/form-data; boundary="))
            .unwrap();
        let mut expected = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"nota\"\r\n\r\nañil\r\n"
        )
        .into_bytes();
        for (name, filename) in [
            ("izquierda", "a%22b%0D%0AX-Mala: 1.jpg"),
            ("derecha", "cámara 2.jpg"),
        ] {
            expected.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; \
                     filename=\"{filename}\"\r\nContent-Type: image/jpeg\r\n\r\n"
                )
                .as_bytes(),
            );
            expected.extend_from_slice(&photo);
            expected.extend_from_slice(b"\r\n");
        }
        expected.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        assert!(body == expected, "el cuerpo no es el esperado ({} bytes)", body.len());
    }

    // Un campo que no se puede enviar llega al catch.
    let mut msg = Msg::with_payload(variant!({"a": {"value": {"b": 1}}}));
    msg.set("headers", variant!({"content-type": "multipart/form-data"})).unwrap();
    rt.send("msg", msg).await.unwrap();
    let mut ids = [next(&mut rx).await.0, next(&mut rx).await.0];
    ids.sort();
    assert_eq!(ids, ["caught", "out"]);
}
