// La API de administración de ferrored (la de Node-RED): peticiones, acceso
// con usuario y el WebSocket por el que llegan los eventos del runtime.

const TOKEN = 'ferrored-token';

/** Un fallo de la API, con el código HTTP y el nodo culpable si se sabe. */
export class ApiError extends Error {
  constructor(status, body) {
    super(body?.message ?? body?.error_description ?? `ferrored ha contestado con un error ${status}`);
    this.status = status;
    this.node = body?.node;
  }
}

export const token = () => sessionStorage.getItem(TOKEN);

export async function request(method, path, body, headers = {}) {
  const auth = token();
  const response = await fetch(`/${path}`, {
    method,
    headers: {
      'Node-RED-API-Version': 'v2',
      ...(body === undefined ? {} : { 'Content-Type': 'application/json' }),
      ...(auth ? { Authorization: `Bearer ${auth}` } : {}),
      ...headers,
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  let data = null;
  try { data = JSON.parse(text); } catch { /* respuestas sin JSON, como «OK» */ }
  if (!response.ok) throw new ApiError(response.status, data);
  return data;
}

/** Entra con usuario y contraseña; la sesión dura lo que la pestaña del navegador. */
export async function login(username, password) {
  sessionStorage.removeItem(TOKEN);
  const session = await request('POST', 'auth/token', {
    client_id: 'node-red-editor', grant_type: 'password', scope: '', username, password,
  });
  sessionStorage.setItem(TOKEN, session.access_token);
}

export async function logout() {
  const current = token();
  try { await request('POST', 'auth/revoke', { token: current }); } finally { sessionStorage.removeItem(TOKEN); }
}

/**
 * Escucha los eventos del runtime y vuelve a conectar si se corta.
 * `onEvent(topic, data)` y `onState(conectado)`; `onDenied()` si la sesión ha acabado.
 */
export function listen(topics, { onEvent, onState, onDenied }) {
  let wait = 500;
  const connect = () => {
    const socket = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/comms`);
    const subscribe = () => {
      wait = 500;
      for (const topic of topics) socket.send(JSON.stringify({ subscribe: topic }));
      onState(true);
    };
    let denied = false;
    socket.onopen = () => {
      if (token()) socket.send(JSON.stringify({ auth: token() }));
      else subscribe();
    };
    socket.onmessage = ({ data }) => {
      const message = JSON.parse(data);
      if (message.auth === 'ok') subscribe();
      else if (message.auth === 'fail') { denied = true; onDenied(); }
      else if (Array.isArray(message)) for (const event of message) onEvent(event.topic, event.data);
    };
    socket.onclose = () => {
      onState(false);
      if (denied) return;
      setTimeout(connect, wait);
      wait = Math.min(wait * 2, 10000);
    };
  };
  connect();
}
