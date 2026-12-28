// La conexión con ferrored: el acceso con usuario y el WebSocket por el que
// llegan el panel y los valores. El protocolo está en src/nodes/panel/server.rs.

/** Donde cuelga lo del panel, como `/dashboard/_panel`. */
const BASE = document.documentElement.dataset.panel;
const TOKEN = `ferrored-panel-token:${BASE}`;
/** Sin noticias de ferrored este tiempo (manda algo cada 5 s), no hay conexión. */
const SILENCE = 12000;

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
 * - `onMessage(mensaje)`: el panel (`layout`) o valores nuevos (`values`).
 * - `onLost()`: se ha cortado; se sigue intentando.
 * - `onLogin()`: hace falta entrar; después, `connect()`.
 */
export function connection({ onMessage, onLost, onLogin }) {
  let socket = null;
  let wait = 500;
  let retry;
  let watchdog;

  function lost(from) {
    if (from !== socket) return;
    socket = null;
    clearTimeout(watchdog);
    from.close();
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
      } else if (message.layout || message.values) {
        wait = 500;
        onMessage(message);
      }
    };
  }

  return { connect };
}
