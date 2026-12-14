//! Nodos `file` y `file in` contra ficheros reales en un directorio temporal.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{Arrivals, deploy, try_deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use serde_json::{Value, json};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(5);

/// Directorio temporal propio de cada test, que se borra al terminar.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("ferrored-file-{:016x}", fastrand::u64(..)));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn file(&self, name: &str) -> String {
        self.path(name).to_string_lossy().into_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn next(rx: &mut Arrivals) -> (String, Msg) {
    timeout(WAIT, rx.recv())
        .await
        .expect("no llegó ningún mensaje")
        .expect("canal cerrado")
}

async fn quiet(rx: &mut Arrivals) {
    let extra = timeout(Duration::from_millis(300), rx.recv()).await;
    assert!(extra.is_err(), "llegó un mensaje inesperado: {extra:?}");
}

/// Un nodo «n» con la configuración dada, conectado a «out», y un catch que
/// lleva a «errores».
fn deploy_node(node: Value) -> (Runtime, Arrivals) {
    deploy(flow(node))
}

fn flow(mut node: Value) -> Value {
    node["id"] = json!("n");
    node["z"] = json!("tab");
    node["wires"] = json!([["out"]]);
    json!([
        {"id": "tab", "type": "tab"},
        node,
        {"id": "c", "type": "catch", "z": "tab", "scope": null, "wires": [["errores"]]},
        {"id": "out", "type": "sink", "z": "tab", "wires": []},
        {"id": "errores", "type": "sink", "z": "tab", "wires": []}
    ])
}

async fn send(rt: &Runtime, msg: Msg) {
    rt.send("n", msg).await.unwrap();
}

fn payload(value: impl Into<Variant>) -> Msg {
    Msg::with_payload(value)
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

// ------------------------------------------------------------------ file

#[tokio::test]
async fn file_overwrites_with_config_as_exported_by_node_red() {
    let tmp = TempDir::new();
    let name = tmp.file("sub/dir/salida.txt");
    // Booleanos como cadenas, como los puede guardar el editor.
    let (rt, mut rx) = deploy_node(json!({
        "type": "file", "name": "", "filename": name, "filenameType": "str",
        "appendNewline": "true", "createDir": "true", "overwriteFile": "true", "encoding": "none"
    }));

    send(&rt, payload("primero")).await;
    let (to, msg) = next(&mut rx).await;
    assert_eq!(to, "out");
    assert_eq!(msg.get("filename"), Some(&variant!(name.clone())));
    assert_eq!(msg.get("payload"), Some(&variant!("primero")));

    send(&rt, payload("ñandú")).await;
    next(&mut rx).await;
    assert_eq!(read(&tmp.path("sub/dir/salida.txt")), "ñandú\n".as_bytes());
}

#[tokio::test]
async fn file_appends_text_numbers_and_json() {
    let tmp = TempDir::new();
    let name = tmp.file("log.txt");
    let (rt, mut rx) = deploy_node(json!({
        "type": "file", "filename": name, "filenameType": "str",
        "appendNewline": true, "createDir": false, "overwriteFile": "false", "encoding": "utf8"
    }));

    for value in [
        variant!("hola"),
        variant!(42),
        variant!(true),
        variant!({"a": [1, null]}),
        Variant::Null,
    ] {
        send(&rt, payload(value)).await;
        next(&mut rx).await;
    }
    assert_eq!(
        read(&tmp.path("log.txt")),
        b"hola\n42\ntrue\n{\"a\":[1,null]}\nnull\n"
    );
}

#[tokio::test]
async fn file_writes_bytes_untouched_without_newline() {
    let tmp = TempDir::new();
    let name = tmp.file("datos.bin");
    let (rt, mut rx) = deploy_node(json!({
        "type": "file", "filename": name, "filenameType": "str",
        "appendNewline": true, "overwriteFile": "false", "encoding": "none"
    }));

    let data: &'static [u8] = &[0, 255, 10, 13, 128];
    send(&rt, payload(Variant::bytes(data))).await;
    next(&mut rx).await;
    send(&rt, payload(Variant::bytes(data))).await;
    next(&mut rx).await;
    assert_eq!(read(&tmp.path("datos.bin")), [data, data].concat());
}

#[tokio::test]
async fn file_skips_newline_on_last_part_of_a_string_sequence() {
    let tmp = TempDir::new();
    let name = tmp.file("partes.txt");
    let (rt, mut rx) = deploy_node(json!({
        "type": "file", "filename": name, "filenameType": "str",
        "appendNewline": true, "overwriteFile": "false"
    }));

    for (i, text) in ["a", "b", "c"].iter().enumerate() {
        let mut msg = payload(*text);
        msg.set(
            "parts",
            variant!({"index": i, "count": 3, "type": "string", "ch": "\n", "id": "x"}),
        )
        .unwrap();
        send(&rt, msg).await;
        next(&mut rx).await;
    }
    assert_eq!(read(&tmp.path("partes.txt")), b"a\nb\nc");
}

#[tokio::test]
async fn file_takes_filename_from_msg_and_from_legacy_config() {
    let tmp = TempDir::new();
    // Con filenameType «msg».
    let (rt, mut rx) = deploy_node(json!({
        "type": "file", "filename": "destino", "filenameType": "msg",
        "appendNewline": false, "overwriteFile": "true"
    }));
    let mut msg = payload("uno");
    msg.set("destino", tmp.file("uno.txt")).unwrap();
    send(&rt, msg).await;
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("filename"), Some(&variant!(tmp.file("uno.txt"))));
    assert_eq!(read(&tmp.path("uno.txt")), b"uno");
    rt.shutdown().await;

    // Flujos anteriores a Node-RED 3: sin filenameType y sin nombre, usa msg.filename.
    let (rt, mut rx) = deploy_node(json!({
        "type": "file", "filename": "", "appendNewline": false, "overwriteFile": true
    }));
    let mut msg = payload("dos");
    msg.set("filename", tmp.file("dos.txt")).unwrap();
    send(&rt, msg).await;
    next(&mut rx).await;
    assert_eq!(read(&tmp.path("dos.txt")), b"dos");

    // Sin nombre de fichero no escribe ni envía nada.
    send(&rt, payload("tres")).await;
    quiet(&mut rx).await;
}

#[tokio::test]
async fn file_without_payload_writes_nothing() {
    let tmp = TempDir::new();
    let (rt, mut rx) = deploy_node(json!({
        "type": "file", "filename": tmp.file("nada.txt"), "filenameType": "str",
        "appendNewline": true, "overwriteFile": "true"
    }));
    send(&rt, Msg::new()).await;
    quiet(&mut rx).await;
    assert!(!tmp.path("nada.txt").exists());
}

#[tokio::test]
async fn file_encodes_text() {
    let tmp = TempDir::new();
    let cases = [
        ("latin1", "ñá", vec![0xf1, 0xe1]),
        ("ucs2", "hé", vec![b'h', 0, 0xe9, 0]),
        ("base64", "aG9sYQ==", b"hola".to_vec()),
        ("hex", "00ff10zz", vec![0x00, 0xff, 0x10]),
        ("ascii", "añ", vec![b'a', b'?']),
    ];
    for (encoding, text, expected) in cases {
        let name = tmp.file(&format!("{encoding}.txt"));
        let (rt, mut rx) = deploy_node(json!({
            "type": "file", "filename": name, "filenameType": "str",
            "appendNewline": false, "overwriteFile": "true", "encoding": encoding
        }));
        send(&rt, payload(text)).await;
        next(&mut rx).await;
        assert_eq!(
            std::fs::read(&name).unwrap(),
            expected,
            "codificación {encoding}"
        );
        rt.shutdown().await;
    }
}

#[tokio::test]
async fn file_encoding_set_by_msg() {
    let tmp = TempDir::new();
    let name = tmp.file("msg.txt");
    let (rt, mut rx) = deploy_node(json!({
        "type": "file", "filename": name, "filenameType": "str",
        "appendNewline": false, "overwriteFile": "false", "encoding": "setbymsg"
    }));
    let mut msg = payload("é");
    msg.set("encoding", "latin1").unwrap();
    send(&rt, msg).await;
    next(&mut rx).await;
    // Sin msg.encoding, UTF-8.
    send(&rt, payload("é")).await;
    next(&mut rx).await;
    assert_eq!(
        read(&tmp.path("msg.txt")),
        [&[0xe9][..], "é".as_bytes()].concat()
    );

    // Una codificación desconocida llega al catch.
    let mut msg = payload("x");
    msg.set("encoding", "klingon").unwrap();
    send(&rt, msg).await;
    let (to, msg) = next(&mut rx).await;
    assert_eq!(to, "errores");
    let text = msg.get("error.message").and_then(Variant::as_str).unwrap();
    assert!(text.contains("klingon"), "{text}");
}

#[tokio::test]
async fn file_deletes() {
    let tmp = TempDir::new();
    let name = tmp.file("borrar.txt");
    std::fs::write(&name, "x").unwrap();
    let (rt, mut rx) = deploy_node(json!({
        "type": "file", "filename": name, "filenameType": "str",
        "appendNewline": true, "overwriteFile": "delete"
    }));
    send(&rt, payload("da igual")).await;
    let (to, msg) = next(&mut rx).await;
    assert_eq!(to, "out");
    assert_eq!(msg.get("filename"), Some(&variant!(name.clone())));
    assert!(!Path::new(&name).exists());

    // Borrar un fichero que no existe es un error.
    send(&rt, payload("otra vez")).await;
    let (to, msg) = next(&mut rx).await;
    assert_eq!(to, "errores");
    let text = msg.get("error.message").and_then(Variant::as_str).unwrap();
    assert!(text.starts_with("no se pudo borrar el fichero"), "{text}");
    assert_eq!(msg.get("filename"), Some(&variant!(name)));
}

#[tokio::test]
async fn file_write_error_reaches_catch() {
    let tmp = TempDir::new();
    // El directorio no existe y no se pide crearlo.
    let name = tmp.file("no/existe.txt");
    let (rt, mut rx) = deploy_node(json!({
        "type": "file", "filename": name, "filenameType": "str",
        "appendNewline": true, "createDir": false, "overwriteFile": "true"
    }));
    send(&rt, payload("x")).await;
    let (to, msg) = next(&mut rx).await;
    assert_eq!(to, "errores");
    let text = msg.get("error.message").and_then(Variant::as_str).unwrap();
    assert!(text.starts_with("no se pudo escribir el fichero"), "{text}");
    assert_eq!(msg.get("error.source.id"), Some(&variant!("n")));
    quiet(&mut rx).await;
}

#[tokio::test]
async fn file_rejects_unsupported_config() {
    for node in [
        json!({"type": "file", "filename": "x", "filenameType": "str", "overwriteFile": "truncate"}),
        json!({"type": "file", "filename": "x", "filenameType": "str", "encoding": "Shift_JIS"}),
        json!({"type": "file", "filename": "$.x", "filenameType": "jsonata"}),
        json!({"type": "file in", "filename": "x", "filenameType": "str", "format": "csv"}),
        json!({"type": "file in", "filename": "x", "filenameType": "str", "format": "lines", "encoding": "base64"}),
        json!({"type": "file in", "filename": "x", "filenameType": "str", "encoding": "euc-kr"}),
    ] {
        assert!(
            try_deploy(flow(node.clone())).is_err(),
            "debía fallar: {node}"
        );
    }
}

// --------------------------------------------------------------- file in

#[tokio::test]
async fn file_in_reads_whole_file_as_text_or_buffer() {
    let tmp = TempDir::new();
    let name = tmp.file("entrada.txt");
    std::fs::write(&name, "línea 1\nlínea 2\n").unwrap();

    let (rt, mut rx) = deploy_node(json!({
        "type": "file in", "name": "", "filename": name, "filenameType": "str",
        "format": "utf8", "chunk": false, "sendError": "false", "encoding": "none", "allProps": "false"
    }));
    let mut msg = payload("se sustituye");
    msg.set("topic", "t").unwrap();
    send(&rt, msg.clone()).await;
    let (to, out) = next(&mut rx).await;
    assert_eq!(to, "out");
    assert_eq!(out.get("payload"), Some(&variant!("línea 1\nlínea 2\n")));
    assert_eq!(out.get("filename"), Some(&variant!(name.clone())));
    assert_eq!(out.get("topic"), Some(&variant!("t")));
    assert_eq!(out.get("_msgid"), msg.get("_msgid"));
    rt.shutdown().await;

    // Bytes intactos, también los que no son UTF-8 válido.
    let bin = tmp.file("datos.bin");
    let data: Vec<u8> = (0..=255).collect();
    std::fs::write(&bin, &data).unwrap();
    let (rt, mut rx) = deploy_node(json!({
        "type": "file in", "filename": bin, "filenameType": "str", "format": "", "encoding": "none"
    }));
    send(&rt, payload("")).await;
    let (_, out) = next(&mut rx).await;
    assert_eq!(out.get("payload"), Some(&Variant::bytes(data)));
}

#[tokio::test]
async fn file_in_decodes_text() {
    let tmp = TempDir::new();
    let name = tmp.file("latin1.txt");
    std::fs::write(&name, [b'a', 0xf1, 0xe9]).unwrap();
    for (encoding, expected) in [
        ("latin1", "añé"),
        ("hex", "61f1e9"),
        ("base64", "YfHp"),
        ("ascii", "a\u{fffd}\u{fffd}"),
    ] {
        let (rt, mut rx) = deploy_node(json!({
            "type": "file in", "filename": name, "filenameType": "str", "format": "utf8", "encoding": encoding
        }));
        send(&rt, Msg::new()).await;
        let (_, out) = next(&mut rx).await;
        assert_eq!(
            out.get("payload"),
            Some(&variant!(expected)),
            "codificación {encoding}"
        );
        rt.shutdown().await;
    }
}

#[tokio::test]
async fn file_in_splits_lines_into_a_sequence() {
    let tmp = TempDir::new();
    let name = tmp.file("lineas.txt");
    std::fs::write(&name, "uno\r\ndós\n\ntres").unwrap();
    let (rt, mut rx) = deploy_node(json!({
        "type": "file in", "filename": name, "filenameType": "str", "format": "lines",
        "chunk": false, "sendError": false, "encoding": "none", "allProps": false
    }));
    let mut msg = payload("x");
    msg.set("topic", "t").unwrap();
    msg.set("otra", 1).unwrap();
    send(&rt, msg.clone()).await;

    let id = msg.get("_msgid").unwrap().clone();
    for (index, line) in ["uno\r", "dós", "", "tres"].into_iter().enumerate() {
        let (_, out) = next(&mut rx).await;
        assert_eq!(out.get("payload"), Some(&variant!(line)));
        assert_eq!(out.get("topic"), Some(&variant!("t")));
        assert_eq!(out.get("filename"), Some(&variant!(name.clone())));
        assert_eq!(out.get("otra"), None);
        assert_eq!(out.get("parts.index"), Some(&variant!(index)));
        assert_eq!(out.get("parts.type"), Some(&variant!("string")));
        assert_eq!(out.get("parts.ch"), Some(&variant!("\n")));
        assert_eq!(out.get("parts.id"), Some(&id));
        let count = if index == 3 { Some(&variant!(4)) } else { None };
        assert_eq!(out.get("parts.count"), count);
    }
    quiet(&mut rx).await;
    rt.shutdown().await;

    // Con allProps cada línea copia el mensaje; si el fichero acaba en salto,
    // la última parte va vacía, como en Node-RED.
    std::fs::write(&name, "a\nb\n").unwrap();
    let (rt, mut rx) = deploy_node(json!({
        "type": "file in", "filename": name, "filenameType": "str", "format": "lines", "allProps": "true"
    }));
    send(&rt, msg).await;
    for (index, line) in ["a", "b", ""].into_iter().enumerate() {
        let (_, out) = next(&mut rx).await;
        assert_eq!(out.get("payload"), Some(&variant!(line)));
        assert_eq!(out.get("otra"), Some(&variant!(1)));
        assert_eq!(out.get("parts.index"), Some(&variant!(index)));
    }
    quiet(&mut rx).await;
}

#[tokio::test]
async fn file_in_streams_chunks_of_bytes() {
    const CHUNK: usize = 64 * 1024;
    let tmp = TempDir::new();
    let name = tmp.file("grande.bin");
    let data: Vec<u8> = (0..CHUNK + 1000).map(|i| (i % 251) as u8).collect();
    std::fs::write(&name, &data).unwrap();
    let (rt, mut rx) = deploy_node(json!({
        "type": "file in", "filename": name, "filenameType": "str", "format": "stream", "encoding": "none"
    }));
    send(&rt, Msg::new()).await;
    let (_, first) = next(&mut rx).await;
    let (_, second) = next(&mut rx).await;
    assert_eq!(
        first.get("payload"),
        Some(&Variant::bytes(data[..CHUNK].to_vec()))
    );
    assert_eq!(first.get("parts.index"), Some(&variant!(0)));
    assert_eq!(first.get("parts.type"), Some(&variant!("buffer")));
    assert_eq!(first.get("parts.count"), None);
    assert_eq!(
        second.get("payload"),
        Some(&Variant::bytes(data[CHUNK..].to_vec()))
    );
    assert_eq!(second.get("parts.index"), Some(&variant!(1)));
    assert_eq!(second.get("parts.count"), Some(&variant!(2)));
    quiet(&mut rx).await;

    // Si el tamaño es múltiplo exacto del trozo, Node-RED cierra la secuencia
    // con un mensaje más sin payload.
    std::fs::write(&name, &data[..CHUNK]).unwrap();
    send(&rt, Msg::new()).await;
    let (_, first) = next(&mut rx).await;
    let (_, last) = next(&mut rx).await;
    assert_eq!(first.get("parts.count"), None);
    assert_eq!(last.get("payload"), None);
    assert_eq!(last.get("parts.index"), Some(&variant!(1)));
    assert_eq!(last.get("parts.count"), Some(&variant!(1)));
    quiet(&mut rx).await;
}

#[tokio::test]
async fn file_in_missing_file_reaches_catch_and_output() {
    let tmp = TempDir::new();
    let name = tmp.file("no-existe.txt");
    // Sin sendError en la configuración, Node-RED envía también el error.
    let (rt, mut rx) = deploy_node(json!({
        "type": "file in", "filename": name, "filenameType": "str", "format": "utf8"
    }));
    send(&rt, payload("x")).await;
    let mut seen = Vec::new();
    for _ in 0..2 {
        seen.push(next(&mut rx).await);
    }
    seen.sort_by(|a, b| a.0.cmp(&b.0));
    let (to, caught) = &seen[0];
    assert_eq!(to, "errores");
    let text = caught
        .get("error.message")
        .and_then(Variant::as_str)
        .unwrap();
    assert!(text.contains("no se pudo leer el fichero"), "{text}");
    let (to, out) = &seen[1];
    assert_eq!(to, "out");
    assert_eq!(out.get("payload"), None);
    assert_eq!(out.get("error.code"), Some(&variant!("ENOENT")));
    assert_eq!(out.get("filename"), Some(&variant!(name.clone())));
    rt.shutdown().await;

    // Con sendError desactivado, solo al catch.
    let (rt, mut rx) = deploy_node(json!({
        "type": "file in", "filename": name, "filenameType": "str", "format": "utf8", "sendError": false
    }));
    send(&rt, payload("x")).await;
    let (to, _) = next(&mut rx).await;
    assert_eq!(to, "errores");
    quiet(&mut rx).await;
}

#[tokio::test]
async fn file_in_filename_from_msg_strips_control_characters() {
    let tmp = TempDir::new();
    let name = tmp.file("msg.txt");
    std::fs::write(&name, "contenido").unwrap();
    let (rt, mut rx) = deploy_node(json!({
        "type": "file in", "filename": "filename", "filenameType": "msg", "format": "utf8"
    }));
    let mut msg = Msg::new();
    msg.set("filename", format!("{name}\n")).unwrap();
    send(&rt, msg).await;
    let (_, out) = next(&mut rx).await;
    assert_eq!(out.get("payload"), Some(&variant!("contenido")));
    assert_eq!(out.get("filename"), Some(&variant!(name)));
}

#[tokio::test]
async fn file_and_file_in_round_trip_bytes() {
    let tmp = TempDir::new();
    let name = tmp.file("ida-vuelta.bin");
    let (rt, mut rx) = deploy(json!([
        {"id": "w", "type": "file", "filename": name, "filenameType": "str",
         "appendNewline": true, "overwriteFile": "true", "wires": [["r"]]},
        {"id": "r", "type": "file in", "filename": name, "filenameType": "str", "format": "",
         "wires": [["out"]]},
        {"id": "out", "type": "sink", "wires": []}
    ]));
    let data: Vec<u8> = vec![0, 1, 2, 255, 254, b'\n', 0x80];
    rt.send("w", payload(Variant::bytes(data.clone())))
        .await
        .unwrap();
    let (_, out) = next(&mut rx).await;
    assert_eq!(out.get("payload"), Some(&Variant::bytes(data)));
}
