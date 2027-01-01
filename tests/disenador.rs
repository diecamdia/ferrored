//! El diseñador propio: que la página se sirve como debe y que cada nodo
//! acepta todo lo que su descripción (`src/nodes/*.json`) deja elegir.
#![cfg(feature = "disenador")]

use std::net::SocketAddr;
use std::sync::OnceLock;

use ferrored::admin::{Admin, AdminAuth, AdminOptions};
use ferrored::context::ContextStores;
use ferrored::nodes::{descriptions, http};
use ferrored::{Flow, Registry, Runtime};
use serde_json::{Map, Value, json};
use tokio::net::TcpListener;

/// Un valor válido de cada tipo de los campos `typed`.
fn sample(kind: &str) -> &'static str {
    match kind {
        "num" => "1",
        "bool" => "true",
        "json" => "{}",
        "bin" => "[1]",
        "date" => "",
        _ => "payload",
    }
}

/// Un certificado y su clave, en PEM y en ficheros.
struct Certificate {
    cert: String,
    key: String,
    cert_path: String,
    key_path: String,
}

fn certificate() -> &'static Certificate {
    static CERTIFICATE: OnceLock<Certificate> = OnceLock::new();
    CERTIFICATE.get_or_init(|| {
        let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let (cert, key) = (made.cert.pem(), made.signing_key.serialize_pem());
        let dir = std::env::temp_dir().join(format!("ferrored-disenador-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, text: &str| {
            let path = dir.join(name);
            std::fs::write(&path, text).unwrap();
            path.to_str().unwrap().to_string()
        };
        Certificate {
            cert_path: write("cert.pem", &cert),
            key_path: write("key.pem", &key),
            cert,
            key,
        }
    })
}

/// Un valor para un campo que se escribe. Casi siempre vale cualquiera.
fn written(field: &Value) -> Value {
    if field["kind"] == "number" {
        // En un `range`, el máximo no puede ser igual que el mínimo.
        let any = json!(if field["name"] == "maxin" { 2 } else { 1 });
        return field.get("min").cloned().unwrap_or(any);
    }
    if field["kind"] == "node" {
        return field["type"].clone();
    }
    let tls = certificate();
    match field["name"].as_str().unwrap() {
        "certdata" | "cadata" => json!(tls.cert),
        "keydata" => json!(tls.key),
        "cert" | "ca" => json!(tls.cert_path),
        "key" => json!(tls.key_path),
        "localfile" | "usercertificate" => json!(tls.cert_path),
        "localkeyfile" | "userprivatekey" => json!(tls.key_path),
        "endpoint" => json!("opc.tcp://127.0.0.1:9"),
        "expression" => json!("0 */5 * * * *"),
        "sep" => json!(";"),
        "gap" => json!("5%"),
        "start" => json!("1"),
        "item" => json!("ns=2;s=a"),
        "path" if field["label"] == "URL" => json!("ws://127.0.0.1:9/"),
        _ => json!("payload"),
    }
}

/// Los campos, con los de las secciones y los `either`, que son del mismo nodo.
fn flat(fields: &[Value]) -> Vec<Value> {
    let list = |value: &Value| value.as_array().unwrap().clone();
    let inner = |field: &Value| match field["kind"].as_str().unwrap() {
        "section" => list(&field["fields"]),
        "either" => {
            let options = list(&field["options"]).into_iter();
            options.flat_map(|option| list(&option["fields"])).collect()
        }
        _ => vec![field.clone()],
    };
    fields.iter().flat_map(inner).collect()
}

/// Escribe en un campo, que puede ser una credencial.
fn write(values: &mut Map<String, Value>, field: &Value, value: Value) {
    let name = field["name"].as_str().unwrap();
    if field["kind"] != "secret" && field["credential"] != true {
        values.insert(name.into(), value);
        return;
    }
    let credentials = values.entry("credentials").or_insert_with(|| json!({}));
    credentials[name] = value;
}

/// Vacía los campos de las otras opciones, como al elegir una.
fn clear(values: &mut Map<String, Value>, fields: &[Value]) {
    for field in flat(fields) {
        if field["kind"] != "secret" && field["credential"] != true {
            values.insert(field["name"].as_str().unwrap().into(), json!(""));
        }
    }
}

/// Lo que hace el formulario al cambiar una opción: lo que queda a la vista pasa
/// a tener una de las opciones, o uno de los tipos, que se ofrecen.
fn normalize(values: &mut Map<String, Value>, fields: &[Value]) {
    let choices = fields.iter();
    for field in choices.filter(|f| f["kind"] == "typed" || f["kind"] == "select") {
        let mut conditions = field["when"].as_object().into_iter().flatten();
        let visible = conditions.all(|(key, allowed)| {
            let value = values.get(key).unwrap_or(&Value::Null);
            allowed.as_array().unwrap().contains(value)
        });
        if let Some(options) = field["options"].as_array() {
            let name = field["name"].as_str().unwrap();
            let current = values.get(name).unwrap_or(&Value::Null);
            if visible && !options.iter().any(|option| option[0] == *current) {
                values.insert(name.into(), options[0][0].clone());
            }
            continue;
        }
        let type_name = field["typeName"].as_str().unwrap();
        let types = field["types"].as_array().unwrap();
        let current = values.get(type_name).unwrap_or(&Value::Null);
        if visible && !types.iter().any(|t| t == current || &t["type"] == current) {
            let first = types[0].as_str().unwrap();
            values.insert(type_name.into(), json!(first));
            values.insert(field["name"].as_str().unwrap().into(), json!(sample(first)));
        }
    }
}

/// Todas las configuraciones que salen de cambiar un solo control de `fields`
/// partiendo de `base`, con las condiciones (`when`) que lo hacen visible.
fn variants(base: &Map<String, Value>, fields: &[Value]) -> Vec<Map<String, Value>> {
    let mut out = Vec::new();
    for field in fields {
        if field["kind"] == "section" {
            out.extend(variants(base, field["fields"].as_array().unwrap()));
            continue;
        }
        let mut starts = vec![base.clone()];
        for (key, values) in field["when"].as_object().into_iter().flatten() {
            // Lo que mira otro nodo ya lo cumplen los de `surroundings`.
            if key.contains('.') {
                continue;
            }
            starts = starts
                .iter()
                .flat_map(|start| {
                    values.as_array().unwrap().iter().map(|value| {
                        let mut start = start.clone();
                        start.insert(key.clone(), value.clone());
                        start
                    })
                })
                .collect();
        }
        if field["kind"] == "either" {
            for option in field["options"].as_array().unwrap() {
                let mut start = base.clone();
                clear(&mut start, std::slice::from_ref(field));
                for (key, value) in option["set"].as_object().into_iter().flatten() {
                    start.insert(key.clone(), value.clone());
                }
                let fields = option["fields"].as_array().unwrap();
                for field in fields {
                    write(&mut start, field, written(field));
                }
                out.push(start.clone());
                out.extend(variants(&start, fields));
            }
            continue;
        }
        let name = field["name"].as_str().unwrap();
        for mut start in starts {
            normalize(&mut start, fields);
            let mut push = |changes: &[(&str, Value)]| {
                let mut node = start.clone();
                for (key, value) in changes {
                    node.insert(key.to_string(), value.clone());
                }
                normalize(&mut node, fields);
                out.push(node);
            };
            match field["kind"].as_str().unwrap() {
                "text" | "number" | "secret" => {
                    let mut node = start.clone();
                    write(&mut node, field, written(field));
                    out.push(node);
                }
                "code" if field["required"] == true => push(&[(name, written(field))]),
                "code" => push(&[(name, json!(""))]),
                "bool" => {
                    push(&[(name, json!(true))]);
                    push(&[(name, json!(false))]);
                }
                "select" => {
                    for option in field["options"].as_array().unwrap() {
                        let mut changes = vec![(name, option[0].clone())];
                        let more = option.get(2).and_then(Value::as_object);
                        for (key, value) in more.into_iter().flatten() {
                            changes.push((key, value.clone()));
                        }
                        push(&changes);
                    }
                }
                "typed" => {
                    let type_name = field["typeName"].as_str().unwrap();
                    for kind in field["types"].as_array().unwrap() {
                        let (kind, value) = match kind.as_str() {
                            Some(kind) => (kind, json!(sample(kind))),
                            None => (
                                kind["type"].as_str().unwrap(),
                                kind.get("value").cloned().unwrap_or_else(|| {
                                    if let Some(pick) = kind.get("pick") {
                                        return kind.pointer("/options/0/0").unwrap_or(pick).clone();
                                    }
                                    if kind["number"] == true || kind["type"] == "bin" {
                                        return json!(if kind["number"] == true { "1" } else { "[1]" });
                                    }
                                    let json = kind["type"] == "json";
                                    json!(if json { sample("json") } else { "a+" })
                                }),
                            ),
                        };
                        push(&[(name, value), (type_name, json!(kind))]);
                    }
                }
                "list" => {
                    let item = field["item"].as_object().unwrap();
                    let fields = field["fields"].as_array().unwrap();
                    push(&[(name, json!([]))]);
                    for item in variants(item, fields) {
                        push(&[(name, json!([item]))]);
                    }
                }
                "object" => {
                    let object = start[name].as_object().unwrap().clone();
                    for object in variants(&object, field["fields"].as_array().unwrap()) {
                        push(&[(name, json!(object))]);
                    }
                }
                "map" => push(&[(name, json!({"clave": "valor"}))]),
                "color" => push(&[(name, json!("#0d74ce"))]),
                "colors" => push(&[(name, json!(["#0d74ce"]))]),
                "icon" => push(&[(name, json!("home"))]),
                // Los que hay que elegir ya apuntan a uno: ver `place`.
                "node" => {
                    if field.get("optional").is_some() {
                        push(&[(name, json!(""))]);
                    }
                }
                "pick" => push(&[(name, field["type"].clone())]),
                "wait" => {
                    for duration in ["0", "-250", "250"] {
                        push(&[(name, json!(duration))]);
                    }
                }
                "links" => {
                    push(&[(name, json!([]))]);
                    push(&[(name, json!([field["type"]]))]);
                }
                "nodes" if field["only"] == true => {
                    push(&[(name, json!([]))]);
                    push(&[(name, json!(["otro"]))]);
                }
                "nodes" => {
                    for scope in [json!(null), json!("group"), json!(["otro"])] {
                        push(&[(name, scope)]);
                    }
                }
                "props" => {
                    for kind in field["types"].as_array().unwrap() {
                        let kind = kind.as_str().unwrap();
                        push(&[
                            ("payload", json!(sample(kind))),
                            ("payloadType", json!(kind)),
                        ]);
                        push(&[(name, json!([{"p": "a.b", "v": sample(kind), "vt": kind}]))]);
                    }
                }
                "schedule" => {
                    push(&[(name, json!("3600"))]);
                    push(&[(field["cron"].as_str().unwrap(), json!("0 8 * * 1-5"))]);
                }
                other => panic!("clase de campo desconocida: {other}"),
            }
        }
    }
    out
}

/// Los nodos de configuración que eligen los demás.
fn surroundings() -> Vec<Value> {
    let tls = certificate();
    vec![
        json!({"id": "tls-config", "type": "tls-config", "cert": tls.cert_path, "key": tls.key_path}),
        json!({"id": "mqtt-broker", "type": "mqtt-broker", "broker": "127.0.0.1", "port": "9", "protocolVersion": "5"}),
        json!({"id": "websocket-listener", "type": "websocket-listener", "path": "/ws"}),
        json!({"id": "websocket-client", "type": "websocket-client", "path": "ws://127.0.0.1:9/"}),
        json!({"id": "OpcUa-Endpoint", "type": "OpcUa-Endpoint", "endpoint": "opc.tcp://127.0.0.1:9"}),
        json!({"id": "memory-queue", "type": "memory-queue", "name": "cola"}),
        json!({"id": "MSSQL-CN", "type": "MSSQL-CN", "server": "127.0.0.1", "credentials": {"username": "sa"}}),
        json!({"id": "link in", "type": "link in", "z": "t1"}),
        json!({"id": "link out", "type": "link out", "z": "t1"}),
        json!({"id": "ui-base", "type": "ui-base", "path": "/dashboard"}),
        json!({"id": "ui-theme", "type": "ui-theme"}),
        json!({"id": "ui-page", "type": "ui-page", "ui": "ui-base", "path": "/uno"}),
        json!({"id": "ui-group", "type": "ui-group", "page": "ui-page"}),
        json!({"id": "window", "type": "ui-group", "page": "ui-page", "groupType": "dialog"}),
    ]
}

/// Un nodo que usa el de configuración `n1`: sin él, nadie lo lee.
fn user(kind: &str) -> Option<Value> {
    Some(match kind {
        "tls-config" => json!({"id": "n2", "type": "tcp request", "z": "t1", "tls": "n1"}),
        "websocket-listener" => json!({"id": "n2", "type": "websocket in", "z": "t1", "server": "n1"}),
        "websocket-client" => json!({"id": "n2", "type": "websocket in", "z": "t1", "client": "n1"}),
        "OpcUa-Endpoint" => json!({"id": "n2", "type": "OpcUa-Client", "z": "t1", "endpoint": "n1"}),
        "memory-queue" => json!({"id": "n2", "type": "memqueue in", "z": "t1", "queue": "n1"}),
        "MSSQL-CN" => json!({"id": "n2", "type": "MSSQL", "z": "t1", "mssqlCN": "n1"}),
        "mqtt-broker" => json!({"id": "n2", "type": "mqtt in", "z": "t1", "topic": "a", "broker": "n1"}),
        _ => return None,
    })
}

/// Elige en cada campo `node` el nodo de [`surroundings`] de su tipo y
/// rellena los que no pueden quedar vacíos.
fn place(defaults: &Map<String, Value>, fields: &[Value]) -> Map<String, Value> {
    let mut placed = defaults.clone();
    for field in fields.iter().filter(|f| f["kind"] == "either") {
        for field in field["options"][0]["fields"].as_array().unwrap() {
            if field["kind"] == "node" {
                write(&mut placed, field, written(field));
            }
        }
    }
    for field in fields.iter().filter(|f| f["kind"] == "node") {
        placed.insert(
            field["name"].as_str().unwrap().into(),
            field["type"].clone(),
        );
    }
    for field in fields.iter().filter(|f| f["required"] == true) {
        write(&mut placed, field, written(field));
    }
    placed
}

#[tokio::test]
async fn nodes_accept_everything_their_description_offers() {
    let mut registry = Registry::with_builtins();
    // Los paneles abren el servidor de los `http in`: en un puerto libre.
    let settings = http::HttpSettings {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..http::HttpSettings::default()
    };
    http::register(&mut registry, settings);
    let kinds = registry.kinds();
    for description in descriptions::all() {
        let kind = description["type"].as_str().unwrap();
        assert!(kinds.contains(&kind), "{kind} no está registrado");
        let defaults = description["defaults"].as_object().unwrap();
        let fields = description["fields"].as_array().unwrap();
        for field in &flat(fields) {
            if field["kind"] == "secret" || field["credential"] == true {
                let name = field["name"].as_str().unwrap();
                assert!(!defaults.contains_key(name), "{kind}: «{name}» es una credencial");
                continue;
            }
            for key in ["name", "typeName", "cron"] {
                if let Some(name) = field[key].as_str() {
                    assert!(defaults.contains_key(name), "{kind}: falta «{name}»");
                }
            }
        }
        let start = place(defaults, fields);
        let mut configs = variants(&start, fields);
        configs.push(start);
        for mut config in configs {
            config.insert("id".into(), json!("n1"));
            config.insert("type".into(), json!(kind));
            config.insert("z".into(), json!("t1"));
            config.insert("wires".into(), json!([]));
            let mut flow = vec![json!({"id": "t1", "type": "tab"}), json!(config)];
            flow.extend(surroundings());
            flow.extend(user(kind));
            let flow = json!(flow).to_string();
            let flow = Flow::from_json(&flow).unwrap();
            match Runtime::start(&flow, &registry) {
                Ok(runtime) => runtime.shutdown().await,
                Err(e) => panic!("{e:#}\n{config:?}"),
            }
        }
    }
}

/// Que ningún nodo que ferrored ejecuta se quede fuera de la paleta.
#[test]
fn every_node_has_a_description() {
    let mut registry = Registry::with_builtins();
    http::register(&mut registry, http::HttpSettings::default());
    let described: Vec<Value> = descriptions::all();
    let missing: Vec<&str> = registry
        .kinds()
        .into_iter()
        .filter(|kind| !described.iter().any(|d| d["type"] == *kind))
        .collect();
    // Un `junction` es un punto en un cable: ni tiene opciones ni va en la paleta.
    assert_eq!(missing, ["junction"], "les falta su descripción en src/nodes/");
}

/// Cada tipo de la paleta tiene su icono, y su familia, un título y un color.
#[test]
fn every_node_has_an_icon_and_a_color() {
    let style = include_str!("../disenador/estilo.css");
    let catalog = include_str!("../disenador/js/catalog.js");
    let mut icons = std::collections::HashMap::new();
    // Los de configuración no se dibujan.
    for node in descriptions::all().iter().filter(|d| d["config"] != true) {
        let kind = node["type"].as_str().unwrap();
        let icon = node["icon"].as_str().unwrap_or_else(|| panic!("{kind} no tiene icono"));
        assert!(icon.starts_with('M'), "el icono de {kind} no es un trazo: {icon}");
        if let Some(other) = icons.insert(icon.to_string(), kind.to_string()) {
            panic!("{kind} y {other} tienen el mismo icono");
        }
        let family = node["category"].as_str().unwrap();
        assert!(style.contains(&format!(".f-{family} {{ --familia: #")), "«{family}» no tiene color");
        assert!(catalog.contains(&format!("{family}: '")), "«{family}» no tiene título");
    }
}

struct Server {
    addr: SocketAddr,
    client: reqwest::Client,
}

impl Server {
    async fn get(&self, path: &str) -> reqwest::Response {
        let url = format!("http://{}{path}", self.addr);
        self.client.get(url).send().await.unwrap()
    }
}

async fn start(designer: bool, auth: Option<AdminAuth>) -> Server {
    let flows_file = std::env::temp_dir().join(format!(
        "ferrored-disenador-{}-{}.json",
        std::process::id(),
        fastrand::u64(..)
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let admin = Admin::new(AdminOptions {
        flows_file,
        editor: None,
        designer,
        function_modules: false,
        registry: Registry::with_builtins(),
        stores: ContextStores::default(),
        mount: None,
        allowed_hosts: Vec::new(),
        auth,
    })
    .unwrap();
    admin.start().await.unwrap();
    tokio::spawn(async move { admin.serve(listener).await });
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    Server { addr, client }
}

#[tokio::test]
async fn serves_the_page_with_a_strict_policy() {
    let server = start(true, None).await;
    let root = server.get("/").await;
    assert_eq!(root.status(), 302);
    assert_eq!(root.headers()["location"], "/disenador/");

    let page = server.get("/disenador/").await;
    assert_eq!(page.status(), 200);
    assert_eq!(page.headers()["content-type"], "text/html; charset=utf-8");
    let policy = page.headers()["content-security-policy"].to_str().unwrap();
    assert!(policy.contains("script-src 'self'"), "{policy}");
    assert!(!policy.contains("unsafe"), "{policy}");

    let script = server.get("/disenador/js/main.js").await;
    assert_eq!(script.status(), 200);
    let kind = script.headers()["content-type"].to_str().unwrap();
    assert!(kind.starts_with("application/javascript"), "{kind}");

    for missing in [
        "/disenador/nada.js",
        "/disenador/../Cargo.toml",
        "/disenador/%2e%2e/Cargo.toml",
    ] {
        assert_eq!(server.get(missing).await.status(), 404, "{missing}");
    }
}

#[tokio::test]
async fn lists_the_nodes_of_this_binary() {
    let server = start(true, None).await;
    let text = server.get("/disenador/nodos").await.text().await.unwrap();
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["nodes"][0]["type"], "inject");
    let types = body["types"].as_array().unwrap();
    assert!(types.contains(&json!("mqtt in")), "{types:?}");
}

#[tokio::test]
async fn without_the_option_there_is_no_designer() {
    let server = start(false, None).await;
    assert_eq!(server.get("/").await.status(), 200);
    assert_eq!(server.get("/disenador/").await.status(), 404);
    assert_eq!(server.get("/disenador/nodos").await.status(), 404);
}

#[tokio::test]
async fn with_users_the_page_is_public_but_not_the_nodes() {
    let users = json!({"type": "credentials", "users": []});
    let auth = AdminAuth::from_json(&users.to_string());
    // Sin usuarios no se admite el fichero: hace falta uno, con cualquier hash.
    assert!(auth.is_err());
    let hash = bcrypt::hash("secreta", 4).unwrap();
    let users = json!({
        "type": "credentials",
        "users": [{"username": "ana", "password": hash, "permissions": "*"}],
    });
    let auth = AdminAuth::from_json(&users.to_string()).unwrap();
    let server = start(true, Some(auth)).await;
    assert_eq!(server.get("/disenador/").await.status(), 200);
    assert_eq!(server.get("/disenador/js/main.js").await.status(), 200);
    assert_eq!(server.get("/disenador/nodos").await.status(), 401);
}

#[tokio::test]
async fn a_rejected_deploy_names_the_node() {
    let server = start(true, None).await;
    let flows = json!([
        {"id": "t1", "type": "tab"},
        {"id": "bueno", "type": "debug", "z": "t1", "wires": []},
        {"id": "malo", "type": "debug", "z": "t1", "targetType": "jsonata", "wires": []},
    ]);
    let response = server
        .client
        .post(format!("http://{}/flows", server.addr))
        .body(flows.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 400);
    let body: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(body["node"], "malo");
    assert!(
        body["message"].as_str().unwrap().contains("JSONata"),
        "{body}"
    );
}
