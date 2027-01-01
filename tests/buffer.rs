//! `Buffer` en el nodo `function`: la salida de cada expresión es la del
//! `Buffer` de Node.js 22, y los bytes entran y salen siendo `Buffer`.

mod common;

use common::{deploy, next};
use ferrored::{Msg, Variant, variant};
use serde_json::{Value, json};

/// Cada expresión, con lo que da en Node.js: el valor como JSON (los bytes,
/// `0x` y hexadecimal) o el nombre y el código del error.
const CASES: &[(&str, &str)] = &[
    ("Buffer.from('añ😀')", r#""0x61c3b1f09f9880""#),
    ("Buffer.from('añ😀', 'UTF-8').length", "7"),
    (r#"Buffer.from('\ud800x')"#, r#""0xefbfbd78""#),
    ("Buffer.from('añ€', 'latin1')", r#""0x61f1ac""#),
    ("Buffer.from('añ', 'binary')", r#""0x61f1""#),
    ("Buffer.from('añ', 'ascii')", r#""0x61f1""#),
    ("Buffer.from('a€😀', 'utf16le')", r#""0x6100ac203dd800de""#),
    ("Buffer.from('a€', 'ucs-2')", r#""0x6100ac20""#),
    ("Buffer.from('00ffAb1', 'hex')", r#""0x00ffab""#),
    ("Buffer.from('00zz11', 'hex')", r#""0x00""#),
    (r#"Buffer.from(' aG9s\nYQ ', 'base64')"#, r#""0x686f6c61""#),
    ("Buffer.from('aG9sYQ==basura', 'base64')", r#""0x686f6c61""#),
    ("Buffer.from('-_-_', 'base64')", r#""0xfbffbf""#),
    ("Buffer.from('+/+/', 'base64url')", r#""0xfbffbf""#),
    ("Buffer.from('x', 'rara')", "TypeError ERR_UNKNOWN_ENCODING"),
    (
        "Buffer.from([1, 256, -1, '7', 2.9, 'x'])",
        r#""0x0100ff070200""#,
    ),
    ("Buffer.from({length: 2, 0: 5, 1: 6})", r#""0x0506""#),
    (
        "Buffer.from(JSON.parse(JSON.stringify(Buffer.from('hola'))))",
        r#""0x686f6c61""#,
    ),
    ("Buffer.from(new String('hola'))", r#""0x686f6c61""#),
    ("Buffer.from(new Uint16Array([1, 513]))", r#""0x0101""#),
    ("Buffer.from(5)", "TypeError ERR_INVALID_ARG_TYPE"),
    ("Buffer.from(null)", "TypeError ERR_INVALID_ARG_TYPE"),
    ("Buffer.from({})", "TypeError ERR_INVALID_ARG_TYPE"),
    (
        "(() => { const a = new Uint8Array([1, 2, 3, 4]); const b = Buffer.from(a.buffer, 1, 2); a[1] = 9; return b; })()",
        r#""0x0903""#,
    ),
    (
        "(() => { const a = Buffer.from([1, 2]); const b = Buffer.from(a); a[0] = 9; return b; })()",
        r#""0x0102""#,
    ),
    ("new Buffer('hola')", r#""0x686f6c61""#),
    ("Buffer.alloc(3)", r#""0x000000""#),
    ("Buffer.alloc(5, 'ab')", r#""0x6162616261""#),
    ("Buffer.alloc(4, 7)", r#""0x07070707""#),
    ("Buffer.alloc(5, 'YWI=', 'base64')", r#""0x6162616261""#),
    ("Buffer.alloc(-1)", "RangeError ERR_OUT_OF_RANGE"),
    ("Buffer.alloc('5')", "TypeError ERR_INVALID_ARG_TYPE"),
    ("Buffer.allocUnsafe(4).length", "4"),
    ("Buffer.of(1, 2, 300)", r#""0x01022c""#),
    (
        "Buffer.concat([Buffer.from('ho'), new Uint8Array([108, 97])])",
        r#""0x686f6c61""#,
    ),
    ("Buffer.concat([Buffer.from('hola')], 2)", r#""0x686f""#),
    (
        "Buffer.concat([Buffer.from('hola')], 6)",
        r#""0x686f6c610000""#,
    ),
    ("Buffer.concat([])", r#""0x""#),
    ("Buffer.concat(['hola'])", "TypeError ERR_INVALID_ARG_TYPE"),
    ("Buffer.concat('hola')", "TypeError ERR_INVALID_ARG_TYPE"),
    ("Buffer.isBuffer(Buffer.alloc(1))", "true"),
    ("Buffer.isBuffer(new Uint8Array(1))", "false"),
    ("Buffer.isEncoding('UTF8')", "true"),
    ("Buffer.isEncoding('rara')", "false"),
    ("Buffer.byteLength('añ😀')", "7"),
    ("Buffer.byteLength('aG9sYQ==', 'base64')", "4"),
    ("Buffer.byteLength('abcd', 'hex')", "2"),
    ("Buffer.byteLength('añ', 'latin1')", "2"),
    ("Buffer.byteLength('añ', 'utf16le')", "4"),
    ("Buffer.byteLength(new ArrayBuffer(7))", "7"),
    ("Buffer.byteLength(7)", "TypeError ERR_INVALID_ARG_TYPE"),
    (
        "Buffer.compare(Buffer.from([1, 2]), Buffer.from([1, 3]))",
        "-1",
    ),
    ("Buffer.from('hola') instanceof Uint8Array", "true"),
    ("Buffer.from('hola').constructor === Buffer", "true"),
    (
        "Buffer.from([0xff, 0x61, 0xe2, 0x82]).toString()",
        r#""�a�""#,
    ),
    ("Buffer.from([0x61, 0xf1]).toString('latin1')", r#""añ""#),
    ("Buffer.from([0x61, 0xf1]).toString('ascii')", r#""aq""#),
    (
        "Buffer.from([0, 0xab, 0xff]).toString('hex')",
        r#""00abff""#,
    ),
    (
        "Buffer.from([0xfb, 0xff, 0xfe, 1]).toString('base64')",
        r#""+//+AQ==""#,
    ),
    (
        "Buffer.from([0xfb, 0xff, 0xfe, 1]).toString('base64url')",
        r#""-__-AQ""#,
    ),
    (
        "Buffer.from('a€😀', 'utf16le').toString('utf16le')",
        r#""a€😀""#,
    ),
    ("Buffer.from([97, 0, 98]).toString('ucs2')", r#""a""#),
    (
        "Buffer.from('hola mundo').toString('utf8', 5)",
        r#""mundo""#,
    ),
    (
        "Buffer.from('hola mundo').toString('utf8', 1, 4)",
        r#""ola""#,
    ),
    (
        "Buffer.from('hola mundo').toString(undefined, -3, 400)",
        r#""hola mundo""#,
    ),
    ("Buffer.from('hola mundo').toString('utf8', 6, 2)", r#""""#),
    (
        "Buffer.from('hola').toString('rara')",
        "TypeError ERR_UNKNOWN_ENCODING",
    ),
    ("String(Buffer.from('hola'))", r#""hola""#),
    ("Buffer.from('hola') + ''", r#""hola""#),
    (
        "JSON.stringify({a: Buffer.from([1, 2])})",
        r#""{\"a\":{\"type\":\"Buffer\",\"data\":[1,2]}}""#,
    ),
    ("Buffer.from('hola mundo').slice(-5, -1)", r#""0x6d756e64""#),
    ("Buffer.from('hola mundo').subarray(5)", r#""0x6d756e646f""#),
    (
        "Buffer.isBuffer(Buffer.from('hola').slice(1).subarray(1).map((x) => x + 1))",
        "true",
    ),
    (
        "(() => { const a = Buffer.from('hola'); a.slice(1)[0] = 65; return a; })()",
        r#""0x68416c61""#,
    ),
    (
        "Buffer.from('hola').equals(new Uint8Array([104, 111, 108, 97]))",
        "true",
    ),
    ("Buffer.from('hola').equals(Buffer.from('holb'))", "false"),
    (
        "Buffer.from('hola').equals('hola')",
        "TypeError ERR_INVALID_ARG_TYPE",
    ),
    ("Buffer.from([1, 2, 3]).compare(Buffer.from([1, 2]))", "1"),
    (
        "Buffer.from([1, 2, 3, 4]).compare(Buffer.from([9, 2, 3]), 1, 3, 1, 3)",
        "0",
    ),
    (
        "Buffer.from([1, 2]).compare(Buffer.from([1, 2]), 0, 5)",
        "RangeError ERR_OUT_OF_RANGE",
    ),
    (
        "(() => { const a = Buffer.alloc(4); return [Buffer.from('hola').copy(a, 1), a]; })()",
        r#"[3,"0x00686f6c"]"#,
    ),
    (
        "(() => { const a = Buffer.alloc(4); return [Buffer.from('hola').copy(a, 0, 1, 3), a]; })()",
        r#"[2,"0x6f6c0000"]"#,
    ),
    (
        "(() => { const a = Buffer.from('abcdef'); return [a.copy(a, 2, 0, 4), a]; })()",
        r#"[4,"0x616261626364"]"#,
    ),
    ("Buffer.from('hola').copy(Buffer.alloc(2), 5)", "0"),
    (
        "Buffer.from('hola').copy(Buffer.alloc(2), 0, 9)",
        "RangeError ERR_OUT_OF_RANGE",
    ),
    ("Buffer.alloc(6).fill('añ')", r#""0x61c3b161c3b1""#),
    ("Buffer.alloc(5).fill('abc', 1, 4)", r#""0x0061626300""#),
    ("Buffer.alloc(3).fill('ff00', 'hex')", r#""0xff00ff""#),
    ("Buffer.alloc(3).fill(257)", r#""0x010101""#),
    ("Buffer.alloc(3).fill('')", r#""0x000000""#),
    (
        "Buffer.alloc(4).fill(Buffer.from([1, 2, 3]))",
        r#""0x01020301""#,
    ),
    (
        "Buffer.alloc(3).fill('zz', 'hex')",
        "TypeError ERR_INVALID_ARG_VALUE",
    ),
    ("Buffer.alloc(3).fill(1, 5)", r#""0x000000""#),
    ("Buffer.from('hola hola').indexOf('ola')", "1"),
    ("Buffer.from('hola hola').indexOf('ola', 2)", "6"),
    ("Buffer.from('hola hola').indexOf('ola', -3)", "6"),
    ("Buffer.from('hola hola').indexOf(Buffer.from('la h'))", "2"),
    ("Buffer.from('hola hola').indexOf(108)", "2"),
    ("Buffer.from('hola hola').indexOf('686f', 'hex')", "0"),
    ("Buffer.from('hola hola').indexOf('')", "0"),
    ("Buffer.from('hola hola').indexOf('', 50)", "9"),
    ("Buffer.from('hola hola').indexOf('nada')", "-1"),
    (
        "Buffer.from('hola hola').indexOf({})",
        "TypeError ERR_INVALID_ARG_TYPE",
    ),
    ("Buffer.from('hola hola').lastIndexOf('ola')", "6"),
    ("Buffer.from('hola hola').lastIndexOf('ola', 5)", "1"),
    ("Buffer.from('hola hola').lastIndexOf('hola', -20)", "-1"),
    ("Buffer.from('hola hola').includes('mundo')", "false"),
    ("Buffer.from('hola hola').includes('hola', 1)", "true"),
    (
        "(() => { const a = Buffer.alloc(6); return [a.write('año'), a]; })()",
        r#"[4,"0x61c3b16f0000"]"#,
    ),
    (
        "(() => { const a = Buffer.alloc(3); return [a.write('a€'), a]; })()",
        r#"[1,"0x610000"]"#,
    ),
    (
        "(() => { const a = Buffer.alloc(6); return [a.write('abcdef', 2, 3), a]; })()",
        r#"[3,"0x000061626300"]"#,
    ),
    (
        "(() => { const a = Buffer.alloc(6); return [a.write('0102', 1, 'hex'), a]; })()",
        r#"[2,"0x000102000000"]"#,
    ),
    (
        "(() => { const a = Buffer.alloc(3); return [a.write('ab', 'utf16le'), a]; })()",
        r#"[2,"0x610000"]"#,
    ),
    (
        "Buffer.alloc(3).write('a', 4)",
        "RangeError ERR_OUT_OF_RANGE",
    ),
    ("Buffer.alloc(3).write(5)", "TypeError ERR_INVALID_ARG_TYPE"),
    ("Buffer.from([1, 2, 3, 4]).readUInt8(1)", "2"),
    ("Buffer.from([255]).readInt8()", "-1"),
    ("Buffer.from([1, 2, 3, 0xff]).readUInt16LE(2)", "65283"),
    ("Buffer.from([1, 2, 3, 0xff]).readUint16BE(2)", "1023"),
    ("Buffer.from([1, 2, 0xff, 0xfe]).readInt16LE(2)", "-257"),
    ("Buffer.from([1, 2, 3, 0xff]).readUInt32LE()", "4278387201"),
    ("Buffer.from([0xff, 2, 3, 4]).readUInt32BE(0)", "4278321924"),
    ("Buffer.from([0xff, 2, 3, 4]).readInt32BE(0)", "-16645372"),
    ("Buffer.from([0xff, 2, 3, 4]).readInt32LE(0)", "67306239"),
    ("Buffer.from([0x41, 0x48, 0, 0]).readFloatBE(0)", "12.5"),
    ("Buffer.from([0, 0, 0x48, 0x41]).readFloatLE(0)", "12.5"),
    (
        "Buffer.from('400921fb54442d18', 'hex').readDoubleBE(0)",
        "3.141592653589793",
    ),
    (
        "Buffer.from('ffffffffffffff7f', 'hex').readBigInt64LE(0)",
        r#""9223372036854775807n""#,
    ),
    (
        "Buffer.from('ffffffffffffffff', 'hex').readBigUInt64BE(0)",
        r#""18446744073709551615n""#,
    ),
    (
        "Buffer.from([1, 2, 3, 4, 5, 6]).readUIntBE(0, 6)",
        "1108152157446",
    ),
    ("Buffer.from([1, 2, 3, 4, 5, 6]).readUIntLE(1, 3)", "262914"),
    ("Buffer.from([0xff, 0xff, 0xfe]).readIntBE(0, 3)", "-2"),
    ("Buffer.from([0xfe, 0xff, 0xff]).readIntLE(0, 3)", "-2"),
    (
        "Buffer.from([1, 2]).readUInt16LE(1)",
        "RangeError ERR_OUT_OF_RANGE",
    ),
    (
        "Buffer.from([1, 2]).readUInt32LE(0)",
        "RangeError ERR_BUFFER_OUT_OF_BOUNDS",
    ),
    (
        "Buffer.from([1, 2]).readUInt8(1.5)",
        "RangeError ERR_OUT_OF_RANGE",
    ),
    (
        "Buffer.from([1, 2]).readUInt8('0')",
        "TypeError ERR_INVALID_ARG_TYPE",
    ),
    (
        "Buffer.from([1, 2]).readUIntBE(0, 7)",
        "RangeError ERR_OUT_OF_RANGE",
    ),
    (
        "(() => { const a = Buffer.alloc(12); return [a.writeUInt8(200), a.writeInt8(-2, 1), a.writeUInt16LE(513, 2), a.writeInt16BE(-3, 4), a.writeUInt32BE(1e9, 6), a]; })()",
        r#"[1,2,4,6,10,"0xc8fe0102fffd3b9aca000000"]"#,
    ),
    (
        "(() => { const a = Buffer.alloc(12); return [a.writeInt32LE(-5, 0), a.writeFloatLE(12.5, 4), a.writeFloatBE(-1, 8), a]; })()",
        r#"[4,8,12,"0xfbffffff00004841bf800000"]"#,
    ),
    (
        "(() => { const a = Buffer.alloc(24); return [a.writeDoubleLE(Math.PI, 0), a.writeBigInt64BE(-2n, 8), a.writeBigUInt64LE(3n, 16), a]; })()",
        r#"[8,16,24,"0x182d4454fb210940fffffffffffffffe0300000000000000"]"#,
    ),
    (
        "(() => { const a = Buffer.alloc(12); return [a.writeUIntBE(0x010203, 0, 3), a.writeIntLE(-2, 3, 6), a.writeUintLE(258, 9, 2), a]; })()",
        r#"[3,9,11,"0x010203feffffffffff020100"]"#,
    ),
    (
        "Buffer.alloc(1).writeUInt8(256)",
        "RangeError ERR_OUT_OF_RANGE",
    ),
    (
        "Buffer.alloc(2).writeInt16LE(-32769)",
        "RangeError ERR_OUT_OF_RANGE",
    ),
    ("Buffer.alloc(8).writeBigInt64LE(5)", "TypeError undefined"),
    (
        "Buffer.alloc(3).writeUIntBE(70000, 0, 2)",
        "RangeError ERR_OUT_OF_RANGE",
    ),
    ("Array.from(Buffer.from('ab').entries())", "[[0,97],[1,98]]"),
    ("[...Buffer.from('ab')]", "[97,98]"),
    ("Object.keys(Buffer.from('ab'))", r#"["0","1"]"#),
];

fn flow(code: &str) -> Value {
    json!([
        {"id": "fn", "type": "function", "func": code, "wires": [["out"]]},
        {"id": "c", "type": "catch", "scope": null, "wires": [["errores"]]},
        {"id": "out", "type": "sink", "wires": []},
        {"id": "errores", "type": "sink", "wires": []}
    ])
}

#[tokio::test(start_paused = true)]
async fn same_results_as_node() {
    let (rt, mut rx) = deploy(flow(
        "const show = (v) => JSON.stringify(v, function (k) {
             const x = this[k];
             return typeof x === 'bigint' ? `${x}n`
                 : x instanceof Uint8Array ? '0x' + Buffer.from(x).toString('hex')
                 : x === undefined ? 'undefined' : x;
         });
         msg.payload = msg.payload.map((code) => {
             try { return show((0, eval)(`(${code})`)); } catch (e) { return `${e.name} ${e.code}`; }
         });
         return msg;",
    ));
    let codes: Vec<&str> = CASES.iter().map(|(code, _)| *code).collect();
    rt.send("fn", Msg::with_payload(variant!(codes)))
        .await
        .unwrap();
    let (at, msg) = next(&mut rx).await;
    assert_eq!(at, "out", "{msg}");
    let got = msg.get("payload").and_then(Variant::as_array).unwrap();
    let wrong: Vec<String> = CASES
        .iter()
        .zip(got)
        .filter(|((_, expected), got)| got.as_str() != Some(expected))
        .map(|((code, expected), got)| format!("{code}\n   Node: {expected}\n   aquí: {got}"))
        .collect();
    assert_eq!(got.len(), CASES.len());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[tokio::test(start_paused = true)]
async fn bytes_arrive_and_leave_as_buffers() {
    let (rt, mut rx) = deploy(flow(
        "const llega = [msg.payload, msg.dentro[0].b, context.get('n') ?? Buffer.alloc(0), global.get('g'),
             RED.util.cloneMessage(msg).payload];
         context.set('n', msg.payload.slice(1));
         msg.son = llega.map((b) => Buffer.isBuffer(b));
         msg.textos = llega.map(String);
         msg.payload = Buffer.concat([msg.payload, Buffer.from('!')]);
         msg.trozo = msg.payload.subarray(1, 3);
         msg.dentro.push({b: Buffer.from('ff00', 'hex')});
         return msg;",
    ));
    rt.global_context()
        .set("g", Variant::bytes(&b"global"[..]))
        .unwrap();
    for second in ["", "ola"] {
        let mut msg = Msg::with_payload(Variant::bytes(&b"hola"[..]));
        let mut inner = variant!([{}]);
        inner.as_array_mut().unwrap()[0]
            .as_object_mut()
            .unwrap()
            .insert("b".into(), Variant::bytes(&b"x"[..]));
        msg.set("dentro", inner).unwrap();
        rt.send("fn", msg).await.unwrap();
        let (_, msg) = next(&mut rx).await;
        assert_eq!(
            msg.get("son"),
            Some(&variant!([true, true, true, true, true]))
        );
        assert_eq!(
            msg.get("textos"),
            Some(&variant!(["hola", "x", second, "global", "hola"]))
        );
        assert_eq!(msg.get("payload"), Some(&Variant::bytes(&b"hola!"[..])));
        assert_eq!(msg.get("trozo"), Some(&Variant::bytes(&b"ol"[..])));
        assert_eq!(msg.get("dentro[1].b"), Some(&Variant::bytes(vec![0xff, 0])));
    }
}

/// Una foto de 8 MB, con el límite de memoria de serie (256 MiB): ida y vuelta
/// por cada codificación, varias veces y escribiéndola en el log.
#[tokio::test(start_paused = true)]
async fn a_big_photo_fits() {
    let (rt, mut rx) = deploy(flow(
        "const foto = msg.payload;
         for (const c of ['base64', 'hex', 'latin1', 'base64url', 'utf16le']) {
             if (c !== 'utf16le' && !Buffer.from(foto.toString(c), c).equals(foto)) throw new Error(c);
         }
         node.warn({foto, texto: 'grande'});
         msg.donde = foto.indexOf('marca');
         msg.payload = Buffer.concat([foto.subarray(0, 10), foto.slice(10)]);
         return msg;",
    ));
    let mut photo: Vec<u8> = (0..8 * 1024 * 1024u32)
        .map(|i| (i % 241 + i / 65536) as u8)
        .collect();
    let end = photo.len();
    photo[end - 5..].copy_from_slice(b"marca");
    for _ in 0..3 {
        rt.send("fn", Msg::with_payload(Variant::bytes(photo.clone())))
            .await
            .unwrap();
        let (at, msg) = next(&mut rx).await;
        assert_eq!(at, "out", "{:?}", msg.get("error"));
        assert!(msg.get("payload").and_then(Variant::as_bytes).unwrap() == &photo);
        assert_eq!(
            msg.get("donde").and_then(Variant::as_u64),
            Some(end as u64 - 5)
        );
    }
}

/// Quien define su propio `Buffer` se queda con el suyo, y los bytes siguen
/// llegando.
#[tokio::test(start_paused = true)]
async fn the_user_can_replace_it() {
    let (rt, mut rx) = deploy(flow(
        "globalThis.Buffer = 'mío'; msg.payload = [Buffer, msg.payload.length, msg.payload.toString('hex')]; return msg;",
    ));
    rt.send("fn", Msg::with_payload(Variant::bytes(vec![1, 2])))
        .await
        .unwrap();
    let (_, msg) = next(&mut rx).await;
    assert_eq!(msg.get("payload"), Some(&variant!(["mío", 2, "0102"])));
}
