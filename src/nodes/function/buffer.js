// El `Buffer` de Node.js, con lo de uso corriente. Se evalúa la primera vez que
// una función lo usa o recibe bytes, no en todos los motores. Recibe las
// conversiones nativas (`native`) y `logging`, que dice si se está escribiendo
// en el log, y devuelve `Buffer`.
(function (native, logging) {
  "use strict";

  const fail = (Type, code, message) => Object.assign(new Type(message), { code });
  const badType = (what, wanted, value) =>
    fail(TypeError, "ERR_INVALID_ARG_TYPE", `${what} debe ser ${wanted}, no ${value === null ? "null" : typeof value}`);
  const outOfRange = (what, range, value) =>
    fail(RangeError, "ERR_OUT_OF_RANGE", `${what} está fuera de rango: debe ser ${range}, no ${String(value)}`);

  const NAMES = {
    utf8: "utf8", "utf-8": "utf8",
    hex: "hex", base64: "base64", base64url: "base64url",
    latin1: "latin1", binary: "latin1", ascii: "ascii",
    utf16le: "utf16le", "utf-16le": "utf16le", ucs2: "utf16le", "ucs-2": "utf16le",
  };
  const known = (name) => (typeof name === "string" ? NAMES[name.toLowerCase()] : undefined);
  const encodingOf = (name) => {
    if (name === undefined || name === null || name === "") return "utf8";
    const found = known(name);
    if (!found) throw fail(TypeError, "ERR_UNKNOWN_ENCODING", `codificación desconocida: ${String(name)}`);
    return found;
  };
  // Media pareja suplente no se puede pasar a UTF-8: va como U+FFFD.
  const encode = (text, encoding) => native.encode(text.toWellFormed(), encodingOf(encoding));

  const isBytes = (value) => value instanceof Uint8Array;
  const needBytes = (value, what) => {
    if (!isBytes(value)) throw badType(what, "un Buffer o un Uint8Array", value);
    return value;
  };
  const checkSize = (size) => {
    if (typeof size !== "number") throw badType("el tamaño", "un número", size);
    if (!(size >= 0 && size <= Number.MAX_SAFE_INTEGER)) throw outOfRange("el tamaño", "0 o más", size);
    return size;
  };

  class FastBuffer extends Uint8Array {}
  const wrap = (bytes) => Object.setPrototypeOf(bytes, FastBuffer.prototype);

  // Como en Node.js, se puede llamar con `new` y sin él.
  function Buffer(value, encodingOrOffset, length) {
    if (typeof value === "number") return Buffer.alloc(value);
    return Buffer.from(value, encodingOrOffset, length);
  }
  Object.setPrototypeOf(Buffer, Uint8Array);
  Buffer.prototype = FastBuffer.prototype;
  // `map`, `filter`, `subarray`… crean con esto.
  Object.defineProperty(Buffer, Symbol.species, { configurable: true, get: () => FastBuffer });

  const define = (target, methods) => {
    for (const [name, value] of Object.entries(methods)) {
      Object.defineProperty(target, name, { value, writable: true, configurable: true, enumerable: false });
    }
  };

  define(Buffer, {
    poolSize: 8192,
    from(value, encodingOrOffset, length) {
      if (typeof value === "string") return wrap(encode(value, encodingOrOffset));
      if (typeof value === "object" && value !== null) {
        if (value instanceof ArrayBuffer) return new FastBuffer(value, encodingOrOffset, length);
        if (ArrayBuffer.isView(value) || Array.isArray(value)) return new FastBuffer(value);
        const primitive = value.valueOf?.();
        if (primitive !== undefined && primitive !== null && primitive !== value) {
          return Buffer.from(primitive, encodingOrOffset, length);
        }
        if (value.type === "Buffer" && Array.isArray(value.data)) return new FastBuffer(value.data);
        if (typeof value.length === "number") return new FastBuffer(Array.from(value));
        const text = value[Symbol.toPrimitive]?.("string");
        if (typeof text === "string") return Buffer.from(text, encodingOrOffset);
      }
      throw badType("el primer argumento", "un texto, un Buffer, un ArrayBuffer o un array", value);
    },
    alloc(size, fill, encoding) {
      const buffer = new FastBuffer(checkSize(size));
      return fill === undefined || fill === 0 || size === 0 ? buffer : buffer.fill(fill, encoding);
    },
    allocUnsafe: (size) => new FastBuffer(checkSize(size)),
    allocUnsafeSlow: (size) => new FastBuffer(checkSize(size)),
    of: (...items) => new FastBuffer(items),
    concat(list, total) {
      if (!Array.isArray(list)) throw badType("la lista", "un array", list);
      list.forEach((item, i) => needBytes(item, `list[${i}]`));
      const size = total === undefined ? list.reduce((sum, item) => sum + item.length, 0) : checkSize(total);
      const joined = new FastBuffer(size);
      let at = 0;
      for (const item of list) {
        if (at >= size) break;
        joined.set(at + item.length > size ? item.subarray(0, size - at) : item, at);
        at += item.length;
      }
      return joined;
    },
    isBuffer: (value) => value instanceof Buffer,
    isEncoding: (name) => known(name) !== undefined,
    byteLength(value, encoding) {
      if (typeof value === "string") return native.byteLength(value.toWellFormed(), known(encoding) ?? "utf8");
      if (ArrayBuffer.isView(value) || value instanceof ArrayBuffer) return value.byteLength;
      throw badType("el argumento", "un texto, un Buffer o un ArrayBuffer", value);
    },
    compare: (a, b) => native.compare(needBytes(a, "buf1"), needBytes(b, "buf2")),
  });

  // Un extremo de un tramo: sin valor, `otherwise`; fuera de sitio, un error.
  const edge = (value, otherwise, max, what) => {
    if (value === undefined) return otherwise;
    if (typeof value !== "number") throw badType(what, "un número", value);
    if (!(value >= 0 && value <= max)) throw outOfRange(what, `entre 0 y ${max}`, value);
    return Math.trunc(value);
  };

  const search = (buffer, value, from, encoding, last) => {
    if (typeof from === "string") [encoding, from] = [from, undefined];
    let at = Number(from);
    // `NaN` es «desde el principio» o, buscando hacia atrás, «desde el final».
    if (from === undefined || Number.isNaN(at)) at = last ? buffer.length : 0;
    at = Math.trunc(at);
    if (at < 0) at += buffer.length;
    if (at < 0) {
      if (last) return -1;
      at = 0;
    }
    if (typeof value === "number") value = Uint8Array.of(value);
    else if (typeof value === "string") value = encode(value, encoding);
    else needBytes(value, "lo buscado");
    return native.indexOf(buffer, value, Math.min(at, buffer.length), last);
  };

  define(FastBuffer.prototype, {
    constructor: Buffer,
    toString(encoding, start, end) {
      if (arguments.length === 0) return native.decode(this, "utf8");
      const from = Math.max(Math.trunc(Number(start)) || 0, 0);
      const to = end === undefined ? this.length : Math.min(Math.trunc(Number(end)) || 0, this.length);
      if (to <= from) return "";
      const part = from === 0 && to === this.length ? this : this.subarray(from, to);
      return native.decode(part, encodingOf(encoding));
    },
    toLocaleString(encoding, start, end) {
      return this.toString(encoding, start, end);
    },
    toJSON() {
      // En el log se enseña solo el principio: no hace falta el array entero.
      if (logging.on) return this;
      const data = new Array(this.length);
      for (let i = 0; i < data.length; i++) data[i] = this[i];
      return { type: "Buffer", data };
    },
    // Al contrario que en `Uint8Array`, comparte la memoria.
    slice(start, end) {
      return this.subarray(start, end);
    },
    equals(other) {
      return this === other || native.compare(this, needBytes(other, "el otro")) === 0;
    },
    compare(target, targetStart, targetEnd, sourceStart, sourceEnd) {
      needBytes(target, "el otro");
      const t = [edge(targetStart, 0, Infinity, "targetStart"), edge(targetEnd, target.length, target.length, "targetEnd")];
      const s = [edge(sourceStart, 0, Infinity, "sourceStart"), edge(sourceEnd, this.length, this.length, "sourceEnd")];
      return native.compare(s[0] < s[1] ? this.subarray(...s) : new Uint8Array(0), t[0] < t[1] ? target.subarray(...t) : new Uint8Array(0));
    },
    copy(target, targetStart, sourceStart, sourceEnd) {
      needBytes(target, "el destino");
      const integer = (value, otherwise, what) => {
        const n = value === undefined ? otherwise : Math.trunc(Number(value)) || 0;
        if (n < 0) throw outOfRange(what, "0 o más", value);
        return n;
      };
      const to = integer(targetStart, 0, "targetStart");
      const from = integer(sourceStart, 0, "sourceStart");
      const end = Math.min(integer(sourceEnd, this.length, "sourceEnd"), this.length);
      if (from > this.length) throw outOfRange("sourceStart", `entre 0 y ${this.length}`, sourceStart);
      const count = Math.min(end - from, target.length - to);
      if (count <= 0) return 0;
      target.set(this.subarray(from, from + count), to);
      return count;
    },
    fill(value, start, end, encoding) {
      if (typeof start === "string") [encoding, start, end] = [start, undefined, undefined];
      else if (typeof end === "string") [encoding, end] = [end, undefined];
      const from = edge(start, 0, Infinity, "offset");
      const to = edge(end, this.length, this.length, "end");
      if (typeof value === "string") {
        encodingOf(encoding);
        value = value === "" ? 0 : encode(value, encoding);
        if (value.length === 0) throw fail(TypeError, "ERR_INVALID_ARG_VALUE", "el texto no tiene nada con lo que rellenar");
      }
      if (!isBytes(value) || value.length === 1 || to <= from) {
        Uint8Array.prototype.fill.call(this, isBytes(value) ? value[0] : Number(value) || 0, from, to);
        return this;
      }
      if (value.length === 0) throw fail(TypeError, "ERR_INVALID_ARG_VALUE", "no hay nada con lo que rellenar");
      // Se pone el patrón una vez y se va copiando lo que ya hay, el doble cada vez.
      const area = this.subarray(from, to);
      area.set(value.length > area.length ? value.subarray(0, area.length) : value);
      for (let done = value.length; done < area.length; done *= 2) area.copyWithin(done, 0, done);
      return this;
    },
    indexOf(value, from, encoding) {
      return search(this, value, from, encoding, false);
    },
    lastIndexOf(value, from, encoding) {
      return search(this, value, from, encoding, true);
    },
    includes(value, from, encoding) {
      return search(this, value, from, encoding, false) !== -1;
    },
    // write(texto), (texto, codificación), (texto, inicio[, largo][, codificación])
    write(text, offset, length, encoding) {
      if (typeof text !== "string") throw badType("lo que se escribe", "un texto", text);
      if (typeof offset === "string") [encoding, offset, length] = [offset, undefined, undefined];
      else if (typeof length === "string") [encoding, length] = [length, undefined];
      const at = edge(offset, 0, this.length, "offset");
      const room = Math.min(edge(length, this.length - at, this.length, "length"), this.length - at);
      const bytes = encode(text, encoding);
      // Un carácter que no cabe entero no se escribe a medias.
      let count = Math.min(bytes.length, room);
      const kind = encodingOf(encoding);
      if (kind === "utf16le") count -= count % 2;
      if (kind === "utf8") while (count < bytes.length && count > 0 && (bytes[count] & 0xc0) === 0x80) count--;
      this.set(bytes.subarray(0, count), at);
      return count;
    },
  });

  // Lecturas y escrituras de números. `read` y `write` los hace un `DataView`.
  const checkOffset = (buffer, offset, size) => {
    if (typeof offset !== "number") throw badType("offset", "un número", offset);
    const max = buffer.length - size;
    if (!Number.isInteger(offset)) throw outOfRange("offset", "un entero", offset);
    if (max < 0) throw fail(RangeError, "ERR_BUFFER_OUT_OF_BOUNDS", "se sale del final del buffer");
    if (offset < 0 || offset > max) throw outOfRange("offset", `entre 0 y ${max}`, offset);
  };
  const checkValue = (value, min, max) => {
    if (value > max || value < min) throw outOfRange("value", `entre ${min} y ${max}`, value);
  };
  const viewOf = (buffer) => new DataView(buffer.buffer, buffer.byteOffset, buffer.byteLength);
  const limits = (bits, signed) =>
    signed ? [-(2 ** (bits - 1)), 2 ** (bits - 1) - 1] : [0, 2 ** bits - 1];

  const numbers = {};
  const add = (name, read, write) => {
    // Node.js admite `readUInt8` y `readUint8`.
    for (const alias of new Set([name, name.replace("UInt", "Uint")])) {
      numbers[`read${alias}`] = read;
      numbers[`write${alias}`] = write;
    }
  };
  for (const [name, type, size, range] of [
    ["UInt8", "Uint8", 1, limits(8, false)],
    ["Int8", "Int8", 1, limits(8, true)],
    ["UInt16", "Uint16", 2, limits(16, false)],
    ["Int16", "Int16", 2, limits(16, true)],
    ["UInt32", "Uint32", 4, limits(32, false)],
    ["Int32", "Int32", 4, limits(32, true)],
    ["Float", "Float32", 4, null],
    ["Double", "Float64", 8, null],
    ["BigUInt64", "BigUint64", 8, [0n, 2n ** 64n - 1n]],
    ["BigInt64", "BigInt64", 8, [-(2n ** 63n), 2n ** 63n - 1n]],
  ]) {
    for (const [suffix, little] of size === 1 ? [["", true]] : [["LE", true], ["BE", false]]) {
      add(
        name + suffix,
        function (offset = 0) {
          checkOffset(this, offset, size);
          return viewOf(this)[`get${type}`](offset, little);
        },
        function (value, offset = 0) {
          if (typeof range?.[0] === "bigint") {
            if (typeof value !== "bigint") throw new TypeError(`value debe ser un bigint, no ${typeof value}`);
          } else {
            value = Number(value);
          }
          if (range) checkValue(value, ...range);
          checkOffset(this, offset, size);
          viewOf(this)[`set${type}`](offset, value, little);
          return offset + size;
        },
      );
    }
  }
  // De 1 a 6 bytes: `readUIntBE(inicio, bytes)`.
  const checkWidth = (size) => {
    if (typeof size !== "number") throw badType("byteLength", "un número", size);
    if (!Number.isInteger(size) || size < 1 || size > 6) throw outOfRange("byteLength", "un entero entre 1 y 6", size);
  };
  for (const signed of [false, true]) {
    for (const little of [true, false]) {
      add(
        `${signed ? "Int" : "UInt"}${little ? "LE" : "BE"}`,
        function (offset, size) {
          checkWidth(size);
          checkOffset(this, offset, size);
          let value = 0;
          for (let i = 0; i < size; i++) value = value * 256 + this[little ? offset + size - 1 - i : offset + i];
          return signed && value >= 2 ** (size * 8 - 1) ? value - 2 ** (size * 8) : value;
        },
        function (value, offset, size) {
          checkWidth(size);
          value = Number(value);
          checkValue(value, ...limits(size * 8, signed));
          checkOffset(this, offset, size);
          let rest = Math.trunc(value) || 0;
          if (rest < 0) rest += 2 ** (size * 8);
          for (let i = 0; i < size; i++) {
            this[little ? offset + i : offset + size - 1 - i] = rest % 256;
            rest = Math.floor(rest / 256);
          }
          return offset + size;
        },
      );
    }
  }
  define(FastBuffer.prototype, numbers);

  return Buffer;
})
