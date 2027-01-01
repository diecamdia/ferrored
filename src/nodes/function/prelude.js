// Entorno que ve el código de un nodo `function`. Se evalúa una vez por nodo:
// recibe las funciones nativas (`host`), los datos del nodo y el código del
// usuario ya compilado, y devuelve lo que el lado Rust invoca (`run`, `init`
// y `stop`).
(function (host, info, onMessage, onStart, onStop) {
  "use strict";

  // Si se está escribiendo en el log: entonces un `Buffer` no se convierte entero.
  const logging = { on: false };
  const hex = (bytes) => {
    const shown = Array.from(bytes.subarray(0, 50), (byte) => byte.toString(16).padStart(2, "0"));
    const more = bytes.length > 50 ? ` … ${bytes.length - 50} bytes más` : "";
    return `<Buffer${shown.map((pair) => " " + pair).join("")}${more}>`;
  };
  const show = (value) => {
    if (typeof value === "string") return value;
    if (value instanceof Error) return String(value);
    if (value instanceof Uint8Array) return hex(value);
    logging.on = true;
    try {
      const json = JSON.stringify(value, (_key, item) => (item instanceof Uint8Array ? hex(item) : item));
      return json === undefined ? String(value) : json;
    } catch {
      return String(value);
    } finally {
      logging.on = false;
    }
  };

  // `Buffer` se crea la primera vez que hace falta: la mayoría de las funciones
  // no tocan bytes y no tienen por qué pagarlo.
  let bufferClass;
  const loadBuffer = () => (bufferClass ??= host.loadBuffer(logging));
  const setBuffer = (value) =>
    Object.defineProperty(globalThis, "Buffer", { value, writable: true, configurable: true, enumerable: false });
  Object.defineProperty(globalThis, "Buffer", {
    configurable: true,
    enumerable: false,
    get() {
      setBuffer(loadBuffer());
      return bufferClass;
    },
    set: setBuffer,
  });

  // Tampoco se paga por las fechas con idioma y zona horaria si no se usan.
  let dates;
  for (const name of ["toLocaleString", "toLocaleDateString", "toLocaleTimeString"]) {
    const method = {
      [name](locales, options) {
        // Da el error de siempre si no es una fecha.
        Date.prototype.getTime.call(this);
        return (dates ??= host.loadDates())[name](this, locales, options);
      },
    }[name];
    Object.defineProperty(Date.prototype, name, { value: method, writable: true, configurable: true, enumerable: false });
  }

  const say = (level) => (...args) => host.log(level, args.map(show).join(" "));
  globalThis.console = {
    log: say("info"),
    info: say("info"),
    warn: say("warn"),
    error: say("error"),
    debug: say("debug"),
    trace: say("trace"),
  };

  // Temporizadores: `host.sleep` es la única primitiva nativa; el resto es JS.
  // Un error dentro de un temporizador no tiene a quién volver: se registra.
  const timers = new Set();
  let lastTimer = 0;
  const fire = (callback, args) => {
    try {
      const result = callback(...args);
      if (result && typeof result.then === "function") {
        result.then(undefined, (e) => host.error(show(e), null));
      }
    } catch (e) {
      host.error(show(e), null);
    }
  };
  const callable = (callback) => {
    if (typeof callback !== "function") {
      throw new TypeError("el temporizador necesita una función");
    }
  };
  globalThis.setTimeout = (callback, ms, ...args) => {
    callable(callback);
    const id = ++lastTimer;
    timers.add(id);
    host.sleep(Number(ms) || 0).then(() => {
      if (timers.delete(id)) fire(callback, args);
    });
    return id;
  };
  globalThis.setInterval = (callback, ms, ...args) => {
    callable(callback);
    const id = ++lastTimer;
    const every = Math.max(Number(ms) || 0, 1);
    timers.add(id);
    (async () => {
      for (;;) {
        await host.sleep(every);
        if (!timers.has(id)) return;
        fire(callback, args);
      }
    })();
    return id;
  };
  globalThis.clearTimeout = globalThis.clearInterval = (id) => {
    timers.delete(id);
  };

  // Texto <-> bytes, solo en UTF-8.
  globalThis.TextEncoder = class TextEncoder {
    get encoding() {
      return "utf-8";
    }
    encode(text = "") {
      return host.utf8Encode(String(text));
    }
  };
  globalThis.TextDecoder = class TextDecoder {
    constructor(label = "utf-8") {
      if (!/^utf-?8$/i.test(String(label))) {
        throw new RangeError(`codificación no soportada: ${label}`);
      }
    }
    get encoding() {
      return "utf-8";
    }
    decode(data) {
      return data === undefined ? "" : host.utf8Decode(data);
    }
  };

  // Contexto: se leen y se guardan copias de los valores. Como en Node-RED:
  // get(clave | [claves], almacén?, callback?), set(clave | [claves],
  // valor | [valores], almacén?, callback?) y keys(almacén?, callback?).
  // Los almacenes responden al momento: la callback se llama antes de volver.
  const splitArgs = (args) => {
    let cb;
    if (args.length && typeof args[args.length - 1] === "function") {
      cb = args.pop();
    }
    const name = args.length ? args[0] : undefined;
    if (name !== undefined && name !== null && typeof name !== "string") {
      throw new Error("el nombre del almacén debe ser un texto");
    }
    return [name ?? null, cb];
  };
  const checkKey = (key) => {
    if (typeof key !== "string") {
      throw new Error("la clave del contexto debe ser un texto");
    }
    return key;
  };
  const answer = (cb, run) => {
    if (!cb) return run();
    let results;
    try {
      results = run();
    } catch (err) {
      cb(err);
      return;
    }
    cb(undefined, ...results);
  };
  const store = (scope) => ({
    get(key, ...rest) {
      const [name, cb] = splitArgs(rest);
      const many = Array.isArray(key);
      const read = () => {
        const values = (many ? key : [key]).map((k) => host.ctxGet(scope, name, checkKey(k)));
        return values;
      };
      if (cb) return answer(cb, read);
      const values = read();
      return many ? values : values[0];
    },
    set(key, value, ...rest) {
      const [name, cb] = splitArgs(rest);
      const write = () => {
        if (Array.isArray(key)) {
          const values = Array.isArray(value) ? value : [];
          key.forEach((k, i) => host.ctxSet(scope, name, checkKey(k), values[i]));
        } else {
          // Guardar `undefined` borra la clave.
          host.ctxSet(scope, name, checkKey(key), value);
        }
        return [];
      };
      if (cb) return answer(cb, write);
      write();
    },
    keys(...rest) {
      const [name, cb] = splitArgs(rest);
      if (cb) return answer(cb, () => [host.ctxKeys(scope, name)]);
      return host.ctxKeys(scope, name);
    },
  });
  const flow = store("flow");
  const global = store("global");
  const context = Object.assign(store("node"), { flow, global });

  const env = {
    get(name) {
      return host.env(String(name));
    },
  };

  const RED = {
    util: {
      cloneMessage: (message) => host.clone(message),
    },
  };

  // `salida` es lo que admite Node-RED: un mensaje, o un array con una
  // posición por puerto, donde cada posición es un mensaje, varios o nada.
  const emit = (output, msgid) => {
    if (output === null || output === undefined) return;
    const slots = Array.isArray(output) ? output : [output];
    const ports = [];
    const messages = [];
    slots.forEach((slot, port) => {
      if (slot === null || slot === undefined) return;
      for (const message of Array.isArray(slot) ? slot : [slot]) {
        if (message === null || message === undefined) continue;
        if (typeof message !== "object" || Array.isArray(message)) {
          throw new TypeError(
            `la función ha intentado enviar un mensaje de tipo ${Array.isArray(message) ? "array" : typeof message}`,
          );
        }
        // Como en Node-RED, un mensaje nuevo hereda el id del que lo provocó.
        if (!message._msgid && msgid) message._msgid = msgid;
        ports.push(port);
        messages.push(message);
      }
    });
    if (messages.length > 0) host.send(ports, messages);
  };

  const base = {
    id: info.id,
    name: info.name,
    outputCount: info.outputs,
    log: (message) => host.log("info", show(message)),
    warn: (message) => host.log("warn", show(message)),
    // Con mensaje, el error llega a los nodos `catch`; sin él, solo al log.
    error: (error, message) =>
      host.error(show(error), message === undefined ? null : message),
    debug: (message) => host.log("debug", show(message)),
    trace: (message) => host.log("trace", show(message)),
    status: (status) =>
      host.status(typeof status === "object" && status !== null ? status : { text: String(status) }),
    // El mensaje se da por completado cuando la función termina.
    done() {},
  };

  // Llama a un `link in` y espera lo que devuelva un `link out` en modo
  // «return». Aquí `clone` da igual: el mensaje siempre cruza como copia.
  const linkcall = async (target, msg, options) => {
    if (typeof target !== "string" || target.trim() === "") {
      throw new Error("node.linkcall: el destino debe ser un texto, el id o el nombre de un link in");
    }
    if (typeof msg !== "object" || msg === null || Array.isArray(msg)) {
      throw new Error("node.linkcall: el mensaje debe ser un objeto");
    }
    return host.linkcall(target, msg, Number(options?.timeout || 5000));
  };
  // Como en Node-RED, solo la tiene el código que recibe mensajes, no el de
  // arranque ni el de parada.
  const messageBase = { ...base, linkcall };

  const asError = (thrown) => (thrown instanceof Error ? thrown : new Error(show(thrown)));

  // Promesas rechazadas que nadie captura: son un error del nodo sin mensaje,
  // como `node.error(texto)` (Node-RED termina el proceso). Al rechazarse aún
  // se pueden capturar: como en Node.js, se avisa cuando no quedan microtareas.
  const uncaught = new Map();
  let watching = false;
  const watch = () => {
    if (watching) return;
    watching = true;
    host.defer(review);
  };
  const review = () => {
    watching = false;
    if (host.jobsPending()) return watch();
    const reasons = [...uncaught.values()];
    uncaught.clear();
    for (const reason of reasons) host.uncaught(asError(reason));
  };

  return {
    // Los bytes que llegan de Rust, como `Buffer`.
    buffer: (bytes) => Object.setPrototypeOf(bytes, loadBuffer().prototype),
    rejected(promise, reason, handled) {
      if (handled) {
        uncaught.delete(promise);
      } else {
        uncaught.set(promise, reason);
        watch();
      }
    },
    // Como en Node-RED, el resultado se entrega en una microtarea, detrás de
    // las que haya dejado en cola el código del usuario (un `.then` suelto).
    // Pero si el código no es asíncrono y no dejó ninguna, se entrega aquí
    // mismo: el resultado es igual y se ahorra crear y esperar promesas, que
    // en QuickJS es buena parte del coste de una función sencilla.
    run(msg) {
      const msgid = msg._msgid;
      const node = Object.create(messageBase);
      node.send = (output) => emit(output, msgid);
      let result;
      try {
        result = onMessage(msg, node, context, flow, global, env, RED);
      } catch (thrown) {
        const error = asError(thrown);
        if (!host.jobsPending()) throw error;
        // Detrás de las microtareas en cola, igual que el resultado.
        return Promise.resolve().then(() => {
          throw error;
        });
      }
      const thenable = result !== null && typeof result === "object" && typeof result.then === "function";
      if (!thenable && !host.jobsPending()) {
        emit(result, msgid);
        return undefined;
      }
      return Promise.resolve(result).then(
        (output) => emit(output, msgid),
        (thrown) => {
          throw asError(thrown);
        },
      );
    },
    async init() {
      const node = Object.create(base);
      node.send = (output) => emit(output, undefined);
      try {
        await onStart(node, context, flow, global, env, RED);
      } catch (thrown) {
        throw asError(thrown);
      }
    },
    async stop() {
      const node = Object.create(base);
      node.send = (output) => emit(output, undefined);
      try {
        await onStop(node, context, flow, global, env, RED);
      } catch (thrown) {
        throw asError(thrown);
      } finally {
        timers.clear();
      }
    },
  };
})
