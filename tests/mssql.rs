//! Nodos de SQL Server contra un servidor de verdad. Necesitan uno a mano,
//! así que van marcados con `#[ignore]`. Para lanzarlos:
//!
//! ```sh
//! docker run -d --name mssql -e ACCEPT_EULA=Y -e 'MSSQL_SA_PASSWORD=Ferrored.2026' \
//!     -p 1433:1433 mcr.microsoft.com/mssql/server:2022-latest
//! cargo test --features mssql --test mssql -- --ignored
//! ```
//!
//! El servidor, el usuario y la contraseña se cambian con `MSSQL_TEST_SERVER`
//! (`localhost,1433` por defecto), `MSSQL_TEST_USER` (`sa`) y
//! `MSSQL_TEST_PASSWORD` (`Ferrored.2026`).
#![cfg(feature = "mssql")]

mod common;

use std::time::{Duration, Instant};

use common::{Arrivals, deploy, try_deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use serde_json::{Value, json};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(30);

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

fn connection(extra: Value) -> Value {
    let mut node = json!({
        "id": "cn", "type": "MSSQL-CN", "tdsVersion": "7_4", "name": "pruebas",
        "server": env("MSSQL_TEST_SERVER", "localhost,1433"), "port": "1433",
        "encyption": true, "trustServerCertificate": true, "database": "tempdb", "useUTC": true,
        "connectTimeout": "15000", "requestTimeout": "15000", "cancelTimeout": "5000", "pool": "5",
        "parseJSON": false, "enableArithAbort": true, "readOnlyIntent": false,
        "credentials": {"username": env("MSSQL_TEST_USER", "sa"),
                        "password": env("MSSQL_TEST_PASSWORD", "Ferrored.2026")}
    });
    node.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    node
}

/// Un nodo MSSQL con los valores por defecto del editor, cableado a `out`.
fn mssql(extra: Value) -> Value {
    let mut node = json!({
        "id": "sql", "type": "MSSQL", "z": "f1", "mssqlCN": "cn", "name": "", "outField": "payload",
        "returnType": 0, "throwErrors": 0, "query": "", "modeOpt": "queryMode", "modeOptType": "query",
        "queryOpt": "payload", "queryOptType": "editor", "paramsOpt": "queryParams",
        "paramsOptType": "none", "rows": "rows", "rowsType": "msg", "parseMustache": true,
        "params": [], "wires": [["out"]]
    });
    node.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    node
}

fn start(nodes: Vec<Value>) -> (Runtime, Arrivals) {
    let mut flow = vec![
        json!({"id": "f1", "type": "tab"}),
        json!({"id": "out", "type": "sink", "z": "f1"}),
    ];
    flow.extend(nodes);
    deploy(Value::Array(flow))
}

async fn next(rx: &mut Arrivals) -> (String, Msg) {
    timeout(WAIT, rx.recv())
        .await
        .expect("no llegó ningún mensaje")
        .expect("canal cerrado")
}

/// Manda `msg` al nodo `sql` y devuelve lo que sale por `out`.
async fn ask(rt: &Runtime, rx: &mut Arrivals, msg: Msg) -> Msg {
    rt.send("sql", msg).await.unwrap();
    let (sink, msg) = next(rx).await;
    assert_eq!(sink, "out");
    msg
}

fn payload(msg: &Msg) -> &Variant {
    msg.get("payload").expect("sin payload")
}

// Estos no necesitan servidor: el pool no conecta hasta la primera petición.

#[tokio::test]
async fn deploys_without_connecting() {
    let (rt, _rx) = start(vec![
        connection(json!({"server": "127.0.0.1", "port": "1", "pool": "2", "useUTC": "false"})),
        mssql(
            json!({"returnType": "1", "throwErrors": "1", "paramsOptType": "editor",
                     "params": [{"output": "true", "name": "x", "type": "int", "valueType": "num", "value": ""}]}),
        ),
    ]);
    rt.shutdown().await;
}

#[tokio::test]
async fn rejects_unsupported_or_invalid_settings() {
    let cases = [
        (json!({}), json!({"modeOptType": "bulk"}), "bulk"),
        (
            json!({}),
            json!({"mssqlCN": "otro"}),
            "no existe la conexión",
        ),
        (json!({"server": ""}), json!({}), "falta el servidor"),
        (
            json!({"credentials": {"username": "u", "domain": "EMPRESA"}}),
            json!({}),
            "Windows",
        ),
        (
            json!({"pool": "muchos"}),
            json!({}),
            "se esperaba un número",
        ),
        (
            json!({}),
            json!({"queryOptType": "jsonata", "queryOpt": "x"}),
            "jsonata",
        ),
    ];
    for (cn, node, expected) in cases {
        let mut flow = vec![
            json!({"id": "f1", "type": "tab"}),
            json!({"id": "out", "type": "sink", "z": "f1"}),
        ];
        flow.extend([connection(cn), mssql(node)]);
        let err = match try_deploy(Value::Array(flow)) {
            Ok(_) => panic!("debería fallar: {expected}"),
            Err(e) => format!("{e:#}"),
        };
        assert!(err.contains(expected), "«{err}» no menciona «{expected}»");
    }
}

#[tokio::test]
async fn reports_connection_errors_on_the_output() {
    // Un puerto en el que no escucha nadie.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (rt, mut rx) = start(vec![
        connection(json!({"server": "127.0.0.1", "port": port.to_string()})),
        mssql(json!({"query": "SELECT 1"})),
    ]);
    let msg = ask(&rt, &mut rx, Msg::new()).await;
    assert_eq!(
        msg.get("error.name"),
        Some(&variant!("ConnectionError")),
        "{msg}"
    );
    rt.shutdown().await;
}

#[tokio::test]
#[ignore = "necesita un SQL Server: ver la cabecera del fichero"]
async fn maps_sql_types_to_variants() {
    let (rt, mut rx) = start(vec![
        connection(json!({})),
        mssql(json!({"query": "
        SELECT CAST(255 AS tinyint) AS tiny, CAST(-3 AS smallint) AS small, 2147483647 AS i,
               CAST(9007199254740993 AS bigint) AS big, CAST(1 AS bit) AS b,
               CAST(12.34 AS decimal(10,2)) AS dec, CAST(-5.5 AS money) AS money,
               CAST(1.5 AS float) AS f, CAST(0.1 AS real) AS r, N'ñandú 🦤' AS n, 'abc' AS a,
               CAST(0x00FF10 AS varbinary(10)) AS bin, CAST('6F9619FF-8B86-D011-B42D-00C04FC964FF' AS uniqueidentifier) AS g,
               CAST('2024-03-01' AS date) AS d, CAST('2024-03-01T10:20:30.1234567' AS datetime2) AS dt2,
               CAST('2024-03-01T10:20:30.123' AS datetime) AS dt, CAST('2024-03-01T10:20:30+02:00' AS datetimeoffset) AS dto,
               CAST('10:20:30.5' AS time) AS t, CAST(NULL AS int) AS nada, CAST('<a>1</a>' AS xml) AS x,
               1 AS dup, 2 AS dup"})),
    ]);
    let msg = ask(&rt, &mut rx, Msg::new()).await;
    let rows = payload(&msg).as_array().expect("un array de filas");
    assert_eq!(rows.len(), 1);
    let mut expected = variant!({
        "tiny": 255, "small": -3, "i": 2147483647, "big": 9007199254740993_i64, "b": true,
        "dec": 12.34, "money": -5.5, "f": 1.5, "r": 0.1, "n": "ñandú 🦤", "a": "abc",
        "g": "6F9619FF-8B86-D011-B42D-00C04FC964FF", "d": "2024-03-01",
        "dt2": "2024-03-01T10:20:30.123456700Z", "dt": "2024-03-01T10:20:30.123Z",
        "dto": "2024-03-01T08:20:30Z", "t": "10:20:30.500", "nada": null, "x": "<a>1</a>",
        "dup": [1, 2]
    });
    expected
        .as_object_mut()
        .unwrap()
        .insert("bin".into(), Variant::bytes(vec![0, 255, 16]));
    for (key, value) in expected.as_object().unwrap() {
        assert_eq!(rows[0].get(key), Some(value), "columna {key}");
    }
    rt.shutdown().await;
}

#[tokio::test]
#[ignore = "necesita un SQL Server: ver la cabecera del fichero"]
async fn runs_statements_with_parameters_and_several_result_sets() {
    let (rt, mut rx) = start(vec![
        connection(json!({})),
        mssql(json!({
            "returnType": 1, "paramsOptType": "editor",
            "query": "CREATE TABLE #t (id int, nombre nvarchar(50), foto varbinary(max));
                  INSERT INTO #t VALUES (@id, @nombre, @foto), (2, N'b', NULL);
                  UPDATE #t SET nombre = N'x' WHERE id = 2;
                  SELECT id, nombre, foto FROM #t ORDER BY id;
                  SELECT COUNT(*) AS n FROM #t WHERE id > @id;
                  SET @total = (SELECT SUM(id) FROM #t);",
            "params": [
                {"output": false, "name": "id", "type": "int", "valueType": "num", "value": "1"},
                {"output": false, "name": "nombre", "type": "nvarchar(50)", "valueType": "msg", "value": "payload"},
                {"output": false, "name": "foto", "type": "VarBinary(MAX)", "valueType": "msg", "value": "foto"},
                {"output": true, "name": "total", "type": "int", "valueType": "num", "value": ""}
            ]
        })),
    ]);
    let mut msg = Msg::with_payload("O'Brien");
    msg.set("foto", Variant::bytes(vec![1, 2, 3])).unwrap();
    let msg = ask(&rt, &mut rx, msg).await;
    assert!(msg.get("error").is_none(), "{msg}");
    let result = payload(&msg);
    let mut first =
        variant!([{"id": 1, "nombre": "O'Brien"}, {"id": 2, "nombre": "x", "foto": null}]);
    first.as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("foto".into(), Variant::bytes(vec![1, 2, 3]));
    assert_eq!(
        result.get("recordsets"),
        Some(&Variant::Array(vec![first.clone(), variant!([{"n": 1}])]))
    );
    assert_eq!(result.get("recordset"), Some(&first));
    assert_eq!(result.get("output"), Some(&variant!({"total": 3})));
    assert_eq!(
        result.get("rowsAffected"),
        Some(&variant!([0, 2, 1, 2, 1, 1]))
    );
    assert_eq!(result.get("returnValue"), None);
    assert_eq!(msg.get("queryMode"), Some(&variant!("query")));
    assert_eq!(
        msg.get("queryParams[3]"),
        Some(&variant!({"output": true, "name": "total", "type": "int", "value": 3}))
    );
    rt.shutdown().await;
}

#[tokio::test]
#[ignore = "necesita un SQL Server: ver la cabecera del fichero"]
async fn calls_stored_procedures() {
    let (rt, mut rx) = start(vec![
        connection(json!({})),
        mssql(
            json!({"modeOptType": "msg", "modeOpt": "queryMode", "queryOptType": "msg",
                     "queryOpt": "topic", "paramsOptType": "msg", "paramsOpt": "params", "returnType": 1}),
        ),
    ]);
    let mut create = Msg::new();
    create.set("queryMode", "query").unwrap();
    create
        .set("topic", "CREATE OR ALTER PROCEDURE dbo.ferrored_suma @a int, @b int, @total int OUTPUT, @texto nvarchar(20) OUTPUT,
                    @media decimal(10,2) OUTPUT, @cuando datetime2 OUTPUT, @bin varbinary(10) OUTPUT AS
                BEGIN
                    SELECT @a AS a, @b AS b;
                    SELECT N'segundo' AS x;
                    SET @total = @a + @b;
                    SET @texto = CONCAT(N'suma ', @total);
                    SET @media = @total / 4.0; SET @cuando = '2024-05-06T07:08:09'; SET @bin = 0x0A0B;
                    RETURN 7;
                END")
        .unwrap();
    let created = ask(&rt, &mut rx, create).await;
    assert!(created.get("error").is_none(), "{created}");

    let mut call = Msg::new();
    call.set("queryMode", "execute").unwrap();
    call.set("topic", "dbo.ferrored_suma").unwrap();
    call.set(
        "params",
        variant!([
            {"name": "a", "type": "int", "value": 2},
            {"name": "@b", "value": 40},
            {"name": "total", "type": "int", "output": true},
            {"name": "texto", "type": "nvarchar(20)", "output": true},
            {"name": "media", "type": "decimal(10,2)", "output": true},
            {"name": "cuando", "type": "datetime2", "output": true},
            {"name": "bin", "type": "varbinary(10)", "output": true}
        ]),
    )
    .unwrap();
    let msg = ask(&rt, &mut rx, call).await;
    assert!(msg.get("error").is_none(), "{msg}");
    let result = payload(&msg);
    assert_eq!(
        result.get("recordsets"),
        Some(&variant!([[{"a": 2, "b": 40}], [{"x": "segundo"}]]))
    );
    let mut output = variant!({"total": 42, "texto": "suma 42", "media": 10.5, "cuando": "2024-05-06T07:08:09Z"});
    output
        .as_object_mut()
        .unwrap()
        .insert("bin".into(), Variant::bytes(vec![10, 11]));
    assert_eq!(result.get("output"), Some(&output));
    assert_eq!(result.get("returnValue"), Some(&variant!(7)));
    assert_eq!(msg.get("queryParams[2].value"), Some(&variant!(42)));
    rt.shutdown().await;
}

#[tokio::test]
#[ignore = "necesita un SQL Server: ver la cabecera del fichero"]
async fn reports_errors_and_keeps_working() {
    let (rt, mut rx) = start(vec![connection(json!({"pool": "1"})), mssql(json!({}))]);
    let msg = ask(&rt, &mut rx, Msg::with_payload("SELECT * FROM no_existe")).await;
    let error = msg.get("error").expect("sin error");
    assert_eq!(error.get("number"), Some(&variant!(208)));
    assert_eq!(error.get("code"), Some(&variant!("EREQUEST")));
    assert!(
        error
            .get("message")
            .and_then(Variant::as_str)
            .unwrap()
            .contains("no_existe")
    );

    // La conexión (la única del pool) sigue sirviendo.
    let msg = ask(&rt, &mut rx, Msg::with_payload("SELECT 1 AS uno")).await;
    assert_eq!(payload(&msg), &variant!([{"uno": 1}]));
    assert!(msg.get("error").is_none());
    rt.shutdown().await;

    // Con throwErrors, el error va a los catch y no a la salida.
    let (rt, mut rx) = start(vec![
        connection(json!({})),
        mssql(json!({"throwErrors": 1, "query": "SELECT 1/0 AS x"})),
        json!({"id": "catch", "type": "catch", "z": "f1", "scope": null, "wires": [["caught"]]}),
        json!({"id": "caught", "type": "sink", "z": "f1"}),
    ]);
    rt.send("sql", Msg::new()).await.unwrap();
    let (sink, msg) = next(&mut rx).await;
    assert_eq!(sink, "caught");
    assert!(
        msg.get("error.message")
            .and_then(Variant::as_str)
            .unwrap()
            .contains("Divide by zero"),
        "{msg}"
    );
    assert_eq!(msg.get("_error.number"), Some(&variant!(8134)));
    rt.shutdown().await;
}

#[tokio::test]
#[ignore = "necesita un SQL Server: ver la cabecera del fichero"]
async fn renders_mustache_and_parses_json() {
    let (rt, mut rx) = start(vec![
        connection(json!({"parseJSON": true})),
        mssql(
            json!({"query": "SELECT {{payload.n}} AS n, '{{{payload.texto}}}' AS t FOR JSON PATH"}),
        ),
    ]);
    let msg = ask(
        &rt,
        &mut rx,
        Msg::with_payload(variant!({"n": 5, "texto": "a/b"})),
    )
    .await;
    assert_eq!(payload(&msg), &variant!([[{"n": 5, "t": "a/b"}]]));
    assert_eq!(
        msg.get("query"),
        Some(&variant!("SELECT 5 AS n, 'a/b' AS t FOR JSON PATH"))
    );
    rt.shutdown().await;
}

#[tokio::test]
#[ignore = "necesita un SQL Server: ver la cabecera del fichero"]
async fn runs_requests_in_parallel_up_to_the_pool_size() {
    let (rt, mut rx) = start(vec![
        connection(json!({"pool": "4"})),
        mssql(json!({"query": "WAITFOR DELAY '00:00:00.500'; SELECT 1 AS uno"})),
    ]);
    // Calienta el pool para no medir las conexiones.
    for _ in 0..4 {
        rt.send("sql", Msg::new()).await.unwrap();
    }
    for _ in 0..4 {
        next(&mut rx).await;
    }
    let started = Instant::now();
    for _ in 0..8 {
        rt.send("sql", Msg::new()).await.unwrap();
    }
    for _ in 0..8 {
        let (_, msg) = next(&mut rx).await;
        assert_eq!(payload(&msg), &variant!([{"uno": 1}]));
    }
    let elapsed = started.elapsed();
    // 8 peticiones de medio segundo, de 4 en 4: algo más de un segundo.
    assert!(
        elapsed >= Duration::from_millis(1000) && elapsed < Duration::from_millis(1900),
        "{elapsed:?}"
    );
    rt.shutdown().await;
}

#[tokio::test]
#[ignore = "necesita un SQL Server: ver la cabecera del fichero"]
async fn discards_connections_after_a_timeout() {
    let (rt, mut rx) = start(vec![
        connection(json!({"pool": "1", "requestTimeout": "300"})),
        mssql(json!({})),
    ]);
    let msg = ask(
        &rt,
        &mut rx,
        Msg::with_payload("WAITFOR DELAY '00:00:02'; SELECT 1 AS uno"),
    )
    .await;
    assert_eq!(msg.get("error.code"), Some(&variant!("ETIMEOUT")), "{msg}");
    // La conexión quedó a medio leer: el pool abre otra.
    let msg = ask(&rt, &mut rx, Msg::with_payload("SELECT 2 AS dos")).await;
    assert_eq!(payload(&msg), &variant!([{"dos": 2}]), "{msg}");
    rt.shutdown().await;
}

#[tokio::test]
#[ignore = "necesita un SQL Server: ver la cabecera del fichero"]
async fn reports_login_failures() {
    let (rt, mut rx) = start(vec![
        connection(json!({"credentials": {"username": "sa", "password": "mala"}})),
        mssql(json!({"query": "SELECT 1"})),
    ]);
    let msg = ask(&rt, &mut rx, Msg::new()).await;
    let message = msg
        .get("error.message")
        .and_then(Variant::as_str)
        .unwrap_or_default();
    assert!(message.contains("Login failed"), "{msg}");
    assert_eq!(msg.get("error.code"), Some(&variant!("ELOGIN")));
    rt.shutdown().await;
}
