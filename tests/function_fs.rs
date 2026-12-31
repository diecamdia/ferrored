//! El módulo `fs` del nodo `function`: cada operación se comporta como en
//! Node.js y ninguna ruta sale de la carpeta permitida.
#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{Arrivals, next, registry};
use ferrored::nodes::function::{self, FsRoot, FunctionSettings};
use ferrored::{Flow, Msg, Runtime, Variant};
use serde_json::{Value, json};

/// Lo que se hace en una carpeta vacía, en orden, y lo que da en Node.js: el
/// valor como JSON (los bytes, `0x` y hexadecimal), `undefined` o el código, la
/// llamada y las rutas del error. Con una diferencia: al leer una carpeta, el
/// error de Node.js no dice cuál.
const CASES: &[(&str, &str)] = &[
    ("fs.existsSync('cola')", "false"),
    ("fs.mkdirSync('cola')", "undefined"),
    ("fs.existsSync('cola')", "true"),
    ("fs.mkdirSync('cola')", "EEXIST mkdir cola"),
    ("fs.mkdirSync('cola', {recursive: true})", "undefined"),
    ("fs.mkdirSync('a/b')", "ENOENT mkdir a/b"),
    ("fs.mkdirSync('a/b/c', {recursive: true})", r#""a""#),
    ("fs.mkdirSync('a/d/e/', {recursive: true})", r#""a/d""#),
    ("fs.readdirSync('a')", r#"["b","d"]"#),
    ("fs.readdirSync('a/b')", r#"["c"]"#),
    ("fs.readdirSync('nada')", "ENOENT scandir nada"),
    ("fs.writeFileSync('cola/1.json', '{\"ñ\":1}')", "undefined"),
    ("fs.readFileSync('cola/1.json', 'utf8')", r#""{\"ñ\":1}""#),
    (
        "fs.readFileSync('cola/1.json', {encoding: 'utf-8'})",
        r#""{\"ñ\":1}""#,
    ),
    ("fs.readFileSync('cola/1.json')", r#""0x7b22c3b1223a317d""#),
    (
        "fs.readFileSync('cola/1.json', 'base64')",
        r#""eyLDsSI6MX0=""#,
    ),
    (
        "fs.readFileSync('cola/1.json').toString('latin1').length",
        "8",
    ),
    (
        "fs.readFileSync('./cola//../cola/1.json', 'latin1').length",
        "8",
    ),
    (
        "fs.readFileSync('cola/1.json/', 'utf8')",
        "ENOTDIR open cola/1.json/",
    ),
    (
        "fs.readFileSync('cola/1.json/x', 'utf8')",
        "ENOTDIR open cola/1.json/x",
    ),
    ("fs.readFileSync('cola/2.json')", "ENOENT open cola/2.json"),
    ("fs.readFileSync('nada/2.json')", "ENOENT open nada/2.json"),
    ("fs.readFileSync('cola')", "EISDIR read cola"),
    (
        "fs.readdirSync('cola/1.json')",
        "ENOTDIR scandir cola/1.json",
    ),
    (
        "fs.writeFileSync('foto.jpg', Buffer.from([255, 216, 0, 1]))",
        "undefined",
    ),
    ("fs.readFileSync('foto.jpg')", r#""0xffd80001""#),
    (
        "fs.writeFileSync('foto.jpg', new Uint8Array([1, 2, 3, 4]).subarray(1, 3))",
        "undefined",
    ),
    ("fs.readFileSync('foto.jpg')", r#""0x0203""#),
    (
        "fs.writeFileSync('foto.jpg', new DataView(new ArrayBuffer(3), 1))",
        "undefined",
    ),
    ("fs.readFileSync('foto.jpg')", r#""0x0000""#),
    (
        "fs.writeFileSync('foto.jpg', 'aG9sYQ==', 'base64')",
        "undefined",
    ),
    ("fs.readFileSync('foto.jpg', 'ascii')", r#""hola""#),
    (
        "fs.appendFileSync('foto.jpg', ', adiós', {encoding: 'latin1'})",
        "undefined",
    ),
    ("fs.readFileSync('foto.jpg', 'latin1')", r#""hola, adiós""#),
    ("fs.appendFileSync('nuevo.log', 'a')", "undefined"),
    (
        "fs.writeFileSync('nuevo.log', 'b', {flag: 'a'})",
        "undefined",
    ),
    ("fs.readFileSync('nuevo.log', 'utf8')", r#""ab""#),
    (
        "fs.writeFileSync('nuevo.log', 'c', {flag: 'wx'})",
        "EEXIST open nuevo.log",
    ),
    (
        "fs.appendFileSync('nuevo.log', 'c', {flag: 'ax'})",
        "EEXIST open nuevo.log",
    ),
    (
        "fs.writeFileSync('nuevo.log', '', {flush: true, mode: 0o600})",
        "undefined",
    ),
    ("fs.statSync('nuevo.log').size", "0"),
    (
        "fs.writeFileSync('secreto', 'x', {mode: '600'}), fs.statSync('secreto').mode.toString(8)",
        r#""100600""#,
    ),
    ("fs.writeFileSync('cola', 'x')", "EISDIR open cola"),
    ("fs.writeFileSync('nada/x', 'x')", "ENOENT open nada/x"),
    ("fs.writeFileSync('x', {a: 1})", "ERR_INVALID_ARG_TYPE"),
    ("fs.writeFileSync('x', 5)", "ERR_INVALID_ARG_TYPE"),
    ("fs.writeFileSync('x')", "ERR_INVALID_ARG_TYPE"),
    ("fs.existsSync('x')", "false"),
    (
        "fs.readFileSync('foto.jpg', 'rara')",
        "ERR_INVALID_ARG_VALUE",
    ),
    ("fs.readFileSync('a\\0b')", "ERR_INVALID_ARG_VALUE"),
    ("fs.readFileSync({})", "ERR_INVALID_ARG_TYPE"),
    ("fs.readFileSync(undefined)", "ERR_INVALID_ARG_TYPE"),
    ("fs.existsSync()", "false"),
    ("fs.existsSync('a\\0b')", "false"),
    ("fs.readFileSync('')", "ENOENT open "),
    ("fs.renameSync('cola/1.json', 'a/b/1.json')", "undefined"),
    ("fs.existsSync('cola/1.json')", "false"),
    ("fs.readFileSync('a/b/1.json', 'utf8').length", "7"),
    ("fs.renameSync('foto.jpg', 'nuevo.log')", "undefined"),
    (
        "fs.readFileSync('nuevo.log', 'utf8').slice(0, 4)",
        r#""hola""#,
    ),
    ("fs.renameSync('nada', 'algo')", "ENOENT rename nada algo"),
    (
        "fs.renameSync('nuevo.log', 'a')",
        "EISDIR rename nuevo.log a",
    ),
    ("fs.renameSync('a', 'a/b/a')", "EINVAL rename a a/b/a"),
    (
        "fs.renameSync('cola', 'cola2'), fs.readdirSync('.')",
        r#"["a","cola2","nuevo.log","secreto"]"#,
    ),
    ("fs.unlinkSync('nuevo.log')", "undefined"),
    ("fs.unlinkSync('nuevo.log')", "ENOENT unlink nuevo.log"),
    ("fs.statSync('a').isDirectory()", "true"),
    ("fs.statSync('a').isFile()", "false"),
    ("fs.statSync('secreto').isFile()", "true"),
    ("fs.statSync('secreto').isSymbolicLink()", "false"),
    (
        "Math.abs(Date.now() - fs.statSync('secreto').mtime) < 60000",
        "true",
    ),
    (
        "fs.statSync('secreto').mtime.getTime() === Math.round(fs.statSync('secreto').mtimeMs)",
        "true",
    ),
    ("fs.statSync('secreto/')", "ENOTDIR stat secreto/"),
    ("fs.unlinkSync('secreto/')", "ENOTDIR unlink secreto/"),
    ("fs.writeFileSync('nueva/', 'x')", "EISDIR open nueva/"),
    ("fs.unlinkSync('a')", "EISDIR unlink a"),
    ("fs.renameSync('.', 'y')", "EBUSY rename . y"),
    (
        "fs.mkdirSync('secreto', {recursive: true})",
        "EEXIST mkdir secreto",
    ),
    (
        "fs.mkdirSync('secreto/x', {recursive: true})",
        "ENOTDIR mkdir secreto/x",
    ),
    ("fs.statSync('nada')", "ENOENT stat nada"),
    ("fs.statSync('nada', {throwIfNoEntry: false})", "undefined"),
    ("fs.readdirSync('a', 'buffer')", r#"["0x62","0x64"]"#),
    (
        "(() => { try { fs.unlinkSync('z'); } catch (e) { return [e.name, e.errno, e instanceof Error]; } })()",
        r#"["Error",-2,true]"#,
    ),
    ("typeof fs", r#""object""#),
];

/// Devuelve lo que da una expresión, como lo cuentan los casos. Es también lo
/// que se ejecuta en Node.js para compararlos.
const EVALUATE: &str = r#"
    const show = (value) => value === undefined ? 'undefined' : JSON.stringify(value, (key, value) =>
        value && value.type === 'Buffer' ? '0x' + Buffer.from(value.data).toString('hex') : value);
    const evaluate = (code) => {
        try {
            return show(new Function('fs', 'Buffer', 'return (' + code + ')')(fs, Buffer));
        } catch (e) {
            if (!e.code) return String(e);
            return [e.code, e.syscall, e.path, e.dest].filter((part) => part !== undefined).join(' ');
        }
    };
"#;

/// Una carpeta temporal propia de cada test, con `dentro` (la permitida) y
/// `fuera`, que se borra al terminar.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ferrored-fs-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("dentro")).unwrap();
        fs::create_dir_all(dir.join("fuera/sub")).unwrap();
        fs::write(dir.join("fuera/secreto"), "secreto").unwrap();
        Sandbox(dir)
    }

    fn inside(&self) -> PathBuf {
        self.0.join("dentro")
    }

    fn outside(&self) -> PathBuf {
        self.0.join("fuera")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn settings(folder: &Path) -> FunctionSettings {
    FunctionSettings {
        memory_limit: Some(16 << 20),
        fs: Some(FsRoot::open(folder).unwrap()),
    }
}

/// Un nodo `function` («fn») y otro sin `fs` («otra»), con los errores del
/// primero en «errores».
fn try_deploy(
    settings: FunctionSettings,
    func: &str,
    libs: Value,
    extra: Value,
) -> anyhow::Result<(Runtime, Arrivals)> {
    let mut node = json!({"id": "fn", "type": "function", "z": "tab", "name": "mi función",
        "func": func, "libs": libs, "wires": [["salida"]]});
    node.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let flow = json!([
        {"id": "tab", "type": "tab", "label": "prueba"},
        node,
        {"id": "otra", "type": "function", "z": "tab", "func": "return msg;", "wires": [["salida"]]},
        {"id": "salida", "type": "sink", "z": "tab", "wires": []},
        {"id": "catch", "type": "catch", "z": "tab", "scope": ["fn"], "wires": [["errores"]]},
        {"id": "errores", "type": "sink", "z": "tab", "wires": []},
    ]);
    let (mut registry, rx) = registry();
    function::register(&mut registry, settings);
    Ok((
        Runtime::start(&Flow::from_json(&flow.to_string())?, &registry)?,
        rx,
    ))
}

fn deploy(folder: &Path, func: &str) -> (Runtime, Arrivals) {
    let libs = json!([{"var": "fs", "module": "fs"}]);
    try_deploy(settings(folder), func, libs, json!({})).unwrap()
}

fn text(msg: &Msg) -> &str {
    msg.get("payload").and_then(Variant::as_str).unwrap()
}

/// Lo que da cada expresión con `folder` como carpeta permitida.
async fn evaluate(folder: &Path, cases: &[String]) -> Vec<String> {
    let func = format!("{EVALUATE} msg.payload = evaluate(msg.payload); return msg;");
    let (rt, mut rx) = deploy(folder, &func);
    let mut results = Vec::new();
    for code in cases {
        rt.send("fn", Msg::with_payload(code.as_str()))
            .await
            .unwrap();
        results.push(text(&next(&mut rx).await.1).to_string());
    }
    rt.shutdown().await;
    results
}

#[tokio::test(flavor = "multi_thread")]
async fn every_operation_behaves_as_in_node() {
    let sandbox = Sandbox::new("casos");
    let codes: Vec<String> = CASES.iter().map(|(code, _)| code.to_string()).collect();
    let results = evaluate(&sandbox.inside(), &codes).await;
    let wrong: Vec<_> = CASES
        .iter()
        .zip(&results)
        .filter(|((_, expected), result)| expected != result)
        .map(|((code, expected), result)| {
            format!("{code}\n  da      {result}\n  esperado {expected}")
        })
        .collect();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn no_path_leaves_the_folder() {
    let sandbox = Sandbox::new("salir");
    let (inside, outside) = (sandbox.inside(), sandbox.outside());
    fs::write(inside.join("dato"), "dato").unwrap();
    fs::create_dir(inside.join("sub")).unwrap();
    symlink(&outside, inside.join("enlace")).unwrap();
    symlink("../fuera", inside.join("relativo")).unwrap();
    symlink("../../fuera", inside.join("sub/hondo")).unwrap();
    symlink(outside.join("secreto"), inside.join("fichero")).unwrap();
    symlink(outside.join("nuevo"), inside.join("colgante")).unwrap();
    symlink("enlace", inside.join("doble")).unwrap();
    symlink("/", inside.join("raiz")).unwrap();
    // Otra carpeta cuyo nombre empieza igual que la permitida.
    fs::create_dir(sandbox.0.join("dentro2")).unwrap();
    fs::write(sandbox.0.join("dentro2/secreto"), "secreto").unwrap();

    let up = "../fuera".to_string();
    let folders = [
        up.clone(),
        format!("sub/../{up}"),
        format!("./sub/../../dentro/{up}"),
        outside.display().to_string(),
        format!("{}/../fuera", inside.display()),
        format!("{}2", inside.display()),
        "enlace".into(),
        "relativo".into(),
        "sub/hondo".into(),
        "doble".into(),
        "sub/../enlace".into(),
        format!("raiz{}", outside.display()),
        format!("{}/enlace", inside.display()),
    ];
    let mut codes = Vec::new();
    for folder in &folders {
        let quoted = |name: &str| json!(format!("{folder}{name}")).to_string();
        let (secret, new) = (quoted("/secreto"), quoted("/nuevo"));
        codes.extend([
            format!("fs.readFileSync({secret}, 'utf8')"),
            format!("fs.statSync({secret})"),
            format!("fs.readdirSync({})", quoted("")),
            format!("fs.readdirSync({})", quoted("/")),
            format!("fs.writeFileSync({secret}, 'x')"),
            format!("fs.writeFileSync({new}, 'x')"),
            format!("fs.writeFileSync({new}, 'x', {{flag: 'wx'}})"),
            format!("fs.appendFileSync({secret}, 'x')"),
            format!("fs.mkdirSync({new})"),
            format!(
                "fs.mkdirSync({}, {{recursive: true}})",
                quoted("/nuevo/mas")
            ),
            format!("fs.unlinkSync({secret})"),
            format!("fs.renameSync({secret}, 'robado')"),
            format!("fs.renameSync('dato', {new})"),
            format!("fs.renameSync('dato', {secret})"),
        ]);
    }
    for link in ["fichero", "colgante"] {
        codes.extend([
            format!("fs.readFileSync('{link}', 'utf8')"),
            format!("fs.statSync('{link}')"),
            format!("fs.writeFileSync('{link}', 'x')"),
            format!("fs.appendFileSync('{link}', 'x')"),
        ]);
    }
    codes.push("fs.readFileSync('/etc/passwd', 'utf8')".into());
    codes.push("fs.readdirSync('..')".into());
    codes.push("fs.readdirSync('/')".into());

    let before = tree(&sandbox.0);
    let results = evaluate(&inside, &codes).await;
    for (code, result) in codes.iter().zip(&results) {
        assert!(result.starts_with("EACCES "), "{code}: {result}");
    }
    assert_eq!(tree(&sandbox.0), before, "algo ha cambiado");

    // `existsSync` tampoco dice si hay algo fuera.
    let exists = [
        "fs.existsSync('../fuera/secreto')",
        "fs.existsSync('fichero')",
    ]
    .map(String::from);
    assert_eq!(evaluate(&inside, &exists).await, ["false", "false"]);
}

/// Todo lo que hay en una carpeta, sin seguir enlaces, con su contenido.
fn tree(folder: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let kind = path.symlink_metadata().unwrap().file_type();
        found.push((
            path.clone(),
            kind.is_file().then(|| fs::read(&path).unwrap()),
        ));
        if kind.is_dir() {
            found.extend(tree(&path));
        }
    }
    found.sort();
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn links_that_stay_inside_work() {
    let sandbox = Sandbox::new("enlaces");
    let inside = sandbox.inside();
    fs::create_dir_all(inside.join("a/b")).unwrap();
    fs::write(inside.join("a/b/dato"), "dato").unwrap();
    symlink("a/b", inside.join("corto")).unwrap();
    symlink("../dato2", inside.join("a/colgante")).unwrap();
    symlink(inside.join("a"), inside.join("absoluto")).unwrap();
    symlink("bucle", inside.join("bucle")).unwrap();
    // La propia carpeta permitida, indicada a través de un enlace.
    let alias = sandbox.0.join("alias");
    symlink("dentro", &alias).unwrap();

    let cases = [
        (
            "fs.readFileSync('corto/dato', 'utf8')".to_string(),
            r#""dato""#,
        ),
        (
            "fs.readFileSync('corto/../b/dato', 'utf8')".into(),
            r#""dato""#,
        ),
        (
            "fs.readFileSync('absoluto/b/dato', 'utf8')".into(),
            r#""dato""#,
        ),
        (
            "fs.writeFileSync('a/colgante', 'x'), fs.readdirSync('.').includes('dato2')".into(),
            "true",
        ),
        ("fs.readFileSync('bucle')".into(), "ELOOP open bucle"),
        (
            format!("fs.readFileSync('{}/a/b/dato', 'utf8')", alias.display()),
            r#""dato""#,
        ),
        (
            format!("fs.readFileSync('{}/a/b/dato', 'utf8')", inside.display()),
            r#""dato""#,
        ),
        (format!("fs.readdirSync('{}').length", alias.display()), "5"),
        // Se borran y se mueven los enlaces, no aquello a lo que llevan.
        (
            "fs.unlinkSync('corto'), fs.existsSync('a/b/dato')".into(),
            "true",
        ),
        (
            "fs.renameSync('absoluto', 'a/b/otro'), fs.existsSync('a/b/dato')".into(),
            "true",
        ),
    ];
    let codes: Vec<String> = cases.iter().map(|(code, _)| code.clone()).collect();
    for ((code, expected), result) in cases.iter().zip(evaluate(&alias, &codes).await) {
        assert_eq!(result, *expected, "{code}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_missing_says_so() {
    let sandbox = Sandbox::new("falta");
    let codes = [
        "fs.rmSync('x')",
        "fs.promises.readFile('x')",
        "fs.readdirSync('.', {withFileTypes: true})",
        "fs.readdirSync('.', {recursive: true})",
        "fs.writeFileSync('x', 'y', {flag: 'r+'})",
        "fs.readFileSync('x', {flag: 'a+'})",
    ]
    .map(String::from);
    let results = evaluate(&sandbox.inside(), &codes).await;
    let words = [
        "fs.rmSync",
        "fs.promises",
        "withFileTypes",
        "recursive",
        "r+",
        "a+",
    ];
    for ((code, result), word) in codes.iter().zip(&results).zip(words) {
        let missing = result.contains("no está soportad") && result.contains(word);
        assert!(
            missing || result.starts_with("ERR_INVALID_ARG_VALUE"),
            "{code}: {result}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_reaches_the_catch_and_big_files_do_not_kill_the_node() {
    let sandbox = Sandbox::new("errores");
    let inside = sandbox.inside();
    // Disperso: ocupa 17 MiB sin gastarlos, uno más de lo que tiene el nodo.
    fs::File::create(inside.join("grande"))
        .unwrap()
        .set_len(17 << 20)
        .unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(inside.join("tuberia"))
        .status()
        .unwrap();
    assert!(made.success());

    let func = "msg.payload = fs.readFileSync(msg.payload, 'utf8'); return msg;";
    let (rt, mut rx) = deploy(&inside, func);
    for (path, expected) in [
        ("nada", "ENOENT"),
        ("grande", "ERR_FS_FILE_TOO_LARGE"),
        ("tuberia", "EINVAL"),
    ] {
        rt.send("fn", Msg::with_payload(path)).await.unwrap();
        let (sink, msg) = next(&mut rx).await;
        let error = msg.get("error.message").and_then(Variant::as_str).unwrap();
        assert_eq!((sink.as_str(), text(&msg)), ("errores", path));
        assert!(
            error.contains(expected) && error.contains(path),
            "{path}: {error}"
        );
    }
    fs::write(inside.join("bien"), "sigue").unwrap();
    rt.send("fn", Msg::with_payload("bien")).await.unwrap();
    assert_eq!(text(&next(&mut rx).await.1), "sigue");
}

#[tokio::test(flavor = "multi_thread")]
async fn setup_and_close_code_have_the_module_too() {
    let sandbox = Sandbox::new("arranque");
    let inside = sandbox.inside();
    let libs = json!([{"var": "disco", "module": "node:fs"}, {"var": "$f", "module": " fs "}]);
    let extra = json!({
        "initialize": "disco.mkdirSync('cola', {recursive: true});",
        "finalize": "$f.writeFileSync('cola/fin', 'adiós');",
    });
    let func = "msg.payload = $f.readdirSync('cola').length + ' ' + (disco === $f || typeof disco);\nawait 0; return msg;";
    let (rt, mut rx) = try_deploy(settings(&inside), func, libs, extra).unwrap();
    rt.send("fn", Msg::with_payload("")).await.unwrap();
    assert_eq!(text(&next(&mut rx).await.1), "0 true");
    rt.shutdown().await;
    assert_eq!(
        fs::read_to_string(inside.join("cola/fin")).unwrap(),
        "adiós"
    );
}

/// Mientras una función espera al disco, los demás nodos siguen, aunque
/// compartan hilo con ella.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_slow_disk_does_not_stop_other_nodes() {
    let sandbox = Sandbox::new("lento");
    let inside = sandbox.inside();
    // 12 MiB a disco de verdad (`flush`), una y otra vez.
    let func = "const data = Buffer.alloc(4 << 20, 1);
        const end = Date.now() + 1500;
        while (Date.now() < end) for (let i = 0; i < 3; i++) fs.writeFileSync('f' + i, data, {flush: true});
        return msg;";
    let (rt, mut rx) = deploy(&inside, func);
    rt.send("fn", Msg::with_payload("lenta")).await.unwrap();
    let started = Instant::now();
    let mut answered = 0;
    loop {
        rt.send("otra", Msg::with_payload("rápida")).await.unwrap();
        let (_, msg) = tokio::time::timeout(Duration::from_secs(20), rx.recv())
            .await
            .unwrap()
            .unwrap();
        if text(&msg) == "lenta" {
            break;
        }
        answered += 1;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(started.elapsed() >= Duration::from_millis(1400));
    assert!(
        answered >= 10,
        "solo {answered} mensajes mientras se escribía"
    );
}

#[tokio::test]
async fn other_modules_and_a_missing_option_do_not_deploy() {
    let sandbox = Sandbox::new("libs");
    let error = |with: bool, libs: Value| {
        let settings = if with {
            settings(&sandbox.inside())
        } else {
            FunctionSettings::default()
        };
        format!(
            "{:#}",
            try_deploy(settings, "return msg;", libs, json!({}))
                .err()
                .unwrap()
        )
    };
    let lib = |var: &str, module: &str| json!([{"var": var, "module": module}]);
    let missing = error(false, lib("fs", "fs"));
    assert!(
        missing.contains("mi función") && missing.contains("--function-fs"),
        "{missing}"
    );
    for with in [false, true] {
        for module in ["os", "child_process", "fs/promises", "fs-extra", "FS", ""] {
            let other = error(with, lib("x", module));
            assert!(
                other.contains(&format!("«{module}» no está soportado")),
                "{other}"
            );
        }
    }
    for var in ["", "a b", "1x", "x){}//", "msg", "class"] {
        let bad = error(true, lib(var, "fs"));
        assert!(bad.contains("mi función"), "{var}: {bad}");
    }
    error(
        true,
        json!([{"var": "a", "module": "fs"}, {"var": "a", "module": "fs"}]),
    );
}

#[test]
fn the_folder_must_exist() {
    let sandbox = Sandbox::new("carpeta");
    for bad in ["nada", "fuera/secreto"] {
        assert!(FsRoot::open(sandbox.0.join(bad)).is_err(), "{bad}");
    }
}
