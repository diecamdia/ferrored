//! Un servidor OPC UA de juguete para probar `examples/opcua.json`, hecho
//! con el servidor de ejemplo de async-opcua.
//!
//! `cargo run --example servidor_opcua` y, en otra terminal,
//! `cargo run -- examples/opcua.json`.
//!
//! Escucha en opc.tcp://localhost:4840/ sin seguridad y publica, en la
//! carpeta Objects/Planta (espacio de nombres 2): `temperatura` (Double, va
//! cambiando), `contador` (Int32, sube cada segundo) y `consigna` (Double,
//! escribible).

use std::time::Duration;

use opcua::crypto::SecurityPolicy;
use opcua::nodes::AccessLevel;
use opcua::server::ServerBuilder;
use opcua::server::address_space::Variable;
use opcua::server::diagnostics::NamespaceMetadata;
use opcua::server::node_manager::memory::{SimpleNodeManager, simple_node_manager};
use opcua::types::{DataValue, MessageSecurityMode, NodeId};

const NS_URI: &str = "urn:ferrored:planta";

#[tokio::main]
async fn main() {
    let (server, handle) = ServerBuilder::new()
        .application_name("planta de ejemplo")
        .application_uri("urn:ferrored:planta-servidor")
        .product_uri("urn:ferrored:planta-servidor")
        .host("localhost")
        .port(4840)
        .discovery_urls(vec!["opc.tcp://localhost:4840/".to_string()])
        .pki_dir(std::env::temp_dir().join("ferrored-pki-servidor"))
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
            "planta",
        ))
        .build()
        .expect("configuración del servidor");

    let manager = handle
        .node_managers()
        .get_of_type::<SimpleNodeManager>()
        .unwrap();
    let ns = handle.get_namespace_index(NS_URI).unwrap();
    let (temperatura, contador) = (NodeId::new(ns, "temperatura"), NodeId::new(ns, "contador"));
    {
        let mut space = manager.address_space().write();
        let carpeta = NodeId::new(ns, "planta");
        space.add_folder(&carpeta, "Planta", "Planta", &NodeId::objects_folder_id());
        let mut consigna = Variable::new(
            &NodeId::new(ns, "consigna"),
            "consigna",
            "Consigna",
            20.0_f64,
        );
        consigna.set_access_level(AccessLevel::CURRENT_READ | AccessLevel::CURRENT_WRITE);
        consigna.set_user_access_level(AccessLevel::CURRENT_READ | AccessLevel::CURRENT_WRITE);
        space.add_variables(
            vec![
                Variable::new(&temperatura, "temperatura", "Temperatura", 20.0_f64),
                Variable::new(&contador, "contador", "Contador", 0_i32),
                consigna,
            ],
            &carpeta,
        );
    }

    let subscriptions = handle.subscriptions().clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        // El contador da la vuelta al llegar a i32::MAX en vez de entrar en pánico.
        let mut n: i32 = 0;
        loop {
            tick.tick().await;
            let t = 20.0 + 2.0 * (f64::from(n) / 5.0).sin();
            let t = (t * 100.0).round() / 100.0;
            let values = [
                (&temperatura, None, DataValue::new_now(t)),
                (&contador, None, DataValue::new_now(n)),
            ];
            let _ = manager.set_values(&subscriptions, values.into_iter());
            n = n.wrapping_add(1);
        }
    });

    let stop = handle.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        stop.cancel();
    });
    println!("Servidor OPC UA en opc.tcp://localhost:4840/ (Ctrl-C para parar)");
    server.run().await.expect("servidor OPC UA");
}
