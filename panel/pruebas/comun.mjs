// Lo que comparten las pruebas de los paneles en un Chromium de verdad contra
// un ferrored de verdad.

import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { connect, createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, afterEach, before } from 'node:test';
import { fileURLToPath } from 'node:url';

const { chromium } = createRequire(import.meta.url)('playwright');

export const ROOT = fileURLToPath(new URL('../../', import.meta.url));
const BINARY = process.env.FERRORED ?? join(ROOT, 'target/debug/ferrored');
/** «secreta» con bcrypt. */
const HASH = '$2b$04$Bf1i0FBsV5b3rPLmcJX3qu655r5wuK7LTPidveeNAl9dr/Njx1j..';
export const USERS = [
  { username: 'ana', password: HASH, permissions: '*' },
  { username: 'luis', password: HASH, permissions: 'read' },
];

let browser;
let cleanup = [];

before(async () => { browser = await chromium.launch(); });
after(() => browser.close());
afterEach(async () => {
  for (const step of cleanup.reverse()) await step();
  cleanup = [];
});

/** Un cable de red que se puede cortar: un proxy TCP hacia `target`. */
async function cable(target) {
  const sockets = new Set();
  let cut = false;
  let frozen = false;
  const server = createServer((client) => {
    if (cut) { client.destroy(); return; }
    const remote = connect(target, '127.0.0.1');
    for (const socket of [client, remote]) {
      sockets.add(socket);
      socket.on('error', () => {});
      socket.on('close', () => { sockets.delete(socket); client.destroy(); remote.destroy(); });
    }
    client.pipe(remote);
    remote.pipe(client);
    if (frozen) for (const socket of [client, remote]) socket.pause();
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const drop = () => { for (const socket of sockets) socket.destroy(); };
  cleanup.push(() => { drop(); server.close(); });
  return {
    port: server.address().port,
    cut() { cut = true; drop(); },
    mend() { cut = false; },
    /** Como un cable suelto: nada llega, pero nadie se entera. */
    freeze() { frozen = true; for (const socket of sockets) socket.pause(); },
    thaw() { frozen = false; for (const socket of sockets) socket.resume(); },
  };
}

/** Los nodos de configuración de un panel con una página y un grupo. */
export function base(extra = []) {
  const nodes = [
    { id: 'tab', type: 'tab', label: 'Flujo' },
    { id: 'base', type: 'ui-base', name: 'Nave', path: '/dashboard' },
    { id: 'theme', type: 'ui-theme', name: 'Tema',
      colors: { surface: '#ffffff', primary: '#0b6e4f', bgPage: '#eef1f0', groupBg: '#ffffff', groupOutline: '#c9d1ce' },
      sizes: { density: 'default', pagePadding: '12px', groupGap: '12px', groupBorderRadius: '4px', widgetGap: '12px' } },
    { id: 'page', type: 'ui-page', name: 'Bombas', ui: 'base', path: '/bombas', layout: 'grid', theme: 'theme', order: 1, visible: 'true', disabled: 'false' },
    { id: 'group', type: 'ui-group', name: 'Sala', page: 'page', width: '6', height: '1', order: 1, showTitle: true, visible: 'true', disabled: 'false' },
  ];
  const ids = new Set(extra.map((node) => node.id));
  return [...nodes.filter((node) => !ids.has(node.id)), ...extra];
}

/** `GET <url>?v=<valor>` manda el valor como payload (número si lo es) a `targets`. */
export function httpInput(url, targets) {
  const id = `in${url.replaceAll('/', '-')}`;
  return [
    { id, type: 'http in', z: 'tab', url, method: 'get', wires: [[`${id}-f`]] },
    { id: `${id}-f`, type: 'function', z: 'tab', func: 'const v = msg.payload.v; msg.payload = v === undefined || v === "" || isNaN(v) ? v : Number(v); return msg;', outputs: 1, wires: [[...targets, `${id}-r`]] },
    { id: `${id}-r`, type: 'http response', z: 'tab', wires: [] },
  ];
}

/** Un nodo `count` que guarda lo que le llega; `GET /ordenes` lo devuelve todo. */
export function recorder() {
  return [
    { id: 'count', type: 'function', z: 'tab', func: "flow.set('all', [...(flow.get('all') ?? []), msg.payload]); return msg;", outputs: 1, wires: [[]] },
    { id: 'ask', type: 'http in', z: 'tab', url: '/ordenes', method: 'get', wires: [['ask-f']] },
    { id: 'ask-f', type: 'function', z: 'tab', func: "msg.payload = flow.get('all') ?? []; return msg;", outputs: 1, wires: [['ask-r']] },
    { id: 'ask-r', type: 'http response', z: 'tab', wires: [] },
  ];
}

/** Arranca ferrored con unos flujos. */
export async function start(flows, { users = null } = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'ferrored-panel-'));
  const file = join(dir, 'flows.json');
  writeFileSync(file, JSON.stringify(flows));
  cleanup.push(() => rmSync(dir, { recursive: true, force: true }));
  const args = [];
  if (users) {
    writeFileSync(join(dir, 'usuarios.json'), JSON.stringify({ type: 'credentials', users }));
    args.push('--panel-usuarios', join(dir, 'usuarios.json'));
  }
  const run = (listen) => new Promise((resolve, reject) => {
    let log = '';
    const server = spawn(BINARY, [...args, '--http', listen, file], { stdio: ['ignore', 'pipe', 'pipe'], env: { ...process.env, NO_COLOR: '1' } });
    cleanup.push(() => server.kill('SIGKILL'));
    server.stdout.on('data', () => {});
    server.stderr.on('data', (chunk) => {
      log += chunk;
      const found = /panel «.*» en http:\/\/[\d.]+:(\d+)/.exec(log);
      if (found) resolve({ server, port: Number(found[1]), log: () => log });
    });
    server.on('exit', () => reject(new Error(`ferrored no ha arrancado:\n${log}`)));
  });
  let running = await run('127.0.0.1:0');
  const { port } = running;

  return {
    port,
    log: () => running.log(),
    /** Manda un valor por un `httpInput`, que puede arrancar después del panel. */
    put: (url, value) => until(
      async () => (await fetch(`http://127.0.0.1:${port}${url}?v=${encodeURIComponent(value)}`)).ok,
      `ferrored atiende ${url}`,
    ),
    /** Lo que contesta un `http in`. */
    ask: async (url) => (await fetch(`http://127.0.0.1:${port}${url}`)).json(),
    restart: async (newFlows = flows) => {
      const gone = new Promise((resolve) => running.server.on('exit', resolve));
      running.server.kill('SIGKILL');
      await gone;
      writeFileSync(file, JSON.stringify(newFlows));
      running = await run(`127.0.0.1:${port}`);
    },
    /** Una pantalla más, con su propio cable de red. */
    open: async (path = '/dashboard', { viewport = { width: 1280, height: 800 }, ...options } = {}) => {
      const wire = await cable(port);
      const context = await browser.newContext({ viewport, ...options });
      cleanup.push(() => context.close());
      context.setDefaultTimeout(5000);
      const page = await context.newPage();
      const problems = [];
      page.on('pageerror', (error) => problems.push(String(error)));
      page.on('console', (message) => {
        // Los cortes de red a propósito también salen en la consola.
        if (message.type() === 'error' && !/WebSocket|ERR_/.test(message.text())) problems.push(message.text());
      });
      await page.goto(`http://127.0.0.1:${wire.port}${path}`);
      return {
        page, context, problems, wire,
        shot: async (name) => { if (process.env.CAPTURAS) await page.screenshot({ path: join(process.env.CAPTURAS, `${name}.png`) }); },
      };
    },
  };
}

/** Espera a que `check` se cumpla. */
export async function until(check, what, limit = 5000) {
  const end = Date.now() + limit;
  while (!(await check())) {
    if (Date.now() > end) throw new Error(`no se ha cumplido: ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 30));
  }
}
