//! Una cola de fotos en disco que se sube a una API, con datos inventados: las
//! piezas (`Buffer`, `fs`, variables de la pestaña, fechas, `multipart` y las
//! respuestas de `http request`) funcionan juntas.
#![cfg(all(unix, feature = "http"))]

mod common;

use std::fs;
use std::path::PathBuf;

use common::{Arrivals, free_port, next, registry};
use ferrored::nodes::function::{self, FsRoot, FunctionSettings};
use ferrored::{Flow, Msg, Runtime, Variant, variant};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const SAVE: &str = "
    const nombre = `cola/${String(msg.pieza).padStart(4, '0')}`;
    for (const lado of ['izquierda', 'derecha']) {
        fs.writeFileSync(`${nombre}-${lado}.jpg`, msg.payload[lado], { flush: true });
    }
    const hora = new Date(msg.hora).toLocaleString('es-ES', { hour12: false, timeZone: 'Europe/Madrid' });
    fs.writeFileSync(`${nombre}.tmp`, JSON.stringify({ pieza: msg.pieza, hora, intentos: 0 }), { mode: 0o600 });
    fs.renameSync(`${nombre}.tmp`, `${nombre}.json`);
    return { payload: fs.readdirSync('cola').length };";

const PREPARE: &str = "
    const pendientes = fs.readdirSync('cola').filter((nombre) => nombre.endsWith('.json'));
    if (pendientes.length === 0) return { payload: 'vacía' };
    msg.nombre = `cola/${pendientes[0].slice(0, -5)}`;
    msg.ficha = JSON.parse(fs.readFileSync(`${msg.nombre}.json`, 'utf8'));
    msg.payload = { pieza: msg.ficha.pieza, hora: msg.ficha.hora };
    for (const lado of ['izquierda', 'derecha']) {
        msg.payload[lado] = {
            value: fs.readFileSync(`${msg.nombre}-${lado}.jpg`),
            options: { filename: `${lado}.jpg`, contentType: 'image/jpeg' },
        };
    }
    msg.url ??= env.get('API') + '/fotos';
    msg.headers = { 'content-type': 'multipart/form-data', 'x-api-key': env.get('CLAVE') };
    return [null, msg];";

const CHECK: &str = "
    const ficheros = ['.json', '-izquierda.jpg', '-derecha.jpg'].map((final) => msg.nombre + final);
    if (msg.statusCode === 201) {
        ficheros.forEach((fichero) => fs.unlinkSync(fichero));
    } else if (msg.statusCode === 400) {
        fs.mkdirSync('rechazadas', { recursive: true });
        ficheros.forEach((fichero) => fs.renameSync(fichero, fichero.replace('cola/', 'rechazadas/')));
    } else {
        msg.ficha.intentos += 1;
        fs.writeFileSync(ficheros[0], JSON.stringify(msg.ficha));
    }
    msg.payload = `${msg.statusCode} ${msg.payload} ${msg.ficha.pieza} ${msg.ficha.intentos}`;
    return msg;";

fn flow(port: u16) -> Value {
    let function = |id: &str, func: &str, wires: Value| {
        json!({"id": id, "type": "function", "z": "tab", "func": func, "initialize": "fs.mkdirSync('cola', { recursive: true });",
            "outputs": wires.as_array().unwrap().len(), "libs": [{"var": "fs", "module": "fs"}], "wires": wires})
    };
    json!([
        {"id": "tab", "type": "tab", "label": "Fotos", "credentials": {"CLAVE": "de-mentira"}, "env": [
            {"name": "API", "type": "str", "value": format!("http://127.0.0.1:{port}")},
            {"name": "CLAVE", "type": "cred"}
        ]},
        function("guardar", SAVE, json!([["fin"]])),
        function("preparar", PREPARE, json!([["fin"], ["subir"]])),
        {"id": "subir", "type": "http request", "z": "tab", "method": "POST", "ret": "txt", "url": "", "senderr": true, "wires": [["comprobar"]]},
        function("comprobar", CHECK, json!([["fin"]])),
        {"id": "catch", "type": "catch", "z": "tab", "scope": null, "wires": [["fallo"]]},
        {"id": "fin", "type": "sink", "z": "tab", "wires": []},
        {"id": "fallo", "type": "sink", "z": "tab", "wires": []}
    ])
}

/// Una API que contesta con estos códigos, uno por petición, y deja lo recibido
/// en el canal: cabeceras y cuerpo.
async fn api(statuses: &'static [u16]) -> (u16, UnboundedReceiver<(String, Vec<u8>)>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = unbounded_channel();
    tokio::spawn(async move {
        for status in statuses {
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut data = Vec::new();
            let head = loop {
                assert_ne!(tcp.read_buf(&mut data).await.unwrap(), 0);
                if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let headers = String::from_utf8(data[..head].to_vec()).unwrap();
            let length = headers
                .lines()
                .find_map(|l| l.strip_prefix("content-length: "));
            let length: usize = length.unwrap().parse().unwrap();
            while data.len() < head + length {
                assert_ne!(tcp.read_buf(&mut data).await.unwrap(), 0);
            }
            let reply =
                format!("HTTP/1.1 {status} X\r\nconnection: close\r\ncontent-length: 2\r\n\r\nok");
            tcp.write_all(reply.as_bytes()).await.unwrap();
            tx.send((headers, data.split_off(head))).unwrap();
        }
    });
    (port, rx)
}

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Folder {
    fn list(&self, name: &str) -> Vec<String> {
        let entries = fs::read_dir(self.0.join(name)).unwrap();
        let mut names: Vec<_> = entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

/// Un JPEG de mentira: la cabecera de verdad y todos los bytes posibles detrás.
fn photo(seed: u8) -> Vec<u8> {
    let noise = (0..300_000u32).map(|i| (i % 251) as u8 ^ seed);
    [0xff, 0xd8, 0xff, 0xe0]
        .into_iter()
        .chain(noise)
        .chain([0xff, 0xd9])
        .collect()
}

fn deploy(folder: &Folder, port: u16) -> (Runtime, Arrivals) {
    let (mut registry, rx) = registry();
    let fs = Some(FsRoot::open(&folder.0).unwrap());
    function::register(
        &mut registry,
        FunctionSettings {
            fs,
            ..Default::default()
        },
    );
    (
        Runtime::start(
            &Flow::from_json(&flow(port).to_string()).unwrap(),
            &registry,
        )
        .unwrap(),
        rx,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn photos_wait_on_disk_until_the_api_accepts_them() {
    let folder =
        Folder(std::env::temp_dir().join(format!("ferrored-fotos-{}", std::process::id())));
    let _ = fs::remove_dir_all(&folder.0);
    fs::create_dir_all(&folder.0).unwrap();
    let (port, mut seen) = api(&[500, 401, 201, 400]).await;
    let (rt, mut rx) = deploy(&folder, port);

    for (piece, seed) in [(7, 1), (12, 2)] {
        let mut photos = variant!({});
        let sides = photos.as_object_mut().unwrap();
        sides.insert("izquierda".into(), Variant::bytes(photo(seed)));
        sides.insert("derecha".into(), Variant::bytes(photo(seed + 100)));
        let mut msg = Msg::with_payload(photos);
        msg.set("pieza", piece).unwrap();
        msg.set("hora", 1_767_182_400_000_i64).unwrap();
        rt.send("guardar", msg).await.unwrap();
        next(&mut rx).await;
    }
    assert_eq!(folder.list("cola").len(), 6);
    rt.shutdown().await;

    // Lo pendiente sigue ahí después de reiniciar.
    let (rt, mut rx) = deploy(&folder, port);
    for (expected, seed) in [
        ("500 ok 7 1", 1),
        ("401 ok 7 2", 1),
        ("201 ok 7 2", 1),
        ("400 ok 12 0", 2),
    ] {
        rt.send("preparar", Msg::new()).await.unwrap();
        let (sink, msg) = next(&mut rx).await;
        assert_eq!(
            (sink.as_str(), msg.get("payload")),
            ("fin", Some(&variant!(expected)))
        );

        let (headers, body) = seen.recv().await.unwrap();
        assert!(headers.starts_with("POST /fotos HTTP/1.1\r\n"), "{headers}");
        assert!(headers.contains("x-api-key: de-mentira\r\n"), "{headers}");
        let holds = |part: &[u8]| body.windows(part.len()).any(|window| window == part);
        assert!(
            holds(b"name=\"hora\"\r\n\r\n31/12/2025, 13:00:00\r\n"),
            "{expected}"
        );
        for (side, seed) in [("izquierda", seed), ("derecha", seed + 100)] {
            let head = format!(
                "name=\"{side}\"; filename=\"{side}.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n"
            );
            assert!(
                holds(&[head.as_bytes(), &photo(seed), b"\r\n"].concat()),
                "{expected}: {side}"
            );
        }
    }
    assert!(folder.list("cola").is_empty());
    assert_eq!(
        folder.list("rechazadas"),
        ["0012-derecha.jpg", "0012-izquierda.jpg", "0012.json"]
    );
    assert_eq!(
        fs::read(folder.0.join("rechazadas/0012-derecha.jpg")).unwrap(),
        photo(102)
    );

    rt.send("preparar", Msg::new()).await.unwrap();
    assert_eq!(
        next(&mut rx).await.1.get("payload"),
        Some(&variant!("vacía"))
    );

    // Sin conexión, el error llega al catch y la foto se queda en la cola.
    for name in folder.list("rechazadas") {
        fs::rename(
            folder.0.join("rechazadas").join(&name),
            folder.0.join("cola").join(&name),
        )
        .unwrap();
    }
    let mut msg = Msg::new();
    msg.set("url", format!("http://127.0.0.1:{}/", free_port()))
        .unwrap();
    rt.send("preparar", msg).await.unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(
        (sink.as_str(), msg.get("ficha.pieza")),
        ("fallo", Some(&variant!(12)))
    );
    assert_eq!(folder.list("cola").len(), 3);
    rt.shutdown().await;
}
