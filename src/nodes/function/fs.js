// El módulo `fs` que ve una función: las operaciones síncronas de Node.js que
// admite ferrored, sobre las nativas (`native`), que son las que no dejan salir
// de la carpeta permitida.
(function (native) {
  "use strict";

  const fail = (Type, code, message) => Object.assign(new Type(message), { code });
  const badType = (what, wanted, value) =>
    fail(TypeError, "ERR_INVALID_ARG_TYPE", `${what} debe ser ${wanted}, no ${value === null ? "null" : typeof value}`);
  const badValue = (message) => fail(TypeError, "ERR_INVALID_ARG_VALUE", message);

  const checkPath = (path, what = "la ruta") => {
    if (Buffer.isBuffer(path)) path = path.toString();
    if (typeof path !== "string") throw badType(what, "un texto", path);
    if (path.includes("\0")) throw badValue(`${what} no puede llevar un byte nulo`);
    return path.toWellFormed();
  };
  // Un entero, o un texto en octal como «0755».
  const checkMode = (mode, otherwise) => {
    if (mode === undefined || mode === null) return otherwise;
    const value = typeof mode === "string" && /^[0-7]+$/.test(mode) ? parseInt(mode, 8) : mode;
    if (typeof value !== "number") throw badType("mode", "un número o un texto en octal", mode);
    if (!Number.isInteger(value) || value < 0 || value > 0xffffffff) {
      throw fail(RangeError, "ERR_OUT_OF_RANGE", `mode está fuera de rango: ${value}`);
    }
    return value;
  };
  // Las opciones: un objeto o, donde vale, solo la codificación. Una que no se
  // conoce es un error si está puesta: no se ignora en silencio.
  const checkOptions = (options, allowed, call) => {
    if (options === undefined || options === null || typeof options === "function") return {};
    if (typeof options === "string") options = { encoding: options };
    if (typeof options !== "object") throw badType("las opciones", "un objeto o un texto", options);
    for (const [name, value] of Object.entries(options)) {
      if (!allowed.includes(name) && value !== undefined && value !== null && value !== false) {
        throw badValue(`la opción «${name}» de fs.${call} no está soportada`);
      }
    }
    const { encoding } = options;
    if (encoding && encoding !== "buffer" && !Buffer.isEncoding(encoding)) {
      throw badValue(`codificación desconocida: ${String(encoding)}`);
    }
    return options;
  };

  const FLAGS = { w: "w", wx: "wx", xw: "wx", a: "a", ax: "ax", xa: "ax" };
  const write = (call, flag, path, data, options) => {
    path = checkPath(path);
    options = checkOptions(options, ["encoding", "mode", "flag", "flush"], call);
    const how = FLAGS[options.flag ?? flag];
    if (!how) throw badValue(`el modo «${String(options.flag)}» de fs.${call} no está soportado`);
    if (typeof data === "string") data = Buffer.from(data, options.encoding ?? "utf8");
    else if (ArrayBuffer.isView(data)) data = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    else throw badType("lo que se escribe", "un texto, un Buffer, un TypedArray o un DataView", data);
    native.write(path, data, how, checkMode(options.mode, 0o666), options.flush === true);
  };

  const KINDS = {
    isFile: 0o100000, isDirectory: 0o040000, isSymbolicLink: 0o120000, isFIFO: 0o010000,
    isSocket: 0o140000, isBlockDevice: 0o060000, isCharacterDevice: 0o020000,
  };
  class Stats {
    constructor(values) {
      Object.assign(this, values);
      for (const name of ["atime", "mtime", "ctime", "birthtime"]) this[name] = new Date(this[`${name}Ms`] + 0.5);
    }
  }
  for (const [name, kind] of Object.entries(KINDS)) {
    Object.defineProperty(Stats.prototype, name, {
      value() {
        return (this.mode & 0o170000) === kind;
      },
    });
  }

  const fs = {
    existsSync(path) {
      try {
        native.stat(checkPath(path));
        return true;
      } catch {
        return false;
      }
    },
    mkdirSync(path, options) {
      path = checkPath(path);
      if (typeof options === "number" || typeof options === "string") options = { mode: options };
      options = checkOptions(options, ["recursive", "mode"], "mkdirSync");
      return native.mkdir(path, Boolean(options.recursive), checkMode(options.mode, 0o777)) ?? undefined;
    },
    readdirSync(path, options) {
      path = checkPath(path);
      const { encoding } = checkOptions(options, ["encoding"], "readdirSync");
      const names = native.list(path);
      if (!encoding || /^utf-?8$/i.test(encoding)) return names;
      return names.map((name) => (encoding === "buffer" ? Buffer.from(name) : Buffer.from(name).toString(encoding)));
    },
    readFileSync(path, options) {
      path = checkPath(path);
      const { encoding, flag = "r" } = checkOptions(options, ["encoding", "flag"], "readFileSync");
      if (flag !== "r") throw badValue(`el modo «${String(flag)}» de fs.readFileSync no está soportado`);
      const data = native.read(path);
      return encoding && encoding !== "buffer" ? data.toString(encoding) : data;
    },
    writeFileSync: (path, data, options) => write("writeFileSync", "w", path, data, options),
    appendFileSync: (path, data, options) => write("appendFileSync", "a", path, data, options),
    renameSync(from, to) {
      native.rename(checkPath(from, "la ruta de origen"), checkPath(to, "la ruta de destino"));
    },
    unlinkSync(path) {
      native.unlink(checkPath(path));
    },
    statSync(path, options) {
      path = checkPath(path);
      const { throwIfNoEntry } = checkOptions(options, ["throwIfNoEntry"], "statSync");
      try {
        return new Stats(native.stat(path));
      } catch (error) {
        if (throwIfNoEntry === false && (error.code === "ENOENT" || error.code === "ENOTDIR")) return undefined;
        throw error;
      }
    },
  };

  // Lo que falta dice que falta, en vez de «no es una función».
  const has = Object.keys(fs).join(", ");
  return new Proxy(Object.freeze(fs), {
    get(target, name) {
      if (name in target || typeof name === "symbol" || name === "then" || name === "toJSON") return target[name];
      throw new Error(`fs.${name} no está soportado: en ferrored solo hay ${has}`);
    },
  });
})
