//! El nodo `xml`, en los dos sentidos.
//!
//! El comportamiento de referencia es el de `70-XML.js` de Node-RED 5.0; los
//! resultados esperados son los que da su `xml2js` (0.6) con esas entradas.

mod common;

use common::{Arrivals, assert_quiet, deploy, next, try_deploy};
use ferrored::{Msg, Runtime, Variant, variant};
use serde_json::{Value, json};

/// Un nodo `xml` con la configuración dada sobre la que trae el editor.
fn xml(config: Value) -> Value {
    let mut node = json!({
        "id": "n", "type": "xml", "z": "tab", "name": "", "property": "payload", "attr": "",
        "chr": "", "x": 330, "y": 80, "wires": [["out"]]
    });
    for (key, value) in config.as_object().unwrap() {
        node[key] = value.clone();
    }
    json!([
        {"id": "tab", "type": "tab", "label": "Flujo 1"},
        node,
        {"id": "c", "type": "catch", "z": "tab", "scope": null, "wires": [["errores"]]},
        {"id": "out", "type": "sink", "z": "tab", "wires": []},
        {"id": "errores", "type": "sink", "z": "tab", "wires": []}
    ])
}

fn with_options(payload: impl Into<Variant>, options: Value) -> Msg {
    let mut msg = Msg::with_payload(payload);
    if !options.is_null() {
        msg.set("options", Variant::from(options)).unwrap();
    }
    msg
}

async fn output(rx: &mut Arrivals) -> Msg {
    let (sink, msg) = next(rx).await;
    assert_eq!(sink, "out", "{msg}");
    msg
}

/// Envía el mensaje y devuelve el error que llega al `catch`.
async fn failure(rt: &Runtime, rx: &mut Arrivals, msg: Msg) -> String {
    rt.send("n", msg).await.unwrap();
    let (sink, msg) = next(rx).await;
    assert_eq!(sink, "errores", "{msg}");
    msg.get("error.message")
        .and_then(Variant::as_str)
        .unwrap()
        .to_string()
}

/// El payload convertido con esas `msg.options`.
async fn convert(payload: impl Into<Variant>, options: Value) -> Value {
    let (rt, mut rx) = deploy(xml(json!({})));
    rt.send("n", with_options(payload, options)).await.unwrap();
    let msg = output(&mut rx).await;
    rt.shutdown().await;
    msg.get("payload").unwrap().to_json()
}

const PLANT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE planta>
<planta id="7">
  <sala nombre="norte">21.5</sala>
  <sala nombre="sur &amp; este"><![CDATA[a < b]]> fin</sala>
  <!-- nota --><nota>hola &#233; &lt;</nota>
  <vacio/>
</planta>
"#;

#[tokio::test(start_paused = true)]
async fn parses_like_xml2js() {
    assert_eq!(
        convert(PLANT, Value::Null).await,
        json!({"planta": {
            "$": {"id": "7"},
            "sala": [
                {"_": "21.5", "$": {"nombre": "norte"}},
                {"_": "a < b fin", "$": {"nombre": "sur & este"}}
            ],
            "nota": ["hola é <"],
            "vacio": [""]
        }})
    );
    assert_eq!(convert("  \n", Value::Null).await, Value::Null);
    assert_eq!(
        convert("\u{feff}<a>&nbsp;&EURO;</a>", Value::Null).await,
        json!({"a": "\u{a0}€"})
    );
}

#[tokio::test(start_paused = true)]
async fn parse_options() {
    let cases = [
        (
            json!({"explicitArray": false, "mergeAttrs": true, "explicitRoot": false}),
            json!({
                "id": "7",
                "sala": [
                    {"_": "21.5", "nombre": "norte"},
                    {"_": "a < b fin", "nombre": "sur & este"}
                ],
                "nota": "hola é <",
                "vacio": ""
            }),
        ),
        (
            json!({"ignoreAttrs": true, "emptyTag": "nada", "normalizeTags": true}),
            json!({"planta": {
                "sala": ["21.5", "a < b fin"], "nota": ["hola é <"], "vacio": ["nada"]
            }}),
        ),
    ];
    for (options, expected) in cases {
        assert_eq!(convert(PLANT, options).await, expected);
    }
    assert_eq!(
        convert(
            r#"<A x="1"> hola   y  adiós <B>z</B></A>"#,
            json!({"explicitChildren": true, "preserveChildrenOrder": true,
                   "charsAsChildren": true, "trim": true, "normalize": true}),
        )
        .await,
        json!({"A": {
            "_": "hola y adiós", "$": {"x": "1"}, "#name": "A",
            "$$": [
                {"#name": "__text__", "_": "hola y adiós"},
                {"_": "z", "#name": "B", "$$": [{"#name": "__text__", "_": "z"}]}
            ],
            "B": [{"_": "z", "$$": [{"#name": "__text__", "_": "z"}]}]
        }})
    );
    assert_eq!(
        convert(
            r#"<A x="1">t<B>z</B></A>"#,
            json!({"explicitChildren": true, "childkey": "hijos", "explicitCharkey": true}),
        )
        .await,
        json!({"A": {"$": {"x": "1"}, "_": "t", "hijos": {"B": [{"_": "z"}]}}})
    );
}

/// Las claves del nodo mandan sobre las de `msg.options` y quedan en ellas.
#[tokio::test(start_paused = true)]
async fn attribute_and_text_keys() {
    let (rt, mut rx) = deploy(xml(
        json!({"attr": "@", "chr": "#", "property": "datos.doc"}),
    ));
    let mut msg = with_options("intacto", json!({"attrkey": "otra", "trim": true}));
    msg.set("datos.doc", r#"<a b="1"> x </a>"#).unwrap();
    rt.send("n", msg).await.unwrap();
    let msg = output(&mut rx).await;
    let expected = variant!({"a": {"@": {"b": "1"}, "#": "x"}});
    assert_eq!(msg.get("datos.doc"), Some(&expected));
    assert_eq!(msg.get("payload"), Some(&variant!("intacto")));
    assert_eq!(msg.get("options.attrkey"), Some(&variant!("@")));
    // Con esas opciones, el camino de vuelta usa las mismas claves.
    rt.send("n", msg).await.unwrap();
    let msg = output(&mut rx).await;
    assert_eq!(
        msg.get("datos.doc").and_then(Variant::as_str),
        Some(concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            "\n",
            r#"<a b="1">x</a>"#
        ))
    );
    // Sin la propiedad, el mensaje pasa como está.
    rt.send("n", Msg::with_payload("tal cual")).await.unwrap();
    let msg = output(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!("tal cual")));
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn builds_like_xml2js() {
    const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
    let room = json!({"sala": {
        "$": {"id": 7, "n": "a\"<b"}, "_": "x & y",
        "medida": [1, {"$": {"u": "C"}, "_": 2.5}], "vacio": "", "nulo": null, "si": true
    }});
    let compact = concat!(
        r#"<sala id="7" n="a&quot;&lt;b">x &amp; y<medida>1</medida>"#,
        r#"<medida u="C">2.5</medida><vacio/><nulo/><si>true</si></sala>"#
    );
    assert_eq!(
        convert(room.clone(), Value::Null).await,
        json!(format!("{HEAD}{compact}"))
    );
    // Con `msg.options`, xml2js escribe con sangría salvo que se diga que no.
    let pretty = concat!(
        "\n<sala id=\"7\" n=\"a&quot;&lt;b\">\n  x &amp; y\n  <medida>1</medida>\n",
        "  <medida u=\"C\">2.5</medida>\n  <vacio/>\n  <nulo/>\n  <si>true</si>\n</sala>"
    );
    assert_eq!(
        convert(room, json!({})).await,
        json!(format!("{HEAD}{pretty}"))
    );
    assert_eq!(
        convert(
            json!({"a": 1, "b": "<x>"}),
            json!({"rootName": "datos", "cdata": true, "headless": true,
                   "renderOpts": {"pretty": true, "indent": "\t", "newline": "\r\n"}}),
        )
        .await,
        json!("<datos>\r\n\t<a>1</a>\r\n\t<b><![CDATA[<x>]]></b>\r\n</datos>")
    );
    assert_eq!(
        convert(
            json!([{"a": 1}, {"a": 2, "b": 3}]),
            json!({"renderOpts": {"pretty": false}, "xmldec": {"version": "1.0"}}),
        )
        .await,
        json!(r#"<?xml version="1.0"?><root><a>1</a><a>2</a><b>3</b></root>"#)
    );
}

#[tokio::test(start_paused = true)]
async fn unsupported_options_fail() {
    let (rt, mut rx) = deploy(xml(json!({})));
    for (options, name) in [
        (json!({"xmlns": true}), "msg.options.xmlns"),
        (json!({"strict": false}), "msg.options.strict"),
        (json!({"doctype": {"sysID": "x"}}), "msg.options.doctype"),
        (json!({"loQueSea": 1}), "msg.options.loQueSea"),
        (json!({"trim": "sí"}), "msg.options.trim"),
        (
            json!({"renderOpts": {"width": 80}}),
            "msg.options.renderOpts.width",
        ),
    ] {
        for payload in [variant!("<a/>"), variant!({"a": 1})] {
            let msg = with_options(payload, options.clone());
            let error = failure(&rt, &mut rx, msg).await;
            assert!(error.contains(name), "{options}: {error}");
        }
    }
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn malformed_xml_reaches_catch() {
    let (rt, mut rx) = deploy(xml(json!({})));
    for text in [
        "hola",
        "<a>",
        "<a></b>",
        "<a><b></a></b>",
        "<a b=1/>",
        "<a b/>",
        r#"<a b="1" b="2"/>"#,
        r#"<a b="1"c="2"/>"#,
        r#"<a b="1/>"#,
        "<a>&nada;</a>",
        "<a>&#0;</a>",
        "<a>&#x110000;</a>",
        "<a>x & y</a>",
        "<1a/>",
        "texto<a/>",
        "<a><!-- x -- y --></a>",
        "<a><![CDATA[x</a>",
        "<a><? x?></a>",
        "<a><?xml version=\"1.0\"?></a>",
        "<?xml version=\"dos\"?><a/>",
        "<!-- solo un comentario -->",
        "<a _=\"1\"><_/></a>",
    ] {
        let mut msg = Msg::with_payload(text);
        msg.set("topic", "t").unwrap();
        rt.send("n", msg).await.unwrap();
        let (sink, msg) = next(&mut rx).await;
        assert_eq!(sink, "errores", "{text}: {msg}");
        // El mensaje llega al `catch` como entró.
        assert_eq!(msg.get("payload"), Some(&variant!(text)));
        assert_eq!(msg.get("topic"), Some(&variant!("t")));
    }
    // Y el nodo sigue funcionando.
    rt.send("n", Msg::with_payload("<a>1</a>")).await.unwrap();
    let msg = output(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!({"a": "1"})));
    rt.shutdown().await;
}

/// Las entidades del documento no se resuelven: ni se expanden sin fin ni
/// leen ficheros.
#[tokio::test(start_paused = true)]
async fn document_entities_are_rejected() {
    let (rt, mut rx) = deploy(xml(json!({})));
    let laughs = r#"<!DOCTYPE l [<!ENTITY a "ja"><!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;">
        <!ENTITY c "&b;&b;&b;&b;&b;&b;&b;&b;">]><l>&c;</l>"#;
    let error = failure(&rt, &mut rx, Msg::with_payload(laughs)).await;
    assert!(error.contains("«&c;»"), "{error}");
    let file = r#"<!DOCTYPE l [<!ENTITY f SYSTEM "file:///etc/hostname">]><l a="&f;"/>"#;
    let error = failure(&rt, &mut rx, Msg::with_payload(file)).await;
    assert!(error.contains("«&f;»"), "{error}");
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn nesting_is_limited() {
    let (rt, mut rx) = deploy(xml(json!({})));
    let deep = |levels: usize| ["<a>".repeat(levels), "</a>".repeat(levels)].concat();
    // Hasta el límite se lee y se vuelve a escribir.
    rt.send("n", Msg::with_payload(deep(256))).await.unwrap();
    let msg = output(&mut rx).await;
    rt.send("n", msg).await.unwrap();
    let msg = output(&mut rx).await;
    let text = msg.get("payload").and_then(Variant::as_str).unwrap();
    assert!(text.ends_with(&format!("<a><a/>{}", "</a>".repeat(255))));
    // Un nivel más, o los que sean, es un error.
    for text in [deep(257), "<a>".repeat(1_000_000)] {
        let error = failure(&rt, &mut rx, Msg::with_payload(text)).await;
        assert!(error.contains("256"), "{error}");
    }
    let mut value = variant!("fondo");
    for _ in 0..300 {
        value = Variant::Object([("a".to_string(), value)].into_iter().collect());
    }
    let error = failure(&rt, &mut rx, Msg::with_payload(value)).await;
    assert!(error.contains("256"), "{error}");
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn values_that_cannot_be_written() {
    let (rt, mut rx) = deploy(xml(json!({})));
    for payload in [
        variant!({"no vale": 1}),
        variant!({"a": {"?pi": "x"}}),
        variant!({"a": {"$": {"b": {}}}}),
        variant!({"a": {"_": {"b": 1}}}),
        variant!({"a": "\u{1}"}),
        variant!([{"a": 1}]),
        variant!(["a", "b"]),
        variant!(null),
        Variant::Bytes(b"<a/>".to_vec().into()),
    ] {
        let error = failure(&rt, &mut rx, Msg::with_payload(payload.clone())).await;
        assert!(!error.is_empty(), "{payload:?}");
    }
    // Los números y los booleanos solo dejan un aviso, como en Node-RED.
    rt.send("n", Msg::with_payload(7)).await.unwrap();
    rt.send("n", Msg::with_payload(true)).await.unwrap();
    assert_quiet(&mut rx).await;
    rt.shutdown().await;
}

/// Los bytes que haya en el resto del mensaje no se tocan.
#[tokio::test(start_paused = true)]
async fn other_bytes_are_untouched() {
    let (rt, mut rx) = deploy(xml(json!({})));
    let bytes = Variant::Bytes(vec![0, 0xff, b'<'].into());
    let mut msg = Msg::with_payload("<a/>");
    msg.set("crudo", bytes.clone()).unwrap();
    rt.send("n", msg).await.unwrap();
    assert_eq!(output(&mut rx).await.get("crudo"), Some(&bytes));
    rt.shutdown().await;
}

#[test]
fn wrong_property_fails_to_deploy() {
    assert!(try_deploy(xml(json!({"property": "a["}))).is_err());
}

/// Un nodo antiguo, sin `property`, convierte el payload.
#[tokio::test(start_paused = true)]
async fn old_configuration() {
    let flow = json!([
        {"id": "tab", "type": "tab"},
        {"id": "n", "type": "xml", "z": "tab", "name": "", "attr": "", "chr": "", "wires": [["out"]]},
        {"id": "out", "type": "sink", "z": "tab", "wires": []}
    ]);
    let (rt, mut rx) = deploy(flow);
    rt.send("n", Msg::with_payload("<a>1</a>")).await.unwrap();
    let msg = output(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!({"a": "1"})));
    rt.shutdown().await;
}
