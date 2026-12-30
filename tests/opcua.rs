//! Los nodos OPC UA contra un servidor de verdad: el servidor de ejemplo de
//! async-opcua, en un puerto libre de esta máquina, con unas variables
//! propias en el espacio de nombres 2.
//!
//! Aquí el reloj corre de verdad: hay red y temporizadores del servidor.
#![cfg(feature = "opcua")]

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Arrivals, deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use opcua::crypto::SecurityPolicy;
use opcua::nodes::AccessLevel;
use opcua::nodes::BaseEventType;
use opcua::server::address_space::{
    DataTypeBuilder, MethodBuilder, ObjectBuilder, ReferenceDirection, Variable, VariableBuilder,
};
use opcua::server::diagnostics::NamespaceMetadata;
use opcua::server::node_manager::memory::{SimpleNodeManager, simple_node_manager};
use opcua::server::{ServerBuilder, ServerHandle};
use opcua::types::{
    ByteString, ByteStringBody, DataTypeDefinition, DataTypeId, DataValue, ExtensionObject,
    LocalizedText, MessageSecurityMode, NodeId, ObjectId, ObjectTypeId, ReferenceTypeId,
    StatusCode, StructureDefinition, StructureField, StructureType, UAString,
    Variant as Ua,
};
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
    /// El contenido del fichero `ns=2;s=fichero`.
    file: Arc<Mutex<Vec<u8>>>,
    /// Los reconocimientos de `ns=2;s=alarma`: EventId y comentario.
    acks: Arc<Mutex<Vec<Ack>>>,
}

/// Un reconocimiento de alarma: EventId y comentario.
type Ack = (Vec<u8>, String);

/// Un `Punto` codificado en binario: X e Y (Double) y Nombre (String).
fn punto(x: f64, y: f64, nombre: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend(x.to_le_bytes());
    bytes.extend(y.to_le_bytes());
    bytes.extend((nombre.len() as i32).to_le_bytes());
    bytes.extend(nombre.as_bytes());
    bytes
}

/// Un método del espacio de pruebas con esos argumentos de entrada y salida.
fn add_method(
    space: &mut opcua::server::address_space::AddressSpace,
    ns: u16,
    id: &str,
    name: &str,
    parent: &NodeId,
    inputs: &[(&str, DataTypeId)],
    outputs: &[(&str, DataTypeId)],
) {
    let args = |list: &[(&str, DataTypeId)]| -> Vec<opcua::types::Argument> {
        list.iter().map(|(n, t)| (*n, *t).into()).collect()
    };
    let mut builder = MethodBuilder::new(&NodeId::new(ns, id), name, name).component_of(parent.clone());
    if !inputs.is_empty() {
        builder = builder.input_args(space, &NodeId::new(ns, format!("{id}-entrada")), &args(inputs));
    }
    if !outputs.is_empty() {
        builder = builder.output_args(space, &NodeId::new(ns, format!("{id}-salida")), &args(outputs));
    }
    builder.executable(true).user_executable(true).insert(space);
}

impl Drop for Server {
    fn drop(&mut self) {
        self.handle.cancel();
    }
}

async fn start_server() -> Server {
    start_server_behind(None, |builder| builder).await.0
}

/// Como `start_server`, pero con ajustes propios y, si se da `public_port`,
/// anunciándose en ese puerto (el de un `Cable`) y no en el que escucha, que
/// se devuelve aparte.
async fn start_server_behind(
    public_port: Option<u16>,
    adjust: impl FnOnce(ServerBuilder) -> ServerBuilder,
) -> (Server, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let real_port = listener.local_addr().unwrap().port();
    let port = public_port.unwrap_or(real_port);
    let url = format!("opc.tcp://127.0.0.1:{port}/");
    let pki = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("pki-servidor");
    let _one_at_a_time = SERVER_KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let builder = ServerBuilder::new()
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
        ));
    let (server, handle) = adjust(builder).build().unwrap();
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
        // Un método que devuelve el doble de un Double.
        let method = NodeId::new(ns, "duplicar");
        MethodBuilder::new(&method, "duplicar", "Duplicar")
            .component_of(NodeId::objects_folder_id())
            .input_args(
                &mut *space,
                &NodeId::new(ns, "duplicar-entrada"),
                &[("x", DataTypeId::Double).into()],
            )
            .output_args(
                &mut *space,
                &NodeId::new(ns, "duplicar-salida"),
                &[("doble", DataTypeId::Double).into()],
            )
            .executable(true)
            .user_executable(true)
            .insert(&mut *space);

        // Lo demás, en otra carpeta: la de Planta la explora un test.
        let folder = NodeId::new(ns, "extras");
        space.add_folder(&folder, "Extras", "Extras", &NodeId::objects_folder_id());

        // Una estructura propia, Punto, y una variable de ese tipo.
        let punto_type = NodeId::new(ns, "Punto");
        let encoding = NodeId::new(ns, "Punto-binario");
        ObjectBuilder::new(&encoding, "Default Binary", "Default Binary")
            .has_type_definition(ObjectTypeId::DataTypeEncodingType)
            .insert(&mut *space);
        let field = |name: &str, data_type: DataTypeId, value_rank: i32| StructureField {
            name: name.into(),
            data_type: data_type.into(),
            value_rank,
            ..Default::default()
        };
        DataTypeBuilder::new(&punto_type, "Punto", "Punto")
            .subtype_of(DataTypeId::Structure)
            .reference(&encoding, ReferenceTypeId::HasEncoding, ReferenceDirection::Forward)
            .data_type_definition(DataTypeDefinition::Structure(StructureDefinition {
                default_encoding_id: encoding.clone(),
                base_data_type: DataTypeId::Structure.into(),
                structure_type: StructureType::Structure,
                fields: Some(vec![
                    field("X", DataTypeId::Double, -1),
                    field("Y", DataTypeId::Double, -1),
                    field("Nombre", DataTypeId::String, -1),
                ]),
            }))
            .insert(&mut *space);
        let value = ExtensionObject::from_message(ByteStringBody::new(
            ByteString::from(punto(1.5, -2.0, "origen")),
            encoding.clone(),
        ));
        VariableBuilder::new(&NodeId::new(ns, "punto"), "punto", "Punto")
            .data_type(punto_type)
            .value(value)
            .writable()
            .user_access_level(AccessLevel::CURRENT_READ | AccessLevel::CURRENT_WRITE)
            .component_of(folder.clone())
            .insert(&mut *space);

        add_method(
            &mut space,
            ns,
            "equis",
            "Equis",
            &NodeId::objects_folder_id(),
            &[("p", DataTypeId::Structure)],
            &[("x", DataTypeId::Double)],
        );

        // Un fichero (FileType) con sus métodos.
        let file = NodeId::new(ns, "fichero");
        ObjectBuilder::new(&file, "fichero", "Fichero")
            .has_type_definition(ObjectTypeId::FileType)
            .organized_by(folder.clone())
            .insert(&mut *space);
        use DataTypeId::{Byte, ByteString as Bytes, Int32, UInt32};
        add_method(&mut space, ns, "abrir", "Open", &file, &[("Mode", Byte)], &[("FileHandle", UInt32)]);
        add_method(&mut space, ns, "cerrar", "Close", &file, &[("FileHandle", UInt32)], &[]);
        add_method(&mut space, ns, "leer", "Read", &file, &[("FileHandle", UInt32), ("Length", Int32)], &[("Data", Bytes)]);
        add_method(&mut space, ns, "escribir", "Write", &file, &[("FileHandle", UInt32), ("Data", Bytes)], &[]);

        // Una alarma con su método Acknowledge, su estado y su EventId.
        let alarm = NodeId::new(ns, "alarma");
        ObjectBuilder::new(&alarm, "alarma", "Alarma")
            .organized_by(folder.clone())
            .insert(&mut *space);
        add_method(
            &mut space,
            ns,
            "reconocer",
            "Acknowledge",
            &alarm,
            &[("EventId", Bytes), ("Comment", DataTypeId::LocalizedText)],
            &[],
        );
        let acked = NodeId::new(ns, "alarma-reconocida");
        ObjectBuilder::new(&acked, "AckedState", "AckedState")
            .component_of(alarm.clone())
            .insert(&mut *space);
        let mut vars = vec![
            Variable::new(&NodeId::new(ns, "alarma-reconocida-id"), "Id", "Id", false),
            Variable::new(
                &NodeId::new(ns, "alarma-evento"),
                "EventId",
                "EventId",
                ByteString::from(vec![0xbe_u8, 0xef]),
            ),
        ];
        for v in &mut vars {
            v.set_access_level(AccessLevel::CURRENT_READ | AccessLevel::CURRENT_WRITE);
            v.set_user_access_level(AccessLevel::CURRENT_READ | AccessLevel::CURRENT_WRITE);
        }
        let [id_var, event_var] = <[Variable; 2]>::try_from(vars).ok().unwrap();
        space.add_variables(vec![id_var], &acked);
        space.add_variables(vec![event_var], &alarm);
    }
    manager
        .inner()
        .add_method_callback(NodeId::new(ns, "duplicar"), |args| match args {
            [Ua::Double(x)] => Ok(vec![Ua::Double(x * 2.0)]),
            _ => Err(StatusCode::BadInvalidArgument),
        });
    // La X de un Punto, que llega en bruto: el servidor no conoce el tipo.
    manager
        .inner()
        .add_method_callback(NodeId::new(ns, "equis"), |args| match args {
            [Ua::ExtensionObject(obj)] => {
                let raw = obj
                    .inner_as::<ByteStringBody>()
                    .and_then(|b| b.raw_body().value.clone())
                    .ok_or(StatusCode::BadInvalidArgument)?;
                let x = raw.get(..8).ok_or(StatusCode::BadInvalidArgument)?;
                Ok(vec![Ua::Double(f64::from_le_bytes(x.try_into().unwrap()))])
            }
            _ => Err(StatusCode::BadInvalidArgument),
        });

    // El fichero: un solo descriptor, el 1, con su posición.
    let file = Arc::new(Mutex::new(b"hola desde OPC UA".to_vec()));
    let position = Arc::new(Mutex::new(0_usize));
    let (f, p) = (file.clone(), position.clone());
    manager
        .inner()
        .add_method_callback(NodeId::new(ns, "abrir"), move |args| match args {
            [Ua::Byte(mode)] => {
                if mode & 4 != 0 {
                    f.lock().unwrap().clear();
                }
                *p.lock().unwrap() = 0;
                Ok(vec![Ua::UInt32(1)])
            }
            _ => Err(StatusCode::BadInvalidArgument),
        });
    manager
        .inner()
        .add_method_callback(NodeId::new(ns, "cerrar"), |args| match args {
            [Ua::UInt32(1)] => Ok(vec![]),
            _ => Err(StatusCode::BadInvalidArgument),
        });
    let (f, p) = (file.clone(), position.clone());
    manager
        .inner()
        .add_method_callback(NodeId::new(ns, "leer"), move |args| match args {
            // Bloques de 5 bytes como mucho, para que haya que leer varias veces.
            [Ua::UInt32(1), Ua::Int32(length)] => {
                let content = f.lock().unwrap();
                let mut pos = p.lock().unwrap();
                let end = content.len().min(*pos + (*length as usize).min(5));
                let chunk = content[*pos..end].to_vec();
                *pos = end;
                Ok(vec![Ua::ByteString(ByteString::from(chunk))])
            }
            _ => Err(StatusCode::BadInvalidArgument),
        });
    let (f, p) = (file.clone(), position.clone());
    manager
        .inner()
        .add_method_callback(NodeId::new(ns, "escribir"), move |args| match args {
            [Ua::UInt32(1), Ua::ByteString(data)] => {
                let data = data.value.clone().unwrap_or_default();
                let mut content = f.lock().unwrap();
                let mut pos = p.lock().unwrap();
                let end = *pos + data.len();
                if content.len() < end {
                    content.resize(end, 0);
                }
                content[*pos..end].copy_from_slice(&data);
                *pos = end;
                Ok(vec![])
            }
            _ => Err(StatusCode::BadInvalidArgument),
        });
    let acks = Arc::new(Mutex::new(Vec::new()));
    let a = acks.clone();
    manager
        .inner()
        .add_method_callback(NodeId::new(ns, "reconocer"), move |args| match args {
            [Ua::ByteString(id), Ua::LocalizedText(comment)] => {
                let comment: &LocalizedText = comment;
                a.lock().unwrap().push((
                    id.value.clone().unwrap_or_default(),
                    comment.text.as_ref().to_string(),
                ));
                Ok(vec![])
            }
            _ => Err(StatusCode::BadInvalidArgument),
        });
    tokio::spawn(server.run_with(listener));
    if port != real_port {
        // Al arrancar apunta el puerto en el que escucha, y es el que daría a
        // los clientes: se cambia después por el del cable.
        use std::sync::atomic::Ordering::Relaxed;
        let announced = &handle.info().port;
        timeout(Duration::from_secs(10), async {
            while announced.load(Relaxed) != real_port {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("el servidor de pruebas no arranca");
        announced.store(port, Relaxed);
    }
    let server = Server {
        handle,
        url,
        ns,
        file,
        acks,
    };
    (server, real_port)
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

    /// Lanza un evento desde el objeto Server.
    fn event(&self, message: &str, severity: u16) {
        let event = BaseEventType::new_now(
            ObjectTypeId::BaseEventType,
            ByteString::from(vec![0xca, 0xfe]),
            message,
        )
        .set_source_node(ObjectId::Server.into())
        .set_source_name(UAString::from("Server"))
        .set_severity(severity);
        let server: NodeId = ObjectId::Server.into();
        self.handle
            .subscriptions()
            .notify_events([(&event as &dyn opcua::nodes::Event, &server)].into_iter());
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
        json!({"id": "c", "type": "OpcUa-Client", "endpoint": "ep", "action": "volar"}),
        json!({"id": "c", "type": "OpcUa-Client", "endpoint": "ep", "deadbandtype": "x"}),
        json!({"id": "c", "type": "OpcUa-Client", "endpoint": "ep", "certificate": "l"}),
        json!({"id": "c", "type": "OpcUa-Client", "endpoint": "ep", "certificate": "x"}),
        json!({"id": "c", "type": "OpcUa-Item", "item": "esto no es un nodeid"}),
        json!({"id": "c", "type": "OpcUa-Item", "item": "ns=1;i=5", "datatype": "Cosa"}),
    ] {
        let err = common::try_deploy(flow(client.clone())).err();
        assert!(err.is_some(), "debería fallar: {client}");
    }
}

/// El texto de error de un mensaje de la salida de errores.
fn error_text(msg: &Msg) -> String {
    msg.get("error")
        .and_then(Variant::as_str)
        .unwrap_or_default()
        .to_string()
}

fn with(topic_: &str, pairs: &[(&str, Variant)]) -> Msg {
    let mut msg = topic(topic_);
    for (key, value) in pairs {
        msg.set(key, value.clone()).unwrap();
    }
    msg
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_by_browse_path_and_index_range() {
    let server = start_server().await;
    // Con ajustes de transporte propios, en texto como los guarda el editor.
    let transport = json!({"useTransport": "true", "maxChunkCount": "64",
        "maxMessageSize": "2097152", "receiveBufferSize": "65535", "sendBufferSize": "65535"});
    let (rt, mut rx) = deploy_connected(client_flow(&server, "read", transport)).await;

    // Los nombres de las variables de prueba están en el espacio 0.
    let path = "br=/Objects/0:Planta/temperatura";
    let msg = ask(&rt, &mut rx, topic(path)).await;
    assert_eq!(msg.get("payload"), Some(&variant!(21.5)));

    // Solo unos elementos del array, con msg.payload.range.
    let msg = with(&server.node("consignas"), &[("payload", variant!({"range": "1:2"}))]);
    let msg = ask(&rt, &mut rx, msg).await;
    assert_eq!(msg.get("payload"), Some(&variant!([2, 3])));

    // Una ruta que no lleva a ningún sitio es un error.
    rt.send("cliente", topic("br=/Objects/Planta/no-existe"))
        .await
        .unwrap();
    let error = next_at(&mut rx, "errores").await;
    assert!(error_text(&error).contains("no se pudo traducir"), "{error}");

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_multiple_items() {
    let server = start_server().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "readmultiple", json!({}))).await;

    // Cada topic se guarda; «readmultiple» los lee todos.
    for id in ["contador", "nombre"] {
        rt.send("cliente", with(&server.node(id), &[("browseName", variant!(id))]))
            .await
            .unwrap();
    }
    rt.send("cliente", topic("readmultiple")).await.unwrap();
    // Cada sink va en su tarea: lo de la tercera salida puede llegar antes.
    let (mut data, mut all) = (Vec::new(), None);
    while data.len() < 2 || all.is_none() {
        match next(&mut rx).await {
            (sink, msg) if sink == "datos" => data.push(msg),
            (sink, msg) if sink == "otros" => all = Some(msg),
            (sink, msg) => eprintln!("(ignorado en {sink}: {msg})"),
        }
    }
    assert_eq!(data[0].get("topic"), Some(&variant!(server.node("contador"))));
    assert_eq!(data[0].get("payload"), Some(&variant!(7)));
    assert_eq!(data[1].get("payload"), Some(&variant!("horno")));
    // Y todos juntos por la tercera salida.
    let all = all.unwrap();
    let values = all.get("payload").and_then(Variant::as_array).unwrap();
    assert_eq!(values[0].get("value"), Some(&variant!(7)));
    assert_eq!(values[1].get("value"), Some(&variant!("horno")));
    let items = all.get("topic").and_then(Variant::as_array).unwrap();
    assert_eq!(items[1].get("browseName"), Some(&variant!("nombre")));

    // Con «ALL», un único mensaje con todo.
    let msg = with("readmultiple", &[("payload", variant!("ALL"))]);
    let all = ask(&rt, &mut rx, msg).await;
    assert_eq!(all.get("payload").and_then(Variant::as_array).map(Vec::len), Some(2));
    assert_eq!(all.get("items").and_then(Variant::as_array).map(Vec::len), Some(2));

    // Con un array en el payload se leen esos.
    let msg = with("readmultiple", &[("payload", variant!([server.node("temperatura")]))]);
    rt.send("cliente", msg).await.unwrap();
    let mut pending = 2;
    while pending > 0 {
        let (sink, msg) = next(&mut rx).await;
        match sink.as_str() {
            "datos" => assert_eq!(msg.get("payload"), Some(&variant!(21.5))),
            "otros" => {}
            _ => continue,
        }
        pending -= 1;
    }

    // Tras «clearitems» no queda nada que leer.
    rt.send("cliente", topic("clearitems")).await.unwrap();
    rt.send("cliente", topic("readmultiple")).await.unwrap();
    let error = next_at(&mut rx, "errores").await;
    assert!(error_text(&error).contains("no hay variables"), "{error}");

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_multiple_items() {
    let server = start_server().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "writemultiple", json!({}))).await;

    // Se guardan uno a uno (con tipo o sin él) y se escriben juntos.
    let msg = with(&server.node("contador"), &[("payload", variant!("11"))]);
    rt.send("cliente", msg).await.unwrap();
    let msg = with(
        &format!("{};datatype=Double", server.node("temperatura")),
        &[("payload", variant!(18.5))],
    );
    rt.send("cliente", msg).await.unwrap();
    let reply = ask(&rt, &mut rx, topic("writemultiple")).await;
    assert_eq!(
        reply.get("payload"),
        Some(&variant!([{"value": 0, "name": "Good"}, {"value": 0, "name": "Good"}]))
    );

    // Un array de {nodeId, datatype, value} en el payload.
    let mut trama = variant!({"nodeId": server.node("trama")});
    trama
        .as_object_mut()
        .unwrap()
        .insert("value".into(), Variant::bytes(vec![0, 7, 255]));
    let items = Variant::Array(vec![
        variant!({"nodeId": server.node("nombre"), "datatype": "String", "value": "prensa"}),
        trama,
    ]);
    let reply = ask(&rt, &mut rx, with("writemultiple", &[("payload", items)])).await;
    assert_eq!(reply.get("payload").and_then(Variant::as_array).map(Vec::len), Some(2));

    let read = async |rx: &mut Arrivals, id: &str| {
        let msg = with(&server.node(id), &[("action", variant!("read"))]);
        ask(&rt, rx, msg).await.get("payload").cloned().unwrap()
    };
    assert_eq!(read(&mut rx, "contador").await, variant!(11));
    assert_eq!(read(&mut rx, "temperatura").await, variant!(18.5));
    assert_eq!(read(&mut rx, "nombre").await, variant!("prensa"));
    assert_eq!(read(&mut rx, "trama").await, Variant::bytes(vec![0, 7, 255]));

    // Un valor que no vale para su tipo se rechaza al guardarlo.
    let msg = with(
        &format!("{};datatype=Int32", server.node("contador")),
        &[("payload", variant!("hola"))],
    );
    rt.send("cliente", msg).await.unwrap();
    let error = next_at(&mut rx, "errores").await;
    assert!(error_text(&error).contains("no vale como Int32"), "{error}");

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_all_attributes_with_info() {
    let server = start_server().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "info", json!({}))).await;

    let msg = ask(&rt, &mut rx, topic(&server.node("temperatura"))).await;
    assert_eq!(msg.get("nodeId"), Some(&variant!(server.node("temperatura"))));
    assert_eq!(msg.get("nodeClass"), Some(&variant!(2)));
    assert_eq!(
        msg.get("browseName"),
        Some(&variant!({"namespaceIndex": 0, "name": "temperatura"}))
    );
    assert_eq!(msg.get("value"), Some(&variant!(21.5)));
    assert_eq!(msg.get("dataType"), Some(&variant!("i=11")));
    assert_eq!(msg.get("topic"), Some(&variant!(server.node("temperatura"))));
    // Los atributos que una variable no tiene no aparecen.
    assert_eq!(msg.get("executable"), None);

    rt.send("cliente", topic(&server.node("no-existe")))
        .await
        .unwrap();
    let error = next_at(&mut rx, "errores").await;
    assert!(error_text(&error).contains("BadNodeIdUnknown"), "{error}");

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn calls_methods() {
    let server = start_server().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "method", json!({}))).await;

    let call = |args: Variant| {
        with(
            "metodo",
            &[
                ("objectId", variant!("i=85")),
                ("methodId", variant!(server.node("duplicar"))),
                ("inputArguments", args),
            ],
        )
    };
    let msg = ask(&rt, &mut rx, call(variant!([{"dataType": "Double", "value": "2.5"}]))).await;
    assert_eq!(msg.get("payload"), Some(&variant!(5.0)));
    assert_eq!(
        msg.get("output"),
        Some(&variant!([{"dataType": "Double", "arrayType": "Scalar", "value": 5.0}]))
    );
    assert_eq!(
        msg.get("result").and_then(|r| r.get("statusCode")),
        Some(&variant!({"value": 0, "name": "Good"}))
    );

    // Lo que rechaza el método llega a la salida de errores.
    rt.send("cliente", call(variant!([{"dataType": "String", "value": "x"}])))
        .await
        .unwrap();
    let error = next_at(&mut rx, "errores").await;
    assert!(error_text(&error).contains("devolvió"), "{error}");

    // Una estructura como argumento, con el NodeId de su tipo en typeid.
    let mut msg = call(variant!([{"dataType": "ExtensionObject", "typeid": server.node("Punto"),
        "value": {"x": 4.25, "nombre": "p"}}]));
    msg.set("methodId", server.node("equis")).unwrap();
    let msg = ask(&rt, &mut rx, msg).await;
    assert_eq!(msg.get("payload"), Some(&variant!(4.25)));

    // Una estructura sin el NodeId de su tipo no se sabe construir.
    rt.send("cliente", call(variant!([{"dataType": "ExtensionObject", "value": {}}])))
        .await
        .unwrap();
    let error = next_at(&mut rx, "errores").await;
    assert!(error_text(&error).contains("typeid"), "{error}");

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn monitors_with_deadband() {
    let server = start_server().await;
    // La banda muerta llega como texto, como la puede guardar el editor.
    let extra = json!({"deadbandtype": "a", "deadbandvalue": "5"});
    let (rt, mut rx) = deploy_connected(client_flow(&server, "monitor", extra)).await;

    let msg = with(&server.node("contador"), &[("extra", variant!("no se copia"))]);
    rt.send("cliente", msg).await.unwrap();
    let first = next_at(&mut rx, "datos").await;
    assert_eq!(first.get("payload"), Some(&variant!(7)));
    assert_eq!(first.get("topic"), Some(&variant!(server.node("contador"))));
    assert_eq!(first.get("extra"), None);

    // Un cambio dentro de la banda muerta no avisa; uno mayor, sí.
    server.set("contador", 9_i32);
    tokio::time::sleep(Duration::from_millis(300)).await;
    server.set("contador", 20_i32);
    let next = next_at(&mut rx, "datos").await;
    assert_eq!(next.get("payload"), Some(&variant!(20)));

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn subscribes_to_multiple_items_at_once() {
    let server = start_server().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "subscribe", json!({}))).await;

    let items = variant!([{"nodeId": server.node("contador")}, {"nodeId": server.node("nombre")}]);
    rt.send("cliente", with("multiple", &[("payload", items)]))
        .await
        .unwrap();
    let notice = next_at(&mut rx, "datos").await;
    assert_eq!(notice.get("topic"), Some(&variant!("subscriptionId")));
    let mut seen = Vec::new();
    while seen.len() < 2 {
        let msg = next_at(&mut rx, "datos").await;
        let value = msg.get("payload").and_then(|p| p.get("value")).cloned();
        seen.push((msg.get("topic").cloned().unwrap(), value.unwrap()));
    }
    seen.sort_by_key(|(topic, _)| topic.to_string());
    assert_eq!(
        seen,
        [
            (variant!(server.node("contador")), variant!(7)),
            (variant!(server.node("nombre")), variant!("horno"))
        ]
    );

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn receives_events() {
    let server = start_server().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "events", json!({}))).await;

    let msg = with("i=2253", &[("eventTypeIds", variant!("i=2041"))]);
    rt.send("cliente", msg).await.unwrap();
    // El evento se repite hasta que llega: no hay aviso de que el elemento
    // vigilado ya está listo.
    let event = async {
        loop {
            server.event("horno caliente", 700);
            let arrival = timeout(Duration::from_millis(500), rx.recv()).await;
            match arrival {
                Ok(Some((sink, msg))) if sink == "datos" => return msg,
                Ok(Some((sink, msg))) => assert_ne!(sink, "errores", "{msg}"),
                _ => {}
            }
        }
    };
    let msg = timeout(Duration::from_secs(15), event)
        .await
        .expect("no llegó ningún evento");
    let payload = msg.get("payload").unwrap();
    assert_eq!(payload.get("EventId"), Some(&variant!("0xcafe")));
    assert_eq!(payload.get("_EventId"), Some(&Variant::bytes(vec![0xca, 0xfe])));
    assert_eq!(payload.get("Severity"), Some(&variant!(700)));
    assert_eq!(payload.get("SourceName"), Some(&variant!("Server")));
    assert_eq!(
        payload.get("Message").and_then(|m| m.get("text")),
        Some(&variant!("horno caliente"))
    );
    assert_eq!(msg.get("topic"), Some(&variant!("0xcafe")));

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn disconnects_and_connects_on_request() {
    let server = start_server().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "read", json!({}))).await;

    rt.send("cliente", with("", &[("action", variant!("disconnect"))]))
        .await
        .unwrap();
    let status = next_at(&mut rx, "estados").await;
    assert_eq!(
        status.get("status").and_then(|s| s.get("text")),
        Some(&variant!("disconnected"))
    );

    // Con msg.payload.action también vale.
    let msg = with("", &[("payload", variant!({"action": "connect"}))]);
    rt.send("cliente", msg).await.unwrap();
    loop {
        let status = next_at(&mut rx, "estados").await;
        if status.get("status").and_then(|s| s.get("text")) == Some(&variant!("connected")) {
            break;
        }
    }
    let msg = ask(&rt, &mut rx, topic(&server.node("contador"))).await;
    assert_eq!(msg.get("payload"), Some(&variant!(7)));

    // Cambiar de servidor desde el mensaje no se sabe hacer.
    let msg = with(
        "",
        &[
            ("action", variant!("connect")),
            ("OpcUaEndpoint", variant!({"endpoint": "opc.tcp://otro:4840"})),
        ],
    );
    rt.send("cliente", msg).await.unwrap();
    let error = next_at(&mut rx, "errores").await;
    assert!(error_text(&error).contains("OpcUaEndpoint"), "{error}");

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn registers_nodes_and_reads_history() {
    let server = start_server().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "register", json!({}))).await;

    // register y unregister no envían nada; un payload sin NodeId es un error.
    let ids = variant!([server.node("contador")]);
    rt.send("cliente", with("x", &[("payload", ids.clone())]))
        .await
        .unwrap();
    let msg = with("x", &[("payload", ids), ("action", variant!("unregister"))]);
    rt.send("cliente", msg).await.unwrap();
    rt.send("cliente", with("x", &[("payload", variant!("nada"))]))
        .await
        .unwrap();
    // Lo primero que sale de las dos salidas es ese error.
    let error = loop {
        match next(&mut rx).await {
            (sink, msg) if sink == "datos" || sink == "errores" => {
                assert_eq!(sink, "errores", "{msg}");
                break msg;
            }
            _ => {}
        }
    };
    assert!(error_text(&error).contains("array"), "{error}");

    // El servidor de pruebas no guarda historial: lo dice el statusCode.
    let msg = with(
        &server.node("temperatura"),
        &[
            ("action", variant!("history")),
            ("aggregate", variant!("raw")),
            ("start", variant!(0)),
        ],
    );
    let msg = ask(&rt, &mut rx, msg).await;
    let status = msg.get("payload").and_then(|p| p.get("statusCode")).unwrap();
    assert_ne!(status.get("value"), Some(&variant!(0)), "{msg}");
    assert!(msg.get("payload").and_then(|p| p.get("historyData")).is_some());

    // Sin msg.aggregate no se sabe qué leer.
    let msg = with(&server.node("temperatura"), &[("action", variant!("history"))]);
    rt.send("cliente", msg).await.unwrap();
    let error = next_at(&mut rx, "errores").await;
    assert!(error_text(&error).contains("aggregate"), "{error}");

    rt.shutdown().await;
}

/// Espera a que el estado del cliente tenga ese texto.
async fn wait_status(rx: &mut Arrivals, text: &str) {
    loop {
        let status = next_at(rx, "estados").await;
        if status.get("status").and_then(|s| s.get("text")) == Some(&variant!(text)) {
            return;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_and_writes_structures() {
    let server = start_server().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "read", json!({}))).await;
    let punto = server.node("punto");

    // Con la definición del tipo que da el servidor, la estructura llega
    // como objeto, con los nombres de campo como node-opcua.
    let msg = ask(&rt, &mut rx, topic(&punto)).await;
    assert_eq!(
        msg.get("payload"),
        Some(&variant!({"x": 1.5, "y": -2.0, "nombre": "origen"}))
    );

    // También las estándar, como el estado del servidor (Server.ServerStatus).
    let msg = ask(&rt, &mut rx, topic("i=2256")).await;
    let status = msg.get("payload").unwrap();
    assert_eq!(status.get("state"), Some(&variant!(0)), "{status}");
    assert!(
        status
            .get("buildInfo")
            .is_some_and(|b| b.get("productUri").is_some()),
        "{status}"
    );

    // Se escribe desde un objeto; lo que falta toma el valor por defecto.
    let mut write = with(&punto, &[("payload", variant!({"x": 3, "Nombre": "nuevo"}))]);
    write.set("action", "write").unwrap();
    let msg = ask(&rt, &mut rx, write).await;
    assert_eq!(
        msg.get("payload"),
        Some(&variant!({"value": 0, "name": "Good"}))
    );
    let msg = ask(&rt, &mut rx, topic(&punto)).await;
    assert_eq!(
        msg.get("payload"),
        Some(&variant!({"x": 3.0, "y": 0.0, "nombre": "nuevo"}))
    );

    // Con el tipo en el topic, como node-red-contrib-opcua.
    let typed = format!(
        "{punto};datatype=ExtensionObject;typeId={}",
        server.node("Punto")
    );
    let mut write = with(&typed, &[("payload", variant!({"y": 7, "nombre": "z"}))]);
    write.set("action", "write").unwrap();
    ask(&rt, &mut rx, write).await;
    let msg = ask(&rt, &mut rx, topic(&punto)).await;
    assert_eq!(
        msg.get("payload"),
        Some(&variant!({"x": 0.0, "y": 7.0, "nombre": "z"}))
    );

    // Un campo que no vale para su tipo es un error.
    let mut write = with(&punto, &[("payload", variant!({"x": "mucho"}))]);
    write.set("action", "write").unwrap();
    rt.send("cliente", write).await.unwrap();
    let error = next_at(&mut rx, "errores").await;
    assert!(error_text(&error).contains("campo X"), "{error}");

    // `build` da una estructura con los valores por defecto, en un mensaje
    // nuevo con solo el topic.
    let mut build = with(&server.node("Punto"), &[("extra", variant!(1))]);
    build.set("action", "build").unwrap();
    let msg = ask(&rt, &mut rx, build).await;
    assert_eq!(
        msg.get("payload"),
        Some(&variant!({"x": 0.0, "y": 0.0, "nombre": null}))
    );
    assert_eq!(msg.get("topic"), Some(&variant!(server.node("Punto"))));
    assert_eq!(msg.get("extra"), None);

    // De algo que no es un tipo de datos no se puede construir nada.
    let mut build = topic(&server.node("temperatura"));
    build.set("action", "build").unwrap();
    rt.send("cliente", build).await.unwrap();
    let error = next_at(&mut rx, "errores").await;
    assert!(error_text(&error).contains("definición"), "{error}");

    // Y en las suscripciones.
    let mut subscribe = topic(&punto);
    subscribe.set("action", "subscribe").unwrap();
    rt.send("cliente", subscribe).await.unwrap();
    let changed = loop {
        let msg = next_at(&mut rx, "datos").await;
        if msg.get("topic") == Some(&variant!(punto)) {
            break msg;
        }
    };
    assert_eq!(
        changed.get("payload"),
        Some(&variant!({"x": 0.0, "y": 7.0, "nombre": "z"}))
    );

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_and_writes_files() {
    let server = start_server().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "readfile", json!({}))).await;
    let fichero = server.node("fichero");

    // El servidor da el fichero en bloques de 5 bytes: hay que leer varias veces.
    let msg = ask(&rt, &mut rx, with(&fichero, &[("extra", variant!(1))])).await;
    assert_eq!(
        msg.get("payload"),
        Some(&Variant::bytes(b"hola desde OPC UA".to_vec()))
    );
    assert_eq!(msg.get("extra"), Some(&variant!(1)));

    // Como node-red-contrib-opcua, se escribe desde el principio sin borrar
    // lo que hubiera, y no sale ningún mensaje.
    let mut write = with(&fichero, &[("payload", variant!("ADIÓS"))]);
    write.set("action", "writefile").unwrap();
    rt.send("cliente", write).await.unwrap();
    wait_status(&mut rx, "File written").await;
    assert_eq!(
        *server.file.lock().unwrap(),
        "ADIÓSesde OPC UA".as_bytes().to_vec()
    );

    // O el contenido de un fichero local.
    let local = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("opcua-writefile.txt");
    std::fs::write(&local, b"0123456789-0123456789").unwrap();
    let mut write = with(
        &fichero,
        &[("fileName", variant!(local.to_str().unwrap()))],
    );
    write.set("action", "writefile").unwrap();
    rt.send("cliente", write).await.unwrap();
    wait_status(&mut rx, "File written").await;
    let msg = ask(&rt, &mut rx, topic(&fichero)).await;
    assert_eq!(
        msg.get("payload"),
        Some(&Variant::bytes(b"0123456789-0123456789".to_vec()))
    );

    // Sin nada que escribir, error.
    let mut write = topic(&fichero);
    write.set("action", "writefile").unwrap();
    rt.send("cliente", write).await.unwrap();
    let error = next_at(&mut rx, "errores").await;
    assert!(error_text(&error).contains("nada que escribir"), "{error}");

    // Y un nodo que no es un fichero, también.
    rt.send("cliente", topic(&server.node("temperatura")))
        .await
        .unwrap();
    let error = next_at(&mut rx, "errores").await;
    assert!(error_text(&error).contains("abrir el fichero"), "{error}");

    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn acknowledges_alarms() {
    let server = start_server().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "acknowledge", json!({}))).await;
    let alarma = server.node("alarma");

    // Con el EventId en hexadecimal, como lo da la acción `events`.
    let ack = with(
        &alarma,
        &[("eventId", variant!("CAFE")), ("comment", variant!("visto"))],
    );
    rt.send("cliente", ack).await.unwrap();
    wait_status(&mut rx, &format!("Event: {alarma} acknowledged")).await;
    assert_eq!(
        server.acks.lock().unwrap().last(),
        Some(&(vec![0xca, 0xfe], "visto".to_string()))
    );

    // O leyéndolo de la variable de msg.conditionId.
    let ack = with(&alarma, &[("conditionId", variant!(server.node("alarma-evento")))]);
    rt.send("cliente", ack).await.unwrap();
    wait_status(&mut rx, &format!("Event: {alarma} acknowledged")).await;
    assert_eq!(
        server.acks.lock().unwrap().last(),
        Some(&(vec![0xbe, 0xef], String::new()))
    );

    // Sin EventId no se puede.
    rt.send("cliente", topic(&alarma)).await.unwrap();
    let error = next_at(&mut rx, "errores").await;
    assert!(error_text(&error).contains("EventId"), "{error}");

    // Si ya está reconocida, no se llama al método.
    server.set("alarma-reconocida-id", true);
    let ack = with(&alarma, &[("eventId", Variant::bytes(vec![1, 2]))]);
    rt.send("cliente", ack).await.unwrap();
    wait_status(&mut rx, &format!("Event: {alarma} already acknowledged")).await;
    assert_eq!(server.acks.lock().unwrap().len(), 2);

    rt.shutdown().await;
}

/// El cable entre el cliente y el servidor: un reenviador de TCP que se puede
/// cortar de golpe, o dejar mudo como si se desenchufara.
struct Cable {
    port: u16,
    /// El puerto del servidor; `None` si no hay nadie (rechaza conexiones).
    server: Arc<tokio::sync::watch::Sender<Option<u16>>>,
    /// Mientras sea `true`, los bytes se quedan retenidos, sin cerrar nada.
    silent: Arc<tokio::sync::watch::Sender<bool>>,
}

impl Cable {
    async fn new() -> Self {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
        use tokio::sync::watch;

        async fn pump(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, mut silent: watch::Receiver<bool>) {
            let mut buf = vec![0; 64 * 1024];
            while let Ok(n) = from.read(&mut buf).await {
                if silent.wait_for(|s| !s).await.is_err() || n == 0 || to.write_all(&buf[..n]).await.is_err() {
                    return;
                }
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = Arc::new(watch::channel(None::<u16>).0);
        let silent = Arc::new(watch::channel(false).0);
        let (target, quiet) = (server.clone(), silent.clone());
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let (mut target, mut quiet) = (target.subscribe(), quiet.subscribe());
                tokio::spawn(async move {
                    if quiet.wait_for(|s| !s).await.is_err() {
                        return;
                    }
                    let Some(port) = *target.borrow_and_update() else { return };
                    let Ok(server) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await else {
                        return;
                    };
                    let ((cr, cw), (sr, sw)) = (client.into_split(), server.into_split());
                    tokio::select! {
                        _ = pump(cr, sw, quiet.clone()) => {}
                        _ = pump(sr, cw, quiet) => {}
                        // Cambiar de servidor corta las conexiones que había.
                        _ = target.changed() => {}
                    }
                });
            }
        });
        Cable { port, server, silent }
    }

    /// Corta las conexiones que haya y, desde ahora, lleva a ese puerto.
    fn plug(&self, port: Option<u16>) {
        self.server.send_replace(port);
    }

    fn silence(&self, silent: bool) {
        self.silent.send_replace(silent);
    }
}

/// Un servidor detrás de un cable, ya enchufado.
async fn start_behind_cable() -> (Cable, Server, u16) {
    let cable = Cable::new().await;
    let (server, port) = start_server_behind(Some(cable.port), |b| b).await;
    cable.plug(Some(port));
    (cable, server, port)
}

/// Como `wait_status`, con más margen: un corte sin aviso tarda en notarse.
async fn wait_status_long(rx: &mut Arrivals, text: &str) {
    timeout(Duration::from_secs(75), async {
        loop {
            let (sink, msg) = rx.recv().await.expect("canal cerrado");
            if is_status(&sink, &msg, text) {
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("el estado no pasó a «{text}»"));
}

fn is_status(sink: &str, msg: &Msg, text: &str) -> bool {
    sink == "estados" && msg.get("status").and_then(|s| s.get("text")) == Some(&variant!(text))
}

/// Espera a que lleguen dos cosas, en cualquier orden.
async fn wait_both(
    rx: &mut Arrivals,
    first: impl Fn(&str, &Msg) -> bool,
    second: impl Fn(&str, &Msg) -> bool,
) {
    let (mut a, mut b) = (false, false);
    timeout(Duration::from_secs(75), async {
        while !(a && b) {
            let (sink, msg) = rx.recv().await.expect("canal cerrado");
            a |= first(&sink, &msg);
            b |= second(&sink, &msg);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("llegó lo primero: {a}; lo segundo: {b}"));
}

/// Espera a que salga por la salida de datos un mensaje con ese payload.
async fn wait_payload(rx: &mut Arrivals, payload: Variant) -> Msg {
    timeout(Duration::from_secs(40), async {
        loop {
            let (sink, msg) = rx.recv().await.expect("canal cerrado");
            if sink == "datos" && msg.get("payload") == Some(&payload) {
                return msg;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no llegó {payload}"))
}

/// Espera a que vuelva la conexión y llegue otra vez el valor que tenía la
/// variable. Hasta entonces no se puede cambiar: el servidor de pruebas pierde
/// un cambio que llegue entre que lee el valor inicial y apunta el elemento.
async fn wait_resubscribed(rx: &mut Arrivals, current: i32) {
    let value = |sink: &str, msg: &Msg| sink == "datos" && msg.get("payload") == Some(&variant!(current));
    wait_both(rx, value, |sink, msg| is_status(sink, msg, "connected")).await;
}

/// Suscribe el cliente a `contador` y espera su primer valor.
async fn subscribe_counter(rt: &Runtime, rx: &mut Arrivals, server: &Server) {
    rt.send("cliente", with(&server.node("contador"), &[("action", variant!("subscribe"))]))
        .await
        .unwrap();
    wait_payload(rx, variant!(7)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn recovers_when_the_server_restarts() {
    let (cable, server, _) = start_behind_cable().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "read", json!({}))).await;
    subscribe_counter(&rt, &mut rx, &server).await;

    // Se cae: el estado lo dice, y lo que llega mientras tanto falla en el
    // momento, sin esperar a que vuelva.
    cable.plug(None);
    let node = server.node("contador");
    drop(server);
    wait_status_long(&mut rx, "disconnected").await;
    rt.send("cliente", topic(&node)).await.unwrap();
    let error = timeout(Duration::from_secs(3), next_at(&mut rx, "errores")).await.unwrap();
    assert!(error_text(&error).contains("no hay sesión"), "{error}");
    assert_eq!(error.get("status"), Some(&variant!("disconnected")));

    // Vuelve otro que no sabe nada de la sesión ni de la suscripción.
    let (server, port) = start_server_behind(Some(cable.port), |b| b).await;
    server.set("contador", 20_i32);
    cable.plug(Some(port));
    wait_status_long(&mut rx, "connected").await;
    wait_payload(&mut rx, variant!(20)).await;
    server.set("contador", 21_i32);
    wait_payload(&mut rx, variant!(21)).await;

    // La suscripción nueva se puede anular como la primera.
    rt.send("cliente", with(&node, &[("action", variant!("unsubscribe"))])).await.unwrap();
    let msg = ask(&rt, &mut rx, topic(&server.node("nombre"))).await;
    assert_eq!(msg.get("payload"), Some(&variant!("horno")));
    server.set("contador", 22_i32);
    let extra = timeout(Duration::from_millis(500), next_at(&mut rx, "datos")).await;
    assert!(extra.is_err(), "sigue suscrito: {extra:?}");
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn keeps_the_subscription_after_a_short_cut() {
    let (cable, server, port) = start_behind_cable().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "read", json!({}))).await;
    subscribe_counter(&rt, &mut rx, &server).await;

    for (before, value) in [(7_i32, 30_i32), (30, 31)] {
        cable.plug(Some(port));
        wait_status_long(&mut rx, "disconnected").await;
        wait_resubscribed(&mut rx, before).await;
        server.set("contador", value);
        wait_payload(&mut rx, variant!(value)).await;
        // Llega una sola vez: no quedan suscripciones repetidas.
        let extra = timeout(Duration::from_millis(1500), async {
            loop {
                let msg = next_at(&mut rx, "datos").await;
                if msg.get("payload") != Some(&variant!(value)) {
                    return msg;
                }
            }
        })
        .await;
        assert!(extra.is_err(), "llegó {extra:?}");
    }
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn notices_a_silent_cut() {
    let (cable, server, _) = start_behind_cable().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "read", json!({}))).await;
    subscribe_counter(&rt, &mut rx, &server).await;

    // Nadie cierra la conexión, y hay una lectura a medias: falla cuando el
    // cliente da el corte por hecho, no cuando se rinde el sistema.
    cable.silence(true);
    rt.send("cliente", topic(&server.node("nombre"))).await.unwrap();
    // El estado y el error llegan en cualquier orden.
    wait_both(&mut rx, |sink, _| sink == "errores", |sink, msg| is_status(sink, msg, "disconnected")).await;

    cable.silence(false);
    wait_resubscribed(&mut rx, 7).await;
    server.set("contador", 40_i32);
    wait_payload(&mut rx, variant!(40)).await;
    rt.shutdown().await;
}

/// Mientras dura el corte los intentos se quedan sin respuesta: cada uno tiene
/// un límite, y después se prueba otra vez.
#[tokio::test(flavor = "multi_thread")]
async fn keeps_trying_during_a_long_silent_cut() {
    let (cable, server, port) = start_behind_cable().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "read", json!({}))).await;
    subscribe_counter(&rt, &mut rx, &server).await;

    // Se corta y, al reconectar, nadie contesta.
    cable.silence(true);
    cable.plug(Some(port));
    wait_status_long(&mut rx, "disconnected").await;
    wait_status_long(&mut rx, "connecting").await;

    cable.silence(false);
    wait_resubscribed(&mut rx, 7).await;
    server.set("contador", 50_i32);
    wait_payload(&mut rx, variant!(50)).await;
    let msg = ask(&rt, &mut rx, topic(&server.node("nombre"))).await;
    assert_eq!(msg.get("payload"), Some(&variant!("horno")));
    rt.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn retries_subscriptions_until_the_variable_is_back() {
    let (cable, server, _) = start_behind_cable().await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "subscribe", json!({}))).await;
    subscribe_counter(&rt, &mut rx, &server).await;
    rt.send("cliente", topic(&server.node("nombre"))).await.unwrap();
    wait_payload(&mut rx, variant!("horno")).await;

    // Vuelve sin `contador`: se avisa, y lo demás sigue funcionando.
    cable.plug(None);
    drop(server);
    let (server, port) = start_server_behind(Some(cable.port), |b| b).await;
    let node = NodeId::new(server.ns, "contador");
    let manager = server.handle.node_managers().get_of_type::<SimpleNodeManager>().unwrap();
    manager.address_space().write().delete(&node, true);
    cable.plug(Some(port));
    let error = timeout(Duration::from_secs(40), async {
        loop {
            let (sink, msg) = rx.recv().await.unwrap();
            if sink == "errores" {
                return msg;
            }
        }
    })
    .await
    .expect("nadie avisó de la suscripción perdida");
    assert!(error_text(&error).contains("contador"), "{error}");
    wait_status_long(&mut rx, "connected (1 subscription pending)").await;
    server.set("nombre", UAString::from("prensa"));
    wait_payload(&mut rx, variant!("prensa")).await;

    // Cuando aparece, se suscribe solo.
    let mut variable = Variable::new(&node, "contador", "Contador", 60_i32);
    variable.set_access_level(AccessLevel::CURRENT_READ);
    variable.set_user_access_level(AccessLevel::CURRENT_READ);
    manager
        .address_space()
        .write()
        .add_variables(vec![variable], &NodeId::new(server.ns, "carpeta"));
    let value = |sink: &str, msg: &Msg| sink == "datos" && msg.get("payload") == Some(&variant!(60));
    wait_both(&mut rx, value, |sink, msg| is_status(sink, msg, "connected")).await;
    rt.shutdown().await;
}

/// El servidor olvida la sesión sin cerrar la conexión: la red va bien, pero
/// todo lo que se pide falla.
#[tokio::test(flavor = "multi_thread")]
async fn opens_a_new_session_if_the_server_forgets_it() {
    let (server, _) = start_server_behind(None, |b| b.max_session_timeout_ms(2000)).await;
    let (rt, mut rx) = deploy_connected(client_flow(&server, "read", json!({}))).await;
    wait_status_long(&mut rx, "disconnected").await;
    wait_status_long(&mut rx, "connected").await;
    let msg = ask(&rt, &mut rx, topic(&server.node("contador"))).await;
    assert_eq!(msg.get("payload"), Some(&variant!(7)));
    rt.shutdown().await;
}
