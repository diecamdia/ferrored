// La conexión con ferrored: el acceso con usuario y el WebSocket por el que
// llegan el panel y los valores. El protocolo está en src/nodes/panel/server.rs.

/** Donde cuelga lo del panel, como `/dashboard/_panel`. */
const BASE = document.documentElement.dataset.panel;
const TOKEN = `ferrored-panel-token:${BASE}`;
/** Sin noticias de ferrored este tiempo (manda algo cada 5 s), no hay conexión. */
const SILENCE = 12000;
/** Lo que vale una orden desde el clic; el mismo plazo que en ferrored. */
const ORDER_TIMEOUT = 2000;
/** Una orden más larga haría que ferrored cortara la conexión (`MAX_FRAME`, 64 KB). */
const MAX_ORDER = 60000;

async function post(path, fields) {
  const response = await fetch(`${BASE}/${path}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(fields),
  });
  if (response.ok) return response;
  const text = await response.text();
  let message = text;
  try { message = JSON.parse(text).error_description ?? text; } catch { /* texto sin más */ }
  throw new Error(message || `ferrored ha contestado con un error ${response.status}`);
}

/** Entra con usuario y contraseña; la sesión dura lo que la pestaña. */
export async function login(username, password) {
  const response = await post('auth/token', {
    client_id: 'node-red-editor', grant_type: 'password', scope: '', username, password,
  });
  sessionStorage.setItem(TOKEN, (await response.json()).access_token);
}

export async function logout() {
  const token = sessionStorage.getItem(TOKEN);
  sessionStorage.removeItem(TOKEN);
  await post('auth/revoke', { token });
}

/**
 * Mantiene la conexión con ferrored y la recupera si se corta.
 *
 * - `onMessage(mensaje)`: el panel (`layout`) valores nuevos (`values`) o algo que
 *   acaba de pasar (`events`), o un trozo de una foto (`image`).
 * - `onLost()`: se ha cortado; se sigue intentando.
 * - `onLogin()`: hace falta entrar; después, `connect()`.
 *
 * `order(widget, args)` manda una orden y dice cómo ha ido, en 2 s como mucho:
 * `{ ok, error, late }`. `late` es una promesa que se cumple si lo que no se
 * sabía al vencer el plazo se confirma después.
 */
export function connection({ onMessage, onLost, onLogin }) {
  let socket = null;
  let wait = 500;
  let retry;
  let watchdog;
  let last = 0;
  /** Las órdenes sin terminar, por número. */
  const orders = new Map();

  /** Termina una orden que no ha llegado a confirmarse. */
  function giveUp(number, reason) {
    const order = orders.get(number);
    if (!order) return;
    // Sin el segundo paso ferrored no la ejecuta: seguro que no ha salido.
    if (!order.sent) orders.delete(number);
    order.finish({
      ok: false,
      error: order.sent ? 'Sin confirmar: no se sabe si la orden ha llegado.' : `La orden no se ha enviado: ${reason}.`,
      late: order.late,
    });
  }

  function dropOrders() {
    for (const number of [...orders.keys()]) giveUp(number, 'se ha perdido la conexión');
    orders.clear();
  }

  function order(widget, args) {
    const own = socket;
    if (own?.readyState !== WebSocket.OPEN) {
      return Promise.resolve({ ok: false, error: 'La orden no se ha enviado: no hay conexión.' });
    }
    const number = ++last;
    const text = JSON.stringify({ order: number, widget, args });
    if (new Blob([text]).size > MAX_ORDER) {
      return Promise.resolve({ ok: false, error: 'La orden no se ha enviado: es demasiado larga.' });
    }
    return new Promise((resolve) => {
      const order = { at: performance.now(), sent: false };
      order.late = new Promise((confirm) => { order.confirm = confirm; });
      const timer = setTimeout(() => {
        const { sent } = order;
        giveUp(number, 'ferrored no contesta');
        // Ni siquiera ha contestado: la conexión ya no vale.
        if (!sent) lost(own);
      }, ORDER_TIMEOUT);
      order.finish = (result) => { clearTimeout(timer); resolve(result); };
      orders.set(number, order);
      own.send(text);
    });
  }

  function answer(own, message) {
    const number = message.confirm ?? message.done ?? message.failed;
    const order = orders.get(number);
    if (!order) return;
    if (message.confirm) {
      if (performance.now() - order.at >= ORDER_TIMEOUT) return;
      order.sent = true;
      own.send(JSON.stringify({ go: number }));
      return;
    }
    orders.delete(number);
    order.confirm();
    order.finish(message.done ? { ok: true } : { ok: false, error: `La orden no ha salido: ${message.reason}.` });
  }

  function lost(from) {
    if (from !== socket) return;
    socket = null;
    clearTimeout(watchdog);
    from.close();
    dropOrders();
    onLost();
    retry = setTimeout(connect, wait);
    wait = Math.min(wait * 2, 5000);
  }

  /** Deja la conexión para pedir la contraseña. */
  function stop() {
    const old = socket;
    socket = null;
    clearTimeout(watchdog);
    old?.close();
    dropOrders();
    onLogin();
  }

  function connect() {
    clearTimeout(retry);
    const own = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}${BASE}/ws`);
    socket = own;
    const alive = () => {
      clearTimeout(watchdog);
      watchdog = setTimeout(() => lost(own), SILENCE);
    };
    alive();
    own.onclose = () => lost(own);
    own.onmessage = ({ data }) => {
      if (own !== socket) return;
      alive();
      const message = JSON.parse(data);
      if (message.hb) own.send(data);
      else if (message.hello) {
        if (!message.hello.auth) return;
        const token = sessionStorage.getItem(TOKEN);
        if (token) own.send(JSON.stringify({ auth: token }));
        else stop();
      } else if (message.auth === 'fail') {
        sessionStorage.removeItem(TOKEN);
        stop();
      } else if (message.image) {
        onMessage(message);
        // ferrored espera a que se lea para mandar más trozos.
        own.send(JSON.stringify({ got: 1 }));
      } else if (message.layout || message.values || message.events || message.mine) {
        wait = 500;
        onMessage(message);
      } else answer(own, message);
    };
  }

  /** Dice qué página se ve; si no hay conexión, `false`. */
  function look(view) {
    const ready = socket?.readyState === WebSocket.OPEN;
    if (ready) socket.send(JSON.stringify(view));
    return ready;
  }

  return { connect, order, look };
}
