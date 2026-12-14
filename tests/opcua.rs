//! Los nodos OPC UA contra un servidor de verdad: el servidor de ejemplo de
//! async-opcua, en un puerto libre de esta máquina, con unas variables
//! propias en el espacio de nombres 2.
//!
//! Aquí el reloj corre de verdad: hay red y temporizadores del servidor.
#![cfg(feature = "opcua")]

mod common;

use std::time::Duration;

use common::{Arrivals, deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use opcua::crypto::SecurityPolicy;
use opcua::nodes::AccessLevel;
use opcua::server::address_space::Variable;
use opcua::server::diagnostics::NamespaceMetadata;
use opcua::server::node_manager::memory::{SimpleNodeManager, simple_node_manager};
use opcua::server::{ServerBuilder, ServerHandle};
use opcua::types::{ByteString, DataValue, MessageSecurityMode, NodeId, UAString};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::time::timeout;

const NS_URI: &str = "urn:ferrored:pruebas";

/// Los servidores de los tests comparten par de claves: el primero lo genera
/// y los demás lo leen. Generar una clave RSA sin optimizar tarda segundos, y
/// con un par por test la CI se llenaba de generaciones a la vez.
static SERVER_KEYS: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Server {
    handle: ServerHandle,
    url: String,
    ns: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.handle.cancel();
    }
}

async fn start_server() -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let url = format!("opc.tcp://127.0.0.1:{port}/");
    let pki = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pki-servidor");
    let _one_at_a_time = SERVER_KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let (server, handle) = ServerBuilder::new()
        .application_name("servidor de pruebas")
        .application_uri("urn:ferrored:servidor")
        .product_uri("urn:ferrored:servidor")
        .host("127.0.0.1")
        .port(port)
        .discovery_urls(vec![url.clone()])
        .pki_dir(pki)
        .create_sample_keypair(true)
        .trust_client_certs(true)
        .add_endpoint(
            "none",
            (
                "/",
                SecurityPolicy::None,
                MessageSecurityMode::None,
                &["ANONYMOUS"] as &[&str],
            ),
        )
        .with_node_manager(simple_node_manager(
            NamespaceMetadata {
                namespace_uri: NS_URI.to_owned(),
                ..Default::default()
            },
            "pruebas",
        ))
        .build()
        .unwrap();
    drop(_one_at_a_time);
    let manager = handle
        .node_managers()
        .get_of_type::<SimpleNodeManager>()
        .unwrap();
    let ns = handle.get_namespace_index(NS_URI).unwrap();
    {
        let mut space = manager.address_space().write();
        let folder = NodeId::new(ns, "carpeta");
        space.add_folder(&folder, "Planta", "Planta", &NodeId::objects_folder_id());
        let mut vars = vec![
            Variable::new(
                &NodeId::new(ns, "temperatura"),
                "temperatura",
                "Temperatura",
                21.5_f64,
            ),
            Variable::new(&NodeId::new(ns, "contador"), "contador", "Contador", 7_i32),
            Variable::new(
                &NodeId::new(ns, "nombre"),
                "nombre",
                "Nombre",
                UAString::from("horno"),
            ),
            Variable::new(
                &NodeId::new(ns, "trama"),
                "trama",
                "Trama",
                ByteString::from(vec![1_u8, 2, 255]),
            ),
            Variable::new(
                &NodeId::new(ns, "consignas"),
                "consignas",
                "Consignas",
                vec![1_i16, 2, 3],
            ),
        ];
        for v in &mut vars {
            v.set_access_level(AccessLevel::CURRENT_READ | AccessLevel::CURRENT_WRITE);
            v.set_user_access_level(AccessLevel::CURRENT_READ | AccessLevel::CURRENT_WRITE);
        }
        space.add_variables(vars, &folder);
    }
    tokio::spawn(server.run_with(listener));
    Server { handle, url, ns }
}

impl Server {
    fn set(&self, id: &str, value: impl Into<opcua::types::Variant>) {
        let manager = self
            .handle
            .node_managers()
            .get_of_type::<SimpleNodeManager>()
            .unwrap();
        manager
            .set_value(
                self.handle.subscriptions(),
                &NodeId::new(self.ns, id),
                None,
                DataValue::new_now(value.into()),
            )
            .unwrap();
    }

    fn node(&self, id: &str) -> String {
        format!("ns={};s={id}", self.ns)
    }
}

/// Un flujo con un OpcUa-Client que recibe por su entrada y deja sus tres
/// salidas en los sinks `datos`, `errores` y `otros`, y sus cambios de estado
/// en `estados`.
fn client_flow(server: &Server, action: &str, extra: Value) -> Value {
    let mut client = json!({"id": "cliente", "type": "OpcUa-Client", "endpoint": "ep", "action": action,
        "time": 100, "timeUnit": "ms", "wires": [["datos"], ["errores"], ["otros"]]});
    client
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    json!([
        {"id": "ep", "type": "OpcUa-Endpoint", "endpoint": server.url, "secpol": "None", "secmode": "None",
         "none": true, "login": false},
        client,
        {"id": "datos", "type": "sink", "wires": []},
        {"id": "errores", "type": "sink", "wires": []},
        {"id": "otros", "type": "sink", "wires": []},
        {"id": "estado", "type": "status", "scope": ["cliente"], "wires": [["estados"]]},
        {"id": "estados", "type": "sink", "wires": []}
    ])
}

/// Despliega un flujo de `client_flow` y espera a que el cliente tenga
/// sesión. Abrirla lleva un rato (la primera vez, generar el certificado del
/// cliente), y un mensaje que llega antes solo espera `SESSION_WAIT`: si se
/// le acaba, va a la salida de errores y el test se queda esperando datos.
async fn deploy_connected(flow: Value) -> (Runtime, Arrivals) {
    let (rt, mut rx) = deploy(flow);
    loop {
        let status = next_at(&mut rx, "estados").await;
        if status.get("status").and_then(|s| s.get("text")) == Some(&variant!("connected")) {
            return (rt, rx);
        }
    }
}

async fn next(rx: &mut Arrivals) -> (String, Msg) {
    timeout(Duration::from_secs(15), rx.recv())
        .await
        .expect("no llegó ningún mensaje")
        .expect("canal cerrado")
}

/// El siguiente mensaje que llegue a `sink`, saltándose los demás.
async fn next_at(rx: &mut Arrivals, sink: &str) -> Msg {
    loop {
        let (id, msg) = next(rx).await;
        if id == sink {
            return msg;
        }
        eprintln!("(ignorado en {id}: {msg})");
    }
}

fn topic(node: &str) -> Msg {
    let mut msg = Msg::new();
    msg.set("topic", node).unwrap();
    msg
}

async fn ask(rt: &Runtime, rx: &mut Arrivals, msg: Msg) -> Msg {
    rt.send("cliente", msg).await.unwrap();
    next_at(rx, "datos").await
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_values_of_each_type() {
    let server = start_server().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "read", json!({}))).await;

    let msg = ask(&rt, &mut rx, topic(&server.node("temperatura"))).await;
    assert_eq!(msg.get("payload"), Some(&variant!(21.5)));
    assert_eq!(
        msg.get("statusCode"),
        Some(&variant!({"value": 0, "name": "Good"}))
    );
    assert!(
        msg.get("serverTimestamp")
            .and_then(Variant::as_str)
            .is_some_and(|t| t.ends_with('Z'))
    );

    let read = async |rx: &mut Arrivals, id: &str| {
        ask(&rt, rx, topic(&server.node(id)))
            .await
            .get("payload")
            .cloned()
            .unwrap()
    };
    assert_eq!(read(&mut rx, "contador").await, variant!(7));
    assert_eq!(read(&mut rx, "nombre").await, variant!("horno"));
    assert_eq!(
        read(&mut rx, "trama").await,
        Variant::bytes(vec![1, 2, 255])
    );
    assert_eq!(read(&mut rx, "consignas").await, variant!([1, 2, 3]));

    // Un nodo que no existe va a la segunda salida y a los catch.
    rt.send("cliente", topic(&server.node("no-existe")))
        .await
        .unwrap();
    let error = next_at(&mut rx, "errores").await;
    let text = error.get("error").and_then(Variant::as_str).unwrap();
    assert!(text.contains("BadNodeIdUnknown"), "{text}");
    assert_eq!(error.get("endpoint"), Some(&variant!(server.url)));

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_with_and_without_datatype() {
    let server = start_server().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "write", json!({}))).await;

    // Sin tipo: se escribe uno igual al que ya tiene la variable (Int32).
    let mut msg = topic(&server.node("contador"));
    msg.set("payload", "42").unwrap();
    let reply = ask(&rt, &mut rx, msg).await;
    assert_eq!(
        reply.get("payload"),
        Some(&variant!({"value": 0, "name": "Good"}))
    );

    // Con tipo en msg.datatype, como lo deja OpcUa-Item.
    let mut msg = topic(&server.node("temperatura"));
    msg.set("datatype", "Double").unwrap();
    msg.set("payload", 30.25).unwrap();
    ask(&rt, &mut rx, msg).await;

    // Con tipo en el topic y un array.
    let mut msg = topic(&format!(
        "{};datatype=Int16 Array",
        server.node("consignas")
    ));
    msg.set("payload", variant!([4, 5])).unwrap();
    ask(&rt, &mut rx, msg).await;

    // Un valor que no vale para el tipo se rechaza antes de enviarlo.
    let mut msg = topic(&server.node("contador"));
    msg.set("payload", "hola").unwrap();
    rt.send("cliente", msg).await.unwrap();
    let error = next_at(&mut rx, "errores").await;
    assert!(
        error
            .get("error")
            .and_then(Variant::as_str)
            .unwrap()
            .contains("no vale como Int32"),
        "{error}"
    );

    // Lo que rechaza el servidor también es un error.
    let mut msg = topic(&server.node("no-existe"));
    msg.set("datatype", "Int32").unwrap();
    msg.set("payload", 1).unwrap();
    rt.send("cliente", msg).await.unwrap();
    let error = next_at(&mut rx, "errores").await;
    assert!(
        error
            .get("error")
            .and_then(Variant::as_str)
            .unwrap()
            .contains("BadNodeIdUnknown"),
        "{error}"
    );

    // Se leen de vuelta con msg.action.
    let read = async |rx: &mut Arrivals, id: &str| {
        let mut msg = topic(&server.node(id));
        msg.set("action", "read").unwrap();
        ask(&rt, rx, msg).await.get("payload").cloned().unwrap()
    };
    assert_eq!(read(&mut rx, "contador").await, variant!(42));
    assert_eq!(read(&mut rx, "temperatura").await, variant!(30.25));
    assert_eq!(read(&mut rx, "consignas").await, variant!([4, 5]));

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn item_node_prepares_the_write() {
    let server = start_server().await;
    let mut flow = client_flow(&server, "write", json!({}));
    flow.as_array_mut().unwrap().push(json!({"id": "item", "type": "OpcUa-Item", "name": "contador",
        "item": server.node("contador"), "datatype": "Int32", "value": "99", "wires": [["cliente"]]}));
    let (rt, mut rx) = deploy_connected(flow).await;

    rt.send("item", Msg::with_payload("")).await.unwrap();
    let reply = next_at(&mut rx, "datos").await;
    assert_eq!(reply.get("browseName"), Some(&variant!("contador")));
    assert_eq!(
        reply.get("payload"),
        Some(&variant!({"value": 0, "name": "Good"}))
    );

    let mut msg = topic(&server.node("contador"));
    msg.set("action", "read").unwrap();
    assert_eq!(
        ask(&rt, &mut rx, msg).await.get("payload"),
        Some(&variant!(99))
    );
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn subscribes_to_changes() {
    let server = start_server().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "subscribe", json!({}))).await;

    let mut msg = topic(&server.node("contador"));
    msg.set("extra", "se conserva").unwrap();
    rt.send("cliente", msg).await.unwrap();

    let notice = next_at(&mut rx, "datos").await;
    assert_eq!(notice.get("topic"), Some(&variant!("subscriptionId")));
    // El primer aviso trae el valor actual.
    let first = next_at(&mut rx, "datos").await;
    assert_eq!(first.get("payload"), Some(&variant!(7)));
    assert_eq!(first.get("topic"), Some(&variant!(server.node("contador"))));
    assert_eq!(first.get("extra"), Some(&variant!("se conserva")));

    server.set("contador", 8_i32);
    assert_eq!(
        next_at(&mut rx, "datos").await.get("payload"),
        Some(&variant!(8))
    );

    // Otra variable en la misma suscripción.
    rt.send("cliente", topic(&server.node("nombre")))
        .await
        .unwrap();
    assert_eq!(
        next_at(&mut rx, "datos").await.get("payload"),
        Some(&variant!("horno"))
    );

    // Tras anular la suscripción, los cambios ya no llegan.
    let mut msg = topic(&server.node("contador"));
    msg.set("action", "unsubscribe").unwrap();
    rt.send("cliente", msg).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    server.set("contador", 9_i32);
    server.set("nombre", UAString::from("prensa"));
    let msg = next_at(&mut rx, "datos").await;
    assert_eq!(msg.get("payload"), Some(&variant!("prensa")), "llegó {msg}");

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn browses_a_folder() {
    let server = start_server().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "browse", json!({}))).await;

    let msg = ask(&rt, &mut rx, topic(&server.node("carpeta"))).await;
    let items = msg.get("payload").and_then(Variant::as_array).unwrap();
    let temp = items
        .iter()
        .filter_map(|i| i.get("item"))
        .find(|i| i.get("browseName").and_then(|b| b.get("name")) == Some(&variant!("temperatura")))
        .expect("la carpeta tiene la variable temperatura");
    assert_eq!(
        temp.get("nodeId"),
        Some(&variant!(server.node("temperatura")))
    );
    assert_eq!(
        temp.get("displayName"),
        Some(&variant!({"locale": null, "text": "Temperatura"}))
    );
    assert_eq!(temp.get("nodeClass"), Some(&variant!(2)));
    assert_eq!(temp.get("value"), Some(&variant!(21.5)));
    assert_eq!(temp.get("dataType"), Some(&variant!("Double")));
    assert_eq!(
        items.len(),
        5 + 1,
        "cinco variables y su definición de tipo: {msg}"
    );

    // Sin topic, la carpeta Objects: ahí está la carpeta Planta.
    let msg = ask(&rt, &mut rx, Msg::new()).await;
    let names: Vec<_> = msg
        .get("payload")
        .and_then(Variant::as_array)
        .unwrap()
        .iter()
        .filter_map(|i| {
            i.get("item")?
                .get("browseName")?
                .get("name")?
                .as_str()
                .map(str::to_string)
        })
        .collect();
    assert!(names.contains(&"Planta".to_string()), "{names:?}");

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_errors_while_there_is_no_server() {
    // Un puerto donde no escucha nadie.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let flow = json!([
        {"id": "ep", "type": "OpcUa-Endpoint", "endpoint": format!("opc.tcp://127.0.0.1:{port}/")},
        {"id": "cliente", "type": "OpcUa-Client", "endpoint": "ep", "action": "read",
         "wires": [["datos"], ["errores"]]},
        {"id": "datos", "type": "sink", "wires": []},
        {"id": "errores", "type": "sink", "wires": []}
    ]);
    let (rt, mut rx) = deploy(flow);
    rt.send("cliente", topic("i=2259")).await.unwrap(); // Server.ServerStatus.State
    let error = next_at(&mut rx, "errores").await;
    assert!(
        error
            .get("error")
            .and_then(Variant::as_str)
            .unwrap()
            .contains("no hay sesión")
    );
    assert_eq!(error.get("status"), Some(&variant!("disconnected")));
    rt.shutdown().await;
}

#[test]
fn rejects_bad_configuration_at_deploy() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let flow = |client: Value| json!([{"id": "ep", "type": "OpcUa-Endpoint", "endpoint": "opc.tcp://localhost:4840"}, client]);
    for client in [
        json!({"id": "c", "type": "OpcUa-Client", "endpoint": "falta", "action": "read"}),
        json!({"id": "c", "type": "OpcUa-Client", "endpoint": "ep", "action": "events"}),
        json!({"id": "c", "type": "OpcUa-Item", "item": "esto no es un nodeid"}),
        json!({"id": "c", "type": "OpcUa-Item", "item": "ns=1;i=5", "datatype": "Extension Object"}),
    ] {
        let err = common::try_deploy(flow(client.clone())).err();
        assert!(err.is_some(), "debería fallar: {client}");
    }
}
