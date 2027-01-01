// El diseñador entero, en un Chromium de verdad contra un ferrored de verdad.
//
//   cargo build --features disenador,panel,websocket,https,mssql,exec
//   npm install --no-save playwright && npx playwright install chromium
//   node --test disenador/pruebas/navegador.test.mjs
//
// Otro binario: variable FERRORED. Capturas al fallar o con CAPTURAS=carpeta.

import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve as absolute } from 'node:path';
import { after, afterEach, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const { chromium } = createRequire(import.meta.url)('playwright');

const ROOT = fileURLToPath(new URL('../../', import.meta.url));
const BINARY = absolute(process.env.FERRORED ?? join(ROOT, 'target/debug/ferrored'));
/** «secreta» con bcrypt. */
const HASH = '$2b$04$Bf1i0FBsV5b3rPLmcJX3qu655r5wuK7LTPidveeNAl9dr/Njx1j..';

let browser;
let cleanup = [];

before(async () => { browser = await chromium.launch(); });
after(() => browser.close());
afterEach(async () => {
  for (const step of cleanup.reverse()) await step();
  cleanup = [];
});

/** Arranca ferrored con unos flujos y abre el diseñador. */
async function open(flows = [], { users = null, options = [], viewport = { width: 1280, height: 800 } } = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'ferrored-'));
  const file = join(dir, 'flows.json');
  writeFileSync(file, JSON.stringify(flows));
  const args = ['--disenador', '--admin', '127.0.0.1:0', ...options];
  if (users) {
    writeFileSync(join(dir, 'usuarios.json'), JSON.stringify({ type: 'credentials', users }));
    args.push('--admin-usuarios', join(dir, 'usuarios.json'));
  }
  const server = spawn(BINARY, [...args, file], { cwd: dir, stdio: ['ignore', 'ignore', 'pipe'], env: { ...process.env, NO_COLOR: '1' } });
  cleanup.push(() => { server.kill('SIGKILL'); rmSync(dir, { recursive: true, force: true }); });
  const url = await new Promise((resolve, reject) => {
    let log = '';
    server.stderr.on('data', (chunk) => {
      log += chunk;
      const found = /diseñador en (http:\/\/[\d.:]+\/)/.exec(log);
      if (found) resolve(found[1]);
    });
    server.on('exit', () => reject(new Error(`ferrored no ha arrancado:\n${log}`)));
  });
  const context = await browser.newContext({ viewport, permissions: ['clipboard-read', 'clipboard-write'] });
  cleanup.push(() => context.close());
  context.setDefaultTimeout(5000);
  const page = await context.newPage();
  const problems = [];
  page.on('pageerror', (error) => problems.push(String(error)));
  page.on('console', (message) => { if (message.type() === 'error') problems.push(message.text()); });
  await page.goto(url);
  return {
    page, url, context, problems,
    saved: () => JSON.parse(readFileSync(file, 'utf8')),
    shot: async (name) => { if (process.env.CAPTURAS) await page.screenshot({ path: join(process.env.CAPTURAS, `${name}.png`) }); },
  };
}

const nodeOf = (page, label) => page.locator('.nodo', { has: page.locator('.etiqueta', { hasText: new RegExp(`^${label}$`) }) });

/** Arrastra de un sitio a otro, con pasos intermedios como una mano. */
async function drag(page, from, to) {
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(to.x, to.y, { steps: 6 });
  await page.mouse.up();
}

async function middle(locator) {
  const box = await locator.boundingBox();
  return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
}

async function fromPalette(page, type, x, y) {
  const item = page.locator('#paleta .ficha', { hasText: new RegExp(`^${type}$`) });
  await item.scrollIntoViewIfNeeded();
  await drag(page, await middle(item), { x, y });
}

async function wire(page, from, to, port = 0) {
  await drag(page, await middle(nodeOf(page, from).locator('.salida').nth(port)), await middle(nodeOf(page, to).locator('.entrada')));
}

async function deploy(page) {
  await page.click('#desplegar');
  await page.locator('#cambios', { hasText: 'Todo desplegado' }).waitFor();
}

const field = (page, label) => page.locator('#formulario').getByLabel(label, { exact: true });

/** Un puerto libre, como lo guardan los formularios. */
const freePort = () => new Promise((resolve) => {
  const server = createServer().listen(0, '127.0.0.1', () => {
    const port = String(server.address().port);
    server.close(() => resolve(port));
  });
});

/** Un certificado para localhost y su clave, en PEM. */
function certificate() {
  const dir = mkdtempSync(join(tmpdir(), 'ferrored-tls-'));
  const [cert, key] = [join(dir, 'cert.pem'), join(dir, 'clave.pem')];
  execFileSync('openssl', ['req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1', '-nodes', '-days', '2', '-subj', '/CN=localhost',
    '-addext', 'subjectAltName=DNS:localhost', '-addext', 'basicConstraints=critical,CA:FALSE', '-keyout', key, '-out', cert], { stdio: 'ignore' });
  const pem = { cert: readFileSync(cert, 'utf8'), key: readFileSync(key, 'utf8') };
  rmSync(dir, { recursive: true });
  return pem;
}

const TAB = { id: 't1', type: 'tab', label: 'Uno', disabled: false, info: '' };
/** Lo mínimo de un panel; sin widgets. */
const PANEL = [
  { id: 'base', type: 'ui-base', name: 'Nave', path: '/dashboard' },
  { id: 'page', type: 'ui-page', name: 'Bombas', ui: 'base', path: '/bombas', order: 1 },
  { id: 'group', type: 'ui-group', name: 'Sala', page: 'page', width: '6', height: '1', order: 1 },
];
const at = (id, type, x, y, extra = {}) => ({ id, type, z: 't1', name: id, x, y, wires: [[]], ...extra });

test('dibujar un flujo desde cero, desplegarlo y ver el mensaje', async () => {
  const { page, saved, problems, shot } = await open();
  await fromPalette(page, 'inject', 300, 200);
  await fromPalette(page, 'function', 500, 200);
  await field(page, 'Nombre').fill('doble');
  await field(page, 'Con cada mensaje').fill('msg.payload = { valor: 21 * 2 };\nreturn msg;');
  await fromPalette(page, 'debug', 720, 200);
  await wire(page, 'inject', 'doble');
  await wire(page, 'doble', 'debug');
  await deploy(page);

  const flows = saved();
  const byType = (type) => flows.find((node) => node.type === type);
  assert.deepEqual(byType('inject').wires, [[byType('function').id]]);
  assert.deepEqual(byType('function').wires, [[byType('debug').id]]);
  assert.equal(byType('inject').z, byType('tab').id);

  await nodeOf(page, 'inject').locator('.boton').click();
  const row = page.locator('.mensajes > li').first();
  await row.getByText('{valor: 42}').waitFor();
  await row.locator('summary').click();
  await row.locator('li', { hasText: 'valor' }).getByText('42', { exact: true }).waitFor();
  await shot('flujo');
  assert.deepEqual(problems, []);
});

test('abrir y volver a desplegar no cambia lo que no se toca', async () => {
  const flows = JSON.parse(readFileSync(join(ROOT, 'examples/mqtt.json'), 'utf8')).map((node) => ({ ...node, raro: { a: [1] } }));
  const { page, saved } = await open(flows);
  await page.locator('.nodo').first().click();
  await field(page, 'Nombre').fill('cambiado');
  await deploy(page);
  const after = saved();
  const changed = after.filter((node, i) => JSON.stringify(node) !== JSON.stringify(flows[i]));
  assert.equal(after.length, flows.length);
  assert.deepEqual(changed.map((node) => node.name), ['cambiado']);
});

test('un function no pierde los módulos que pide al editarlo', async () => {
  const flows = JSON.parse(readFileSync(join(ROOT, 'examples/cola_disco.json'), 'utf8'));
  const { page, saved } = await open(flows, { options: ['--function-fs', '.'] });
  await nodeOf(page, 'atender la más antigua').click();
  await field(page, 'Con cada mensaje').fill('msg.payload = typeof fs.readFileSync;\nreturn msg;');
  await deploy(page);
  const node = saved().find((other) => other.name === 'atender la más antigua');
  assert.match(node.func, /typeof fs/);
  assert.deepEqual(node.libs, [{ var: 'fs', module: 'fs' }]);
  await page.locator('#depuracion', { hasText: 'function' }).waitFor({ timeout: 10000 });
});

test('las reglas de un switch dan una salida cada una y llevan su cable', async () => {
  const { page, saved, shot } = await open([TAB,
    at('sw', 'switch', 240, 100, { property: 'payload', propertyType: 'msg', rules: [{ t: 'eq', v: '1', vt: 'num' }], checkall: 'true', outputs: 1, wires: [['a']] }),
    at('a', 'debug', 500, 60, { wires: [] }), at('b', 'debug', 500, 160, { wires: [] })]);
  await nodeOf(page, 'sw').click();
  const rules = page.locator('.filas > li');
  await rules.nth(0).getByLabel('Valor', { exact: true }).fill('2');
  await page.click('.anadir');
  await rules.nth(1).getByLabel('Condición').selectOption('btwn');
  await rules.nth(1).getByLabel('Valor', { exact: true }).fill('5');
  await rules.nth(1).getByLabel('Valor: tipo').selectOption('num');
  await rules.nth(1).getByLabel('Y', { exact: true }).fill('9');
  await wire(page, 'sw', 'b', 1);
  await nodeOf(page, 'sw').click();
  await shot('switch');
  await rules.nth(1).getByLabel('Subir').click();
  await deploy(page);
  const node = saved().find(({ id }) => id === 'sw');
  assert.deepEqual(node.wires, [['b'], ['a']]);
  assert.equal(node.outputs, 2);
  assert.deepEqual(node.rules, [{ t: 'btwn', v: '5', vt: 'num', v2: '9', v2t: 'str' }, { t: 'eq', v: '2', vt: 'num' }]);
});

test('el formulario de inject guarda lo mismo que Node-RED', async () => {
  const { page, saved, shot } = await open([TAB, at('b', 'debug', 600, 100, { wires: [] })]);
  await fromPalette(page, 'inject', 400, 200);
  const rows = page.locator('.filas > li');
  await rows.nth(0).getByLabel('Valor: tipo').selectOption('json');
  await rows.nth(0).getByLabel('Valor', { exact: true }).fill('{"a":1}');
  await rows.nth(1).getByLabel('Valor', { exact: true }).fill('tema');
  await page.click('.anadir');
  await rows.nth(2).getByLabel('Nombre de la propiedad').fill('n');
  await rows.nth(2).getByLabel('Valor: tipo').selectOption('num');
  await rows.nth(2).getByLabel('Valor', { exact: true }).fill('7');
  await page.getByLabel('Repetir').selectOption('every');
  await page.getByLabel('Unidad').selectOption('60');
  await page.getByLabel('Cada', { exact: true }).fill('3');
  await page.getByLabel('Enviar también al arrancar').check();
  await shot('inject');
  await deploy(page);
  const { id, z, x, y, wires, ...node } = saved().find(({ type }) => type === 'inject');
  assert.deepEqual(node, {
    type: 'inject', name: '', props: [{ p: 'payload' }, { p: 'topic', vt: 'str' }, { p: 'n', v: '7', vt: 'num' }],
    repeat: '180', crontab: '', once: true, onceDelay: 0.1, topic: 'tema', payload: '{"a":1}', payloadType: 'json',
  });
});

test('editar como JSON y elegir los nodos de un catch', async () => {
  const { page, saved } = await open([TAB, at('a', 'json', 200, 100), at('m', 'rbe', 200, 200, { func: 'rbe', property: 'payload', septopics: true }), at('c', 'catch', 200, 300, { scope: null })]);
  await nodeOf(page, 'c').click();
  await page.getByLabel('Errores de').selectOption('nodes');
  await page.getByLabel('a (json)').check();
  await nodeOf(page, 'm').click();
  await page.getByRole('button', { name: 'Editar como JSON' }).click();
  const config = page.getByLabel('Configuración', { exact: true }).last();
  await config.fill('{"func": ');
  await page.getByText('No es JSON válido').waitFor();
  await config.fill('{"func": "rbe", "property": "a.b", "raro": 1}');
  await page.getByLabel('Desactivado').check();
  await deploy(page);
  assert.deepEqual(saved().find(({ id }) => id === 'c').scope, ['a']);
  const node = saved().find(({ id }) => id === 'm');
  assert.deepEqual([node.property, node.raro, node.d, node.septopics, node.x], ['a.b', 1, true, undefined, 200]);
});

test('mover, deshacer, copiar, pegar y borrar con el teclado', async () => {
  const { page } = await open([TAB, at('a', 'json', 200, 100, { wires: [['b']] }), at('b', 'debug', 400, 100, { wires: [] })]);
  const status = page.locator('#cambios');
  const start = await middle(nodeOf(page, 'a').locator('.cuerpo'));
  await drag(page, start, { x: start.x + 40, y: start.y + 60 });
  await status.getByText('1 cambio sin desplegar').waitFor();
  const moved = await middle(nodeOf(page, 'a').locator('.cuerpo'));
  assert.deepEqual([Math.round(moved.x - start.x), Math.round(moved.y - start.y)], [40, 60]);
  await page.keyboard.press('Control+z');
  await status.getByText('Todo desplegado').waitFor();

  await page.keyboard.press('Control+a');
  await page.keyboard.press('Control+c');
  await page.keyboard.press('Control+v');
  assert.equal(await page.locator('.nodo').count(), 4);
  assert.equal(await page.locator('[data-wire]').count(), 2);
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Delete');
  assert.equal(await page.locator('.nodo').count(), 2);

  await page.locator('[data-wire] .zona').click({ force: true });
  await page.keyboard.press('Delete');
  assert.equal(await page.locator('[data-wire]').count(), 0);
});

test('soltar un nodo sobre un cable lo intercala, y tirar al vacío ofrece uno nuevo', async () => {
  const { page, saved } = await open([TAB, at('a', 'json', 200, 100, { wires: [['b']] }), at('b', 'debug', 600, 100, { wires: [] })]);
  const line = await middle(page.locator('[data-wire] .zona'));
  await fromPalette(page, 'delay', line.x, line.y);
  assert.equal(await page.locator('[data-wire]').count(), 2);
  const from = await middle(nodeOf(page, 'a').locator('.salida'));
  await drag(page, from, { x: from.x + 60, y: from.y + 160 });
  await page.getByLabel('Añadir nodo').fill('temp');
  await page.keyboard.press('Enter');
  await nodeOf(page, 'template').waitFor();
  assert.equal(await page.locator('[data-wire]').count(), 3);
  await page.keyboard.press('Control+z');
  assert.equal(await nodeOf(page, 'template').count(), 0);
  await deploy(page);
  const delay = saved().find((node) => node.type === 'delay');
  assert.deepEqual(delay.wires, [['b']]);
});

test('un despliegue rechazado señala el nodo y no toca lo que hay en marcha', async () => {
  const { page, saved, shot } = await open([TAB, at('a', 'json', 200, 100), { id: 't2', type: 'tab', label: 'Dos' }]);
  await nodeOf(page, 'a').click();
  await page.locator('#formulario').getByLabel('Propiedad').fill('a..b');
  await page.getByRole('tab', { name: 'Dos' }).click();
  await page.click('#desplegar');
  await page.locator('#aviso.error').waitFor();
  await page.locator('.nodo.fallo').waitFor();
  assert.equal(await field(page, 'Nombre').inputValue(), 'a');
  await shot('error');
  assert.equal(saved().find((node) => node.id === 'a').property, undefined);
});

test('un fichero con un nodo mal configurado se abre parado y se arregla', async () => {
  const { page, saved, problems, shot } = await open([TAB, at('a', 'json', 200, 100, { property: 'a..b' }), at('b', 'json', 200, 200, { property: 'c..d' })]);
  const stopped = page.locator('#parado');
  await stopped.getByText('Los flujos están parados').waitFor();
  await nodeOf(page, 'a').and(page.locator('.fallo')).waitFor();
  await shot('parado');
  // Se puede reintentar sin cambiar nada: lo que falla puede estar fuera del flujo.
  assert.ok(await page.locator('#desplegar').isEnabled());

  await stopped.getByRole('button', { name: 'Ver el nodo' }).click();
  await field(page, 'Propiedad').fill('payload');
  await page.click('#desplegar');
  // Arreglado el primero, señala el segundo.
  await nodeOf(page, 'b').and(page.locator('.fallo')).waitFor();
  await stopped.getByText('«b»').waitFor();
  await field(page, 'Propiedad').fill('payload');
  assert.equal(saved()[1].property, 'a..b');
  await deploy(page);
  await stopped.waitFor({ state: 'hidden' });
  assert.equal(await page.locator('.fallo').count(), 0);
  assert.deepEqual(saved().slice(1).map((node) => node.property), ['payload', 'payload']);
  assert.deepEqual(problems.filter((problem) => !problem.includes('400')), []);
});

test('el borrador sobrevive a recargar la página y se puede descartar', async () => {
  const { page } = await open([TAB, at('a', 'json', 200, 100)]);
  await nodeOf(page, 'a').click();
  await field(page, 'Nombre').fill('nuevo');
  await page.waitForFunction(() => localStorage.getItem('ferrored-borrador')?.includes('nuevo'));
  await page.reload();
  await nodeOf(page, 'nuevo').waitFor();
  await page.getByRole('button', { name: 'Descartarlo' }).click();
  await nodeOf(page, 'a').waitFor();
});

test('si otro despliega antes, se elige entre recargar y sobrescribir', async () => {
  const { page, context, url, saved } = await open([TAB, at('a', 'json', 200, 100)]);
  const other = await context.newPage();
  await other.goto(url);
  await nodeOf(page, 'a').click();
  await field(page, 'Nombre').fill('mío');
  await nodeOf(other, 'mío').or(nodeOf(other, 'a')).first().click();
  await field(other, 'Nombre').fill('suyo');
  await deploy(other);
  await page.click('#desplegar');
  await page.getByRole('button', { name: 'Sobrescribir' }).click();
  await page.locator('#cambios', { hasText: 'Todo desplegado' }).waitFor();
  assert.equal(saved().find((node) => node.id === 'a').name, 'mío');
  // La otra página, sin cambios, se pone al día sola.
  await nodeOf(other, 'mío').waitFor();
});

test('el estado y los errores se ven en vivo', async () => {
  const { page, problems } = await open([TAB,
    at('i', 'inject', 140, 100, { props: [{ p: 'payload' }], payload: '<img src=x onerror=alert(1)>', payloadType: 'str', wires: [['f']] }),
    at('f', 'function', 340, 100, { func: 'node.status({fill:"red",shape:"ring",text:msg.payload});\nthrow new Error("ay");', outputs: 1 })]);
  await nodeOf(page, 'i').locator('.boton').click();
  await page.locator('.mensajes .error').getByText('ay').waitFor();
  await nodeOf(page, 'f').locator('.estado', { hasText: '<img' }).waitFor();
  assert.equal(await page.locator('img').count(), 0);
  assert.deepEqual(problems, []);
});

test('el panel de depuración se oculta, avisa de lo que llega y se acuerda', async () => {
  const send = (id, y, wires) => at(id, 'inject', 140, y, { props: [{ p: 'payload' }], payload: id, payloadType: 'str', wires });
  const { page, problems, shot } = await open([TAB, send('bien', 100, [['d']]), send('mal', 200, [['f']]),
    at('d', 'debug', 340, 100, { active: true, tosidebar: true, complete: 'payload', targetType: 'msg' }),
    at('f', 'function', 340, 200, { func: 'throw new Error("ay");', outputs: 1 })]);
  const panel = page.locator('#depuracion');
  const toggle = page.locator('#ver-depuracion');
  const press = (id) => nodeOf(page, id).locator('.boton').click();
  const canvas = async () => (await page.locator('#lienzo').boundingBox()).height;
  await press('bien');
  await panel.getByText('bien', { exact: true }).waitFor();
  assert.equal(await toggle.getAttribute('aria-expanded'), 'true');

  const before = await canvas();
  await toggle.focus();
  await page.keyboard.press('Enter');
  await panel.waitFor({ state: 'hidden' });
  assert.equal(await toggle.getAttribute('aria-expanded'), 'false');
  assert.ok(await canvas() > before + 100);
  await press('bien');
  await page.getByRole('button', { name: 'Depuración: 1 mensaje nuevo', exact: true }).waitFor();
  await press('mal');
  await page.getByRole('button', { name: 'Depuración: 2 mensajes nuevos, 1 con error', exact: true }).waitFor();
  await shot('depuracion-oculta');

  // Un despliegue que falla se ve igual.
  await nodeOf(page, 'f').click();
  await field(page, 'Con cada mensaje').fill('return (');
  await page.click('#desplegar');
  await page.locator('#aviso', { hasText: 'No se ha desplegado' }).waitFor();

  await page.reload();
  await nodeOf(page, 'f').waitFor();
  assert.ok(await panel.isHidden());
  await press('mal');
  await page.locator('#ver-depuracion .nuevos.error').waitFor();
  await toggle.click();
  await panel.locator('.error', { hasText: 'ay' }).waitFor();
  assert.equal(await page.locator('.nuevos').count(), 0);
  await page.reload();
  await panel.waitFor();
  assert.deepEqual(problems.filter((text) => !text.includes('400')), []);
});

test('sin localStorage el panel de depuración se oculta igual', async () => {
  const { page, context, url } = await open([TAB]);
  await context.addInitScript(() => Object.defineProperty(window, 'localStorage', { get() { throw new Error('prohibido'); } }));
  await page.goto(url);
  const panel = page.locator('#depuracion');
  await panel.waitFor();
  await page.click('#ver-depuracion');
  await panel.waitFor({ state: 'hidden' });
  await page.click('#ver-depuracion');
  await panel.waitFor();
});

test('lo que falla o manda un nodo de un subflujo señala la instancia', async () => {
  const sub = { id: 's', type: 'subflow', name: 'Medir', in: [{ x: 1, y: 1, wires: [{ id: 'f' }] }], out: [], env: [{ name: 'QUIEN', type: 'str', value: 'nadie' }] };
  const inner = { ...at('f', 'function', 200, 100, { func: 'throw new Error("ay " + env.get("QUIEN"));', outputs: 1 }), z: 's' };
  const bad = { ...at('j', 'json', 200, 200, { property: 'a..b' }), z: 's' };
  const flows = [TAB, sub, inner, bad,
    at('i', 'inject', 140, 100, { props: [{ p: 'payload' }], payload: '1', payloadType: 'num', wires: [['uso']] }),
    at('uso', 'subflow:s', 340, 100, { name: 'bomba', env: [{ name: 'QUIEN', type: 'str', value: 'ana' }] })];
  const { page } = await open(flows);
  await page.locator('#parado').getByText('subflujo «Medir»').waitFor();
  await page.locator('#parado').getByRole('button', { name: 'Ver el nodo' }).waitFor();
  await nodeOf(page, 'bomba').and(page.locator('.fallo')).waitFor();

  const fine = await open(flows.filter((node) => node !== bad));
  await nodeOf(fine.page, 'i').locator('.boton').click();
  const row = fine.page.locator('.mensajes .error', { hasText: 'ay ana' });
  await row.getByRole('button', { name: 'bomba › f' }).click();
  await nodeOf(fine.page, 'bomba').and(fine.page.locator('.elegido')).waitFor();
  await fine.shot('subflujo');
  assert.deepEqual(fine.saved(), flows.filter((node) => node !== bad));
});

test('un panel desde cero: se dibuja, se despliega y se usa', async () => {
  const { page, context, saved, problems, shot } = await open();
  await fromPalette(page, 'inject', 300, 200);
  await fromPalette(page, 'ui-text', 540, 200);
  await field(page, 'Texto').fill('Presión');
  await fromPalette(page, 'ui-button', 300, 320);
  await field(page, 'Texto').fill('Vaciar');
  await page.locator('#formulario .campo', { hasText: 'msg.payload al pulsar' }).locator('input').fill('orden');
  await fromPalette(page, 'debug', 540, 320);
  await wire(page, 'inject', 'Presión');
  await wire(page, 'Vaciar', 'debug');

  // El panel, la página y el grupo se han creado solos; se les pone nombre.
  await page.click('#paneles');
  const rows = page.locator('.rama .nombre');
  assert.deepEqual(await rows.allTextContents(), ['Panel', 'Página', 'Grupo', 'Presión', 'Vaciar', 'Tema']);
  await rows.getByText('Página', { exact: true }).click();
  await field(page, 'Nombre').fill('Bomba');
  await field(page, 'Ruta').fill('/bomba');
  await page.getByRole('button', { name: '‹ Paneles' }).click();
  await shot('paneles');
  await deploy(page);
  assert.equal(saved().find((node) => node.type === 'ui-text').group, saved().find((node) => node.type === 'ui-group').id);

  const opened = context.waitForEvent('page');
  await page.locator('.rama.ui-page').getByText('Abrir').click();
  const panel = await opened;
  assert.match(panel.url(), /\/dashboard\/bomba$/);
  await panel.getByText('sin datos todavía').waitFor();
  await nodeOf(page, 'inject').locator('.boton').click();
  await panel.getByText(/^\d{13}$/).waitFor();
  await panel.getByRole('button', { name: 'Vaciar' }).click();
  await page.locator('.mensajes > li').getByText('orden').waitFor();
  assert.deepEqual(problems, []);
});

test('las opciones de una lista se guardan con su tipo, como en Dashboard 2', async () => {
  const { page, saved, problems } = await open([TAB]);
  await fromPalette(page, 'ui-dropdown', 400, 200);
  await field(page, 'Texto').first().fill('Receta');
  await page.getByRole('button', { name: '+ Añadir' }).click();
  await page.getByRole('button', { name: '+ Añadir' }).click();
  const row = (i) => page.locator('.filas li').nth(i);
  await row(0).getByLabel('Texto', { exact: true }).fill('Tomate');
  await row(0).getByLabel('Valor', { exact: true }).fill('tomate');
  await row(1).getByLabel('Valor: tipo').selectOption('num');
  await row(1).getByLabel('Valor', { exact: true }).fill('2.5');
  await row(2).getByLabel('Valor: tipo').selectOption('bool');
  await row(2).getByLabel('Valor', { exact: true }).selectOption('false');
  await deploy(page);
  assert.deepEqual(saved().find((node) => node.type === 'ui-dropdown').options, [
    { label: 'Tomate', value: 'tomate', type: 'str' }, { label: '', value: 2.5, type: 'num' }, { label: '', value: false, type: 'bool' },
  ]);
  assert.deepEqual(problems, []);
});

test('las acciones de un ui-control eligen partes del panel', async () => {
  const { page, saved, problems, shot } = await open([TAB]);
  await fromPalette(page, 'ui-text', 300, 200);
  await field(page, 'Texto').first().fill('Caudal');
  await fromPalette(page, 'ui-control', 500, 200);
  const row = (i) => page.locator('.filas li').nth(i);
  await row(0).getByLabel('Página', { exact: true }).selectOption('page');
  await row(0).getByLabel('Página', { exact: true }).nth(1).selectOption({ label: 'Página' });
  await page.getByRole('button', { name: '+ Añadir' }).click();
  await row(1).getByLabel('Acción').selectOption('hide');
  await row(1).getByLabel('Qué').selectOption('widget');
  await row(1).getByLabel('Widget', { exact: true }).selectOption({ label: 'Página › Grupo › Caudal' });
  await shot('control');
  await page.click('#paneles');
  await page.getByRole('button', { name: '+ Enlace' }).click();
  await field(page, 'Dirección').fill('https://example.com');
  await deploy(page);
  const of = (type) => saved().find((node) => node.type === type);
  assert.deepEqual(of('ui-control').actions, [
    { action: 'navigate', targetType: 'page', target: of('ui-page').id }, { action: 'hide', targetType: 'widget', target: of('ui-text').id },
  ]);
  assert.deepEqual([of('ui-link').ui, of('ui-link').path], [of('ui-base').id, 'https://example.com']);
  assert.deepEqual(problems, []);
});

test('pestañas, ventanas y el botón que las abre', async () => {
  const { page, saved, problems, shot } = await open([TAB]);
  await fromPalette(page, 'ui-button', 300, 200);
  await page.click('#paneles');
  await page.locator('.rama.ui-page .nombre').click();
  await field(page, 'Disposición').selectOption('tabs');
  await page.getByRole('button', { name: '+ Añadir' }).first().click();
  await page.locator('.filas li').first().getByLabel('Nombre').fill('Ajustes');
  await page.locator('.volver').click();
  await page.locator('.rama.ui-group .nombre').click();
  await field(page, 'Pestaña').selectOption({ label: 'Ajustes' });
  await page.locator('.volver').click();
  await page.getByRole('button', { name: '+ Grupo' }).click();
  await field(page, 'Nombre').fill('Límites');
  await field(page, 'Dónde sale').selectOption('dialog');
  assert.equal(await field(page, 'Pestaña').count(), 0);
  await page.locator('.volver').click();
  await page.getByText('ventana', { exact: true }).waitFor();
  await shot('pestanas');
  await nodeOf(page, 'botón').click();
  await page.getByLabel('msg.payload al pulsar: tipo').selectOption('navigate');
  assert.equal(await page.getByLabel('msg.payload al pulsar', { exact: true }).inputValue(), '_next');
  await page.getByLabel('msg.payload al pulsar: tipo').selectOption('popup');
  await page.getByLabel('msg.payload al pulsar', { exact: true }).selectOption({ label: 'Página › Límites' });
  await fromPalette(page, 'ui-control', 500, 200);
  const row = page.locator('.filas li').first();
  await row.getByLabel('Acción').selectOption('hide');
  await row.getByLabel('Qué').selectOption('tab');
  await row.getByLabel('Pestaña', { exact: true }).selectOption({ label: 'Página › Ajustes' });
  await deploy(page);
  const of = (type) => saved().filter((node) => node.type === type);
  const [{ id, tabs: [tab], untabbedGroups }] = of('ui-page');
  const [first, second] = of('ui-group');
  assert.deepEqual([tab.name, untabbedGroups, first.tab], ['Ajustes', 'tabs', tab.id]);
  assert.match(tab.id, /^[\da-f]{16}$/);
  assert.deepEqual([second.groupType, of('ui-button')[0].payload, of('ui-button')[0].payloadType], ['dialog', second.id, 'popup']);
  assert.equal(of('ui-control')[0].actions[0].target, `${id}:${tab.id}`);
  assert.deepEqual(problems, []);
});

test('TCP cifrado: el certificado se pega, no se enseña y se puede cambiar', async () => {
  const { page, url, saved, problems, shot } = await open([TAB, at('i', 'inject', 160, 100, { props: [{ p: 'payload' }], payload: 'hola\n', payloadType: 'str' }), at('d', 'debug', 600, 240, { wires: [] })]);
  const { cert, key } = certificate();
  const port = await freePort();
  await fromPalette(page, 'tcp in', 360, 240);
  await field(page, 'Puerto').fill(port);
  await field(page, 'msg.payload es').selectOption('utf8');
  await field(page, 'Partir por').fill('\\n');
  assert.equal(await field(page, 'Equipo').count(), 0);
  // El nodo de configuración se crea y se rellena sin salir del formulario.
  await page.getByRole('button', { name: '+ Nuevo' }).click();
  await field(page, 'Nombre').fill('servidor');
  await field(page, 'Certificado propio').fill(cert);
  await field(page, 'Clave privada').fill(key);
  await shot('tls');
  await page.getByRole('button', { name: `‹ tcp:${port}` }).click();
  assert.equal(await field(page, 'Cifrado (TLS)').locator('option:checked').textContent(), 'servidor');
  await shot('tcp-in');

  await fromPalette(page, 'tcp out', 440, 100);
  await field(page, 'Equipo').fill('localhost');
  await field(page, 'Puerto').fill(port);
  await page.getByRole('button', { name: '+ Nuevo' }).click();
  await field(page, 'Nombre').fill('cliente');
  await field(page, 'Autoridad (CA)').fill(cert);
  await wire(page, 'i', `tcp:${port}`);
  await wire(page, `tcp:${port}`, 'd');
  // Ni el borrador ni lo que se copia llevan el certificado.
  await page.waitForFunction(() => localStorage.getItem('ferrored-borrador')?.includes('cliente'));
  assert.ok(!(await page.evaluate(() => JSON.stringify(localStorage))).includes('BEGIN'));
  await deploy(page);

  const find = (name) => saved().find((node) => node.name === name);
  const tcpIn = saved().find(({ type }) => type === 'tcp in');
  assert.deepEqual(find('servidor').credentials, { certdata: cert, keydata: key });
  assert.deepEqual(find('cliente').credentials, { cadata: cert });
  assert.deepEqual([tcpIn.port, tcpIn.tls, tcpIn.newline, tcpIn.server], [port, find('servidor').id, '\\n', 'server']);
  await page.waitForTimeout(300);
  await nodeOf(page, 'i').locator('.boton').click();
  await page.locator('.mensajes > li').getByText('hola').waitFor();

  // Vuelto a abrir se ve que está puesto, pero no cuál es, ni en la respuesta.
  const answers = [];
  page.on('response', async (response) => { if (response.url().includes('credentials/')) answers.push(await response.text()); });
  await page.reload();
  await page.locator('.nodo', { hasText: `tcp:${port}` }).first().click();
  await page.getByRole('button', { name: 'Editar', exact: true }).click();
  await page.getByText('Guardado en ferrored').first().waitFor();
  assert.equal(await field(page, 'Clave privada').inputValue(), '');
  assert.deepEqual(answers.map((text) => JSON.parse(text)), [{ has_certdata: true, has_keydata: true }]);
  assert.ok(!(await (await page.request.get(`${url}flows`)).text()).includes('BEGIN'));
  // Cambiar otra cosa no lo borra; borrarlo es cosa de su botón, y se puede uno arrepentir.
  await field(page, 'Nombre').fill('otro');
  await page.getByRole('button', { name: 'Borrar lo guardado' }).first().click();
  await page.getByText('Se borrará al desplegar').waitFor();
  await page.getByRole('button', { name: 'No borrar' }).click();
  await deploy(page);
  assert.deepEqual(find('otro').credentials, { certdata: cert, keydata: key });
  await page.getByRole('button', { name: 'Borrar lo guardado' }).nth(1).click();
  await page.getByRole('button', { name: 'Borrar lo guardado' }).first().click();
  await field(page, 'Certificados').selectOption({ label: 'En ficheros del equipo de ferrored' });
  await field(page, 'Certificado propio').fill('/no/existe.pem');
  await field(page, 'Certificados').selectOption({ label: 'Pegados aquí' });
  await page.getByRole('button', { name: 'Borrar', exact: true }).click();
  await page.locator('dialog').getByText(`Lo usa un nodo: tcp:${port}`).waitFor();
  await page.locator('dialog').getByRole('button', { name: 'Borrar' }).click();
  assert.equal(await field(page, 'Cifrado (TLS)').locator('option:checked').textContent(), 'Uno que ya no existe');
  assert.deepEqual(problems, []);
});

test('tcp request pide lo que hace falta en cada modo', async () => {
  const echo = createServer((socket) => socket.on('data', (data) => socket.write(`${data}fin;sobra`)));
  await new Promise((resolve) => { echo.listen(0, '127.0.0.1', resolve); });
  cleanup.push(() => echo.close());
  const { page, saved } = await open([TAB, at('i', 'inject', 160, 100, { props: [{ p: 'payload' }], payload: 'eco', payloadType: 'str' }), at('d', 'debug', 640, 100, { wires: [] })]);
  await fromPalette(page, 'tcp request', 400, 100);
  await field(page, 'Nombre').fill('pide');
  await field(page, 'Equipo').fill('127.0.0.1');
  await field(page, 'Puerto').fill(String(echo.address().port));
  assert.equal(await field(page, 'Milisegundos').inputValue(), '0');
  await field(page, 'La respuesta acaba').selectOption('char');
  assert.equal(await field(page, 'Carácter').inputValue(), '\\n');
  await field(page, 'Carácter').fill(';');
  await field(page, 'msg.payload es').selectOption('string');
  await wire(page, 'i', 'pide');
  await wire(page, 'pide', 'd');
  await deploy(page);
  const { out, splitc, ret } = saved().find(({ name }) => name === 'pide');
  assert.deepEqual([out, splitc, ret], ['char', ';', 'string']);
  await nodeOf(page, 'i').locator('.boton').click();
  await page.locator('.mensajes > li').getByText('ecofin;').waitFor();
});

test('un widget nuevo y lo que crea se deshacen de una vez', async () => {
  const { page } = await open([TAB, at('a', 'inject', 300, 200)]);
  await drag(page, await middle(nodeOf(page, 'a').locator('.salida')), { x: 600, y: 300 });
  await page.getByLabel('Añadir nodo').fill('ui-gauge');
  await page.keyboard.press('Enter');
  await nodeOf(page, 'medidor').waitFor();
  assert.equal(await page.locator('[data-wire]').count(), 1);
  await page.click('#deshacer');
  await page.locator('#cambios', { hasText: 'Todo desplegado' }).waitFor();
});

test('los colores de un led se eligen, se ordenan y se guardan con su tipo', async () => {
  const flows = JSON.parse(readFileSync(join(ROOT, 'examples/panel.json'), 'utf8'));
  const { page, saved, problems, shot } = await open(flows);
  await nodeOf(page, 'Aviso de presión').click();
  await page.getByRole('button', { name: 'Añadir' }).last().click();
  const last = page.locator('.filas li').nth(3);
  await last.getByLabel('Tipo').selectOption('bool');
  await last.getByLabel('Si msg.payload es', { exact: true }).selectOption('true');
  await last.getByLabel('Color', { exact: true }).fill('#2a78d6');
  await page.locator('.filas li').nth(0).getByRole('button', { name: 'Quitar' }).click();
  await field(page, 'Forma').selectOption('square');
  await shot('led');
  await deploy(page);
  const old = flows.find(({ type }) => type === 'ui-led');
  const states = [...old.states.slice(1), { color: '#2a78d6', value: true, valueType: 'bool' }];
  assert.deepEqual(saved().find(({ type }) => type === 'ui-led'), { ...old, states, shape: 'square' });
  assert.deepEqual(problems, []);
});

test('una ui-template se escribe en el diseñador y dice al desplegar lo que no se puede usar', async () => {
  // Solo la template del ejemplo y su panel.
  const flows = JSON.parse(readFileSync(join(ROOT, 'examples/panel.json'), 'utf8'))
    .filter(({ type, z }) => !z || type === 'ui-template').map((node) => (node.z ? { ...node, y: 200 } : node));
  const { page, saved, problems, shot } = await open(flows);
  await nodeOf(page, 'Ficha de la línea').click();
  await shot('plantilla');
  const format = '<p>{{ msg.payload.linea }}</p>\n<v-icon>mdi-check</v-icon>';
  await field(page, 'HTML').fill(format);
  await deploy(page);
  await page.locator('.mensajes > li').getByText('<v-icon> es de Vuetify').waitFor();
  const old = flows.find(({ type }) => type === 'ui-template');
  assert.deepEqual(saved().find(({ type }) => type === 'ui-template'), { ...old, format });
  assert.deepEqual(problems, []);
});

test('el ejemplo de los paneles se abre, se cambia y no pierde nada', async () => {
  const flows = JSON.parse(readFileSync(join(ROOT, 'examples/panel.json'), 'utf8'));
  const { page, saved, problems, shot } = await open(flows);
  const find = (id) => saved().find((node) => node.id === id);
  await nodeOf(page, 'Ahora').click();
  const third = page.locator('.filas li').nth(2);
  await third.getByLabel('Nombre').fill('peligro');
  await third.getByLabel('Color', { exact: true }).fill('#ff0000');
  await page.getByText('Más opciones').click();
  await field(page, 'Delante del valor').fill('≈');
  await shot('medidor');

  // Del widget a su grupo y vuelta.
  await page.getByRole('button', { name: 'Editar', exact: true }).click();
  assert.equal(await field(page, 'Nombre').inputValue(), 'Presión');
  await page.getByRole('button', { name: '‹ Ahora' }).click();
  await nodeOf(page, 'Ahora').and(page.locator('.elegido')).waitFor();

  await page.click('#paneles');
  await page.getByRole('button', { name: 'Subir Mandos' }).click();
  await deploy(page);
  const gauge = flows.find((node) => node.title === 'Ahora');
  const segments = gauge.segments.with(2, { ...gauge.segments[2], text: 'peligro', color: '#ff0000' });
  assert.deepEqual(find(gauge.id), { ...gauge, prefix: '≈', segments });
  const orders = saved().filter((node) => node.type === 'ui-group' && node.page === flows.find(({ name }) => name === 'Mandos').page).sort((a, b) => a.order - b.order).map((node) => node.name);
  assert.deepEqual(orders, ['Mandos', 'Estado', 'Presión', '¿Vaciar la bomba?']);
  const others = (list) => list.filter((node) => node.type !== 'ui-group' && node.id !== gauge.id);
  assert.deepEqual(others(saved()), others(flows));

  // Borrar la página se lleva lo de dentro, avisando, y se puede deshacer.
  await page.locator('.rama.ui-page .nombre').getByText('Bomba', { exact: true }).click();
  await page.getByRole('button', { name: 'Borrar', exact: true }).click();
  await page.getByText('4 grupos y 9 widgets').waitFor();
  await page.locator('dialog').getByRole('button', { name: 'Borrar' }).click();
  await page.locator('.rama.ui-base').waitFor();
  assert.equal(await page.locator('.rama.ui-page').getByText('Bomba', { exact: true }).count(), 0);
  assert.equal(await nodeOf(page, 'Ahora').count(), 0);
  await page.click('#deshacer');
  await page.locator('#cambios', { hasText: 'Todo desplegado' }).waitFor();
  assert.deepEqual(problems, []);
});

test('un grupo nuevo desde el widget, y un widget que se queda sin grupo', async () => {
  const { page, saved } = await open([TAB, at('v', 'ui-text', 300, 200, { group: 'perdido', label: 'Caudal', wires: [] })]);
  await page.locator('#parado').getByText('no existe el ui-group').waitFor();
  await page.click('#paneles');
  await page.getByText('Sin sitio').waitFor();
  await page.locator('.rama .nombre', { hasText: 'v' }).click();
  await page.getByRole('button', { name: '+ Nuevo' }).click();
  await field(page, 'Nombre').fill('Sala');
  await page.getByRole('button', { name: '‹ v' }).click();
  assert.equal(await field(page, 'Grupo').locator('option:checked').textContent(), 'Página › Sala');
  await deploy(page);
  assert.equal(saved().find((node) => node.id === 'v').group, saved().find((node) => node.name === 'Sala').id);
});

test('con usuarios pide la contraseña y quien solo lee no puede cambiar nada', async () => {
  const users = [{ username: 'ana', password: HASH, permissions: '*' }, { username: 'panel', password: HASH, permissions: 'read' }];
  const { page } = await open([TAB, at('a', 'json', 200, 100), ...PANEL], { users });
  await page.getByLabel('Usuario').fill('panel');
  await page.getByLabel('Contraseña').fill('mal');
  await page.keyboard.press('Enter');
  await page.getByText('usuario o contraseña incorrectos').waitFor();
  await page.getByLabel('Contraseña').fill('secreta');
  await page.keyboard.press('Enter');
  await nodeOf(page, 'a').click();
  assert.ok(await page.locator('#desplegar').isHidden());
  assert.ok(await field(page, 'Nombre').isDisabled());
  await page.keyboard.press('Delete');
  assert.equal(await page.locator('.nodo').count(), 1);
  await page.click('#paneles');
  await page.locator('.rama.ui-group .nombre').click();
  assert.ok(await field(page, 'Nombre').isDisabled());
  await page.getByRole('button', { name: '‹ Paneles' }).click();
  assert.equal(await page.locator('.arbol .anadir, .arbol .icono').count(), 0);
  await page.click('#salir');
  await page.getByLabel('Usuario').waitFor();
});

test('con 500 nodos, mover todos sigue siendo fluido', async () => {
  const nodes = Array.from({ length: 500 }, (_, i) => at(`n${i}`, 'json', 100 + (i % 20) * 160, 60 + Math.floor(i / 20) * 60, { wires: i % 20 < 19 ? [[`n${i + 1}`]] : [[]] }));
  const { page } = await open([TAB, ...nodes]);
  await nodeOf(page, 'n0').waitFor();
  await page.keyboard.press('Control+a');
  const start = await middle(nodeOf(page, 'n21').locator('.cuerpo'));
  await page.mouse.move(start.x, start.y);
  await page.mouse.down();
  const time = await page.evaluate(() => new Promise((resolve) => {
    const from = performance.now();
    let step = 0;
    const next = () => {
      if (step++ === 30) { resolve((performance.now() - from) / 30); return; }
      dispatchEvent(new PointerEvent('pointermove', { pointerId: 1, clientX: 400 + step * 5, clientY: 300 }));
      document.querySelector('#lienzo').getBoundingClientRect();
      requestAnimationFrame(next);
    };
    next();
  }));
  await page.mouse.up();
  await page.locator('#cambios', { hasText: '500 cambios' }).waitFor();
  // Holgado: en local ronda los 17 ms y las máquinas de la CI son lentas.
  assert.ok(time < 100, `${time.toFixed(1)} ms por fotograma`);
  console.log(`# ${time.toFixed(1)} ms por fotograma`);
});

async function until(check) {
  for (let i = 0; i < 200 && !check(); i += 1) await new Promise((resolve) => { setTimeout(resolve, 50); });
  assert.ok(check(), 'no ha llegado a tiempo');
}

/** Un broker MQTT 3.1.1 mínimo: acepta a cualquiera y devuelve lo que se publica. */
async function broker() {
  const received = [];
  const server = createServer((socket) => {
    let buffer = Buffer.alloc(0);
    socket.on('error', () => {});
    socket.on('data', (data) => {
      buffer = Buffer.concat([buffer, data]);
      while (buffer.length >= 2 && buffer.length >= 2 + buffer[1]) {
        const packet = buffer.subarray(0, 2 + buffer[1]);
        buffer = buffer.subarray(packet.length);
        const kind = packet[0] >> 4;
        received.push(packet.toString('latin1'));
        if (kind === 1) socket.write(Buffer.from([0x20, 2, 0, 0]));
        if (kind === 3) socket.write(packet);
        if (kind === 8) socket.write(Buffer.from([0x90, 3, packet[2], packet[3], 0]));
        if (kind === 12) socket.write(Buffer.from([0xd0, 0]));
      }
    });
  });
  await new Promise((resolve) => { server.listen(0, '127.0.0.1', resolve); });
  cleanup.push(() => server.close());
  return { port: String(server.address().port), received };
}

test('la respuesta de las credenciales no estorba a lo que se está escribiendo', async () => {
  const { page, problems } = await open([TAB, at('a', 'mqtt in', 300, 100, { topic: 'a', broker: 'b' }),
    { id: 'b', type: 'mqtt-broker', name: '', broker: 'antiguo', port: '1883', protocolVersion: '4' }]);
  let answer;
  const asked = new Promise((resolve) => { answer = resolve; });
  let release;
  const wait = new Promise((resolve) => { release = resolve; });
  await page.route('**/credentials/**', async (route) => { answer(); await wait; await route.continue(); });
  await nodeOf(page, 'a').click();
  await page.getByRole('button', { name: 'Editar', exact: true }).click();
  await asked;
  await page.getByText('Comprobando si hay algo guardado').waitFor();
  await field(page, 'Servidor').selectText();
  release();
  await page.getByText('Sin poner.').waitFor();
  await page.keyboard.type('nuevo');
  assert.equal(await field(page, 'Servidor').inputValue(), 'nuevo');
  assert.deepEqual(problems, []);
});

test('MQTT: el broker se crea desde el nodo y lo de MQTT 5 sale solo con esa versión', async () => {
  const { port, received } = await broker();
  const { page, saved, problems, shot } = await open([TAB, at('i', 'inject', 160, 100, { props: [{ p: 'payload' }], payload: 'hola', payloadType: 'str' }), at('d', 'debug', 640, 240, { wires: [] })]);
  await fromPalette(page, 'mqtt out', 440, 100);
  await field(page, 'Tema').fill('planta/luz');
  await page.getByRole('button', { name: '+ Nuevo' }).click();
  await field(page, 'Servidor').fill('127.0.0.1');
  await field(page, 'Puerto').fill(port);
  await field(page, 'Usuario').fill('ana');
  await field(page, 'Contraseña').fill('secreta');
  await page.getByText('Más opciones').click();
  await page.getByText('Mensaje al conectar').click();
  await field(page, 'Tema').first().fill('planta/estado');
  await field(page, 'Contenido').first().fill('en marcha');
  await field(page, 'Lo retiene el broker').first().selectOption('Sí');
  await shot('mqtt-broker');
  await page.getByRole('button', { name: '‹ planta/luz' }).click();
  await fromPalette(page, 'mqtt in', 440, 240);
  await field(page, 'Tema').fill('planta/#');
  await field(page, 'Broker').selectOption(`127.0.0.1:${port}`);
  assert.equal(await page.getByText('Más opciones').count(), 0);
  await shot('mqtt-in');
  await wire(page, 'i', 'planta/luz');
  await wire(page, 'planta/#', 'd');
  assert.ok(!(await page.evaluate(() => JSON.stringify(localStorage))).includes('secreta'));
  await deploy(page);
  const config = () => saved().find(({ type }) => type === 'mqtt-broker');
  assert.deepEqual(config().credentials, { user: 'ana', password: 'secreta' });
  assert.deepEqual([config().birthTopic, config().birthRetain, config().port], ['planta/estado', 'true', port]);
  await until(() => received.some((packet) => packet.includes('ana') && packet.includes('secreta')));
  await until(() => received.some((packet) => packet.includes('planta/#')));
  await nodeOf(page, 'i').locator('.boton').click();
  await page.locator('.mensajes > li').getByText('hola').waitFor();

  await page.locator('.nodo', { hasText: 'planta/#' }).click();
  await page.getByRole('button', { name: 'Editar', exact: true }).click();
  await field(page, 'Versión de MQTT').selectOption('5');
  assert.equal(await field(page, 'La sesión caduca a los (s)').isVisible(), true);
  await field(page, 'Propiedades de usuario').first().fill('{mal');
  assert.equal(await field(page, 'Propiedades de usuario').first().evaluate((input) => input.validity.valid), false);
  await field(page, 'Propiedades de usuario').first().fill('{"linea":"2"}');
  await page.locator('details', { hasText: 'Última voluntad' }).last().locator('summary').click();
  await field(page, 'Esperar antes (s)').fill('5');
  await shot('mqtt-5');
  await page.getByRole('button', { name: '‹ planta/#' }).click();
  await field(page, 'Mensajes retenidos').selectOption('2');
  await deploy(page);
  assert.deepEqual([config().protocolVersion, config().willMsg, config().userProps], ['5', { delay: '5' }, '{"linea":"2"}']);
  assert.equal(saved().find(({ type }) => type === 'mqtt in').rh, '2');
  assert.deepEqual(problems, []);
});

test('HTTP: un flujo se llama a sí mismo y responde con sus cabeceras', async () => {
  const { page, url, saved, problems, shot } = await open([TAB, at('i', 'inject', 160, 300, { props: [{ p: 'payload' }], payload: '7', payloadType: 'num' }), at('d', 'debug', 640, 300, { wires: [], complete: 'statusCode', targetType: 'msg' })]);
  await fromPalette(page, 'http in', 200, 100);
  await field(page, 'Ruta').fill('/linea/:id');
  await fromPalette(page, 'http response', 560, 100);
  await field(page, 'Código de estado').fill('201');
  await page.getByRole('button', { name: '+ Añadir' }).click();
  await field(page, 'Cabecera').fill('x-planta');
  await field(page, 'Valor').fill('norte');
  await page.getByRole('button', { name: '+ Añadir' }).click();
  await shot('http-response');
  await wire(page, '\\[get\\] /linea/:id', 'http \\(201\\)');
  await fromPalette(page, 'http request', 400, 300);
  await field(page, 'URL').fill(`${url}linea/{{payload}}`);
  assert.equal(await field(page, 'msg.payload').inputValue(), 'ignore');
  await field(page, 'msg.payload').selectOption('Va en la URL, como parámetros');
  await field(page, 'Método').selectOption('POST');
  assert.equal(await field(page, 'msg.payload').count(), 0);
  await field(page, 'Método').selectOption('GET');
  await field(page, 'msg.payload').selectOption('No se envía');
  await page.getByRole('button', { name: '+ Añadir' }).click();
  await field(page, 'Cabecera: tipo').selectOption('Authorization');
  await field(page, 'Valor').fill('Bearer uno');
  await shot('http-request');
  await wire(page, 'i', 'http request');
  await wire(page, 'http request', 'd');
  await deploy(page);
  const find = (type) => saved().find((node) => node.type === type);
  assert.deepEqual(find('http response').headers, { 'x-planta': 'norte' });
  assert.deepEqual(find('http request').headers, [{ keyType: 'Authorization', keyValue: '', valueType: 'other', valueValue: 'Bearer uno' }]);
  await nodeOf(page, 'i').locator('.boton').click();
  await page.locator('.mensajes > li').getByText('201').waitFor();
  const response = await page.request.get(`${url}linea/3`);
  assert.deepEqual([response.status(), response.headers()['x-planta']], [201, 'norte']);
  assert.deepEqual(problems, []);
});

test('WebSocket: el servidor y el cliente son el mismo ferrored', async () => {
  const { page, url, saved, problems, shot } = await open([TAB, at('i', 'inject', 160, 100, { props: [{ p: 'payload' }], payload: 'hola', payloadType: 'str' }), at('d', 'debug', 640, 240, { wires: [] })]);
  await fromPalette(page, 'websocket in', 400, 240);
  await page.getByRole('button', { name: '+ Nuevo' }).click();
  assert.equal(await field(page, 'Nombre').count(), 0);
  await field(page, 'Ruta').fill('/ws/planta');
  await page.getByRole('button', { name: '‹ /ws/planta' }).click();
  await shot('websocket-in');
  await fromPalette(page, 'websocket out', 400, 100);
  await field(page, 'Qué hace').selectOption('Se conecta a otro servidor');
  await page.getByRole('button', { name: '+ Nuevo' }).click();
  const target = `${url.replace('http', 'ws')}ws/planta`;
  await field(page, 'URL').fill(target);
  await page.getByText('Más opciones').click();
  await page.getByRole('button', { name: '+ Añadir' }).click();
  await field(page, 'Valor: tipo').selectOption('entorno');
  await field(page, 'Cabecera').fill('x-quien');
  await shot('websocket-client');
  await page.getByRole('button', { name: `‹ ${target}` }).click();
  await wire(page, 'i', 'ws://.*');
  await wire(page, '/ws/planta', 'd');
  await deploy(page);
  const find = (type) => saved().find((node) => node.type === type);
  assert.deepEqual([find('websocket in').server, find('websocket in').client], [find('websocket-listener').id, '']);
  assert.deepEqual([find('websocket out').server, find('websocket out').client], ['', find('websocket-client').id]);
  await nodeOf(page, 'ws://.*').getByText('conectado', { exact: true }).waitFor();
  await nodeOf(page, 'i').locator('.boton').click();
  await page.locator('.mensajes > li').getByText('hola').waitFor();
  assert.deepEqual(problems, []);
});

test('OPC UA: la seguridad y quién entra se eligen sin poder contradecirse', async () => {
  const { page, saved, problems, shot } = await open([TAB]);
  await fromPalette(page, 'OpcUa-Item', 200, 100);
  await field(page, 'Variable').fill('ns=2;s=Temperatura');
  await field(page, 'Tipo').selectOption('Double');
  await shot('opcua-item');
  await fromPalette(page, 'OpcUa-Client', 440, 100);
  assert.equal(await field(page, 'Mirar si cambia cada').count(), 0);
  await field(page, 'Qué hace').selectOption('monitor');
  await field(page, 'Mirar si cambia cada').fill('500');
  await field(page, 'Unidad').selectOption('milisegundos');
  await field(page, 'Avisar si cambia más de').fill('0.5');
  await shot('opcua-client');
  await page.getByRole('button', { name: '+ Nuevo' }).click();
  await field(page, 'Dirección').fill('opc.tcp://127.0.0.1:9');
  assert.equal(await field(page, 'Modo').count(), 0);
  await field(page, 'Política de seguridad').selectOption('Basic256Sha256');
  await field(page, 'Modo').selectOption('Solo firmado');
  await field(page, 'Quién entra').selectOption('Un certificado');
  await field(page, 'Fichero de la clave').fill('/no/existe.pem');
  await field(page, 'Quién entra').selectOption('Usuario y contraseña');
  await field(page, 'Usuario').fill('ana');
  await field(page, 'Contraseña').fill('secreta');
  await shot('opcua-endpoint');
  await wire(page, 'ns=2;s=Temperatura', 'OPC UA: monitor');
  await deploy(page);
  const find = (type) => saved().find((node) => node.type === type);
  const { endpoint, secpol, secmode, none, login, usercert, userprivatekey, credentials } = find('OpcUa-Endpoint');
  assert.deepEqual([endpoint, secpol, secmode, none, login, usercert, userprivatekey], ['opc.tcp://127.0.0.1:9', 'Basic256Sha256', 'Sign', false, true, false, '']);
  assert.deepEqual(credentials, { user: 'ana', password: 'secreta' });
  const client = find('OpcUa-Client');
  assert.deepEqual([client.action, client.time, client.timeUnit, client.deadbandvalue, client.wires], ['monitor', 500, 'ms', 0.5, [[], [], []]]);
  // Sin cifrar, el modo vuelve solo a ninguno.
  await page.locator('.nodo', { hasText: 'OPC UA: monitor' }).click();
  await page.getByRole('button', { name: 'Editar', exact: true }).click();
  assert.equal(await field(page, 'Quién entra').locator('option:checked').textContent(), 'Usuario y contraseña');
  await field(page, 'Política de seguridad').selectOption('None');
  await field(page, 'Quién entra').selectOption('Anónimo');
  await deploy(page);
  assert.deepEqual([find('OpcUa-Endpoint').secmode, find('OpcUa-Endpoint').none, find('OpcUa-Endpoint').login], ['None', true, false]);
  assert.deepEqual(problems, []);
});

test('SQL Server: la conexión, la consulta y sus parámetros', async () => {
  const { page, saved, problems, shot } = await open([TAB]);
  await fromPalette(page, 'MSSQL', 400, 100);
  await page.getByRole('button', { name: '+ Nuevo' }).click();
  await field(page, 'Servidor').fill('127.0.0.1');
  await field(page, 'Base de datos').fill('planta');
  await field(page, 'Usuario').fill('lector');
  await field(page, 'Contraseña').fill('secreta');
  await shot('mssql-cn');
  await page.getByRole('button', { name: '‹ MSSQL' }).click();
  assert.equal(await field(page, 'Conexión').locator('option:checked').textContent(), '127.0.0.1.planta');
  await field(page, 'SQL').fill('SELECT * FROM piezas WHERE linea = @linea');
  await field(page, 'Parámetros: tipo').selectOption('escritos aquí');
  await page.getByRole('button', { name: '+ Añadir' }).click();
  await field(page, 'Nombre, sin la @').fill('linea');
  await field(page, 'Tipo de SQL').fill('NVarChar(50)');
  await field(page, 'Valor').fill('payload.linea');
  await shot('mssql');
  await field(page, 'Es de salida').check();
  assert.equal(await field(page, 'Valor').count(), 0);
  await field(page, 'Es de salida').uncheck();
  await deploy(page);
  const find = (type) => saved().find((node) => node.type === type);
  assert.deepEqual(find('MSSQL-CN').credentials, { username: 'lector', password: 'secreta' });
  const { query, params, paramsOptType } = find('MSSQL');
  assert.deepEqual([query, paramsOptType], ['SELECT * FROM piezas WHERE linea = @linea', 'editor']);
  const options = { nullable: true, primary: false, identity: false, readOnly: false };
  assert.deepEqual(params, [{ output: false, name: 'linea', type: 'NVarChar(50)', valueType: 'msg', value: 'payload.linea', options }]);
  // Con la consulta en el mensaje, su cuadro no hace falta.
  await page.locator('.nodo', { hasText: 'MSSQL' }).click();
  await field(page, 'Consulta o nombre del procedimiento: tipo').selectOption('msg.');
  assert.equal(await field(page, 'SQL').count(), 0);
  assert.deepEqual(problems, []);
});

test('los enlaces se eligen de una lista con los de todas las pestañas', async () => {
  const other = { id: 't2', type: 'tab', label: 'Dos' };
  const { page, saved, problems, shot } = await open([TAB, other,
    at('i', 'inject', 160, 100, { props: [{ p: 'payload' }], payload: 'hola', payloadType: 'str' }),
    at('d', 'debug', 640, 240, { wires: [] }),
    at('destino', 'link in', 200, 100, { z: 't2', links: [], wires: [['vuelta']] }),
    at('vuelta', 'link out', 400, 100, { z: 't2', mode: 'return', links: [], wires: [] }),
  ]);
  const find = (name) => saved().find((node) => node.name === name);
  await fromPalette(page, 'link in', 400, 240);
  assert.equal(await field(page, 'Nombre').inputValue(), 'link in 1');
  // El que responde a una llamada no se puede enlazar.
  await page.getByText('Todavía no hay ningún link out').waitFor();
  await fromPalette(page, 'link out', 400, 100);
  await wire(page, 'i', 'link out 1');
  await wire(page, 'link in 1', 'd');
  await page.locator('.nodo', { hasText: 'link out 1' }).click();
  await field(page, 'destino').check();
  await field(page, 'link in 1').check();
  await shot('enlaces');
  await field(page, 'destino').uncheck();
  await deploy(page);
  const ids = { in: find('link in 1').id, out: find('link out 1').id };
  assert.deepEqual([find('link out 1').links, find('link in 1').links, find('destino').links], [[ids.in], [ids.out], []]);
  await nodeOf(page, 'i').locator('.boton').click();
  await page.locator('.mensajes > li').getByText('hola').waitFor();
  // Desde el otro extremo se ve igual, y al pasar a responder se quitan los dos.
  await page.locator('.nodo', { hasText: 'link in 1' }).click();
  assert.equal(await field(page, 'link out 1').isChecked(), true);
  await page.locator('.nodo', { hasText: 'link out 1' }).click();
  await field(page, 'Qué hace').selectOption('return');
  assert.equal(await field(page, 'link in 1').count(), 0);

  await fromPalette(page, 'link call', 400, 340);
  await field(page, 'Llama a').selectOption('Dos: destino');
  await wire(page, 'i', 'link call');
  await wire(page, 'link call', 'd');
  await page.getByRole('button', { name: 'Limpiar' }).click();
  await deploy(page);
  assert.deepEqual([find('link out 1').links, find('link in 1').links], [[], []]);
  const call = saved().find(({ type }) => type === 'link call');
  assert.deepEqual([call.links, call.linkType, call.timeout], [['destino'], 'static', '30']);
  await nodeOf(page, 'i').locator('.boton').click();
  await page.locator('.mensajes > li').getByText('hola').waitFor();
  assert.deepEqual(problems, []);
});

test('ficheros, un programa y complete, desde la paleta', async () => {
  const folder = mkdtempSync(join(tmpdir(), 'ferrored-ficheros-'));
  cleanup.push(() => rmSync(folder, { recursive: true, force: true }));
  const path = join(folder, 'datos.txt');
  const { page, saved, problems, shot } = await open([TAB, at('i', 'inject', 120, 60, { props: [{ p: 'payload' }], payload: 'uno', payloadType: 'str' }), at('d', 'debug', 760, 240, { wires: [] })], { viewport: { width: 1500, height: 900 } });
  await fromPalette(page, 'file', 540, 100);
  await field(page, 'Fichero').fill(path);
  await field(page, 'Qué hace').selectOption('true');
  await shot('file');
  await field(page, 'Nombre').fill('escribe');
  await fromPalette(page, 'complete', 300, 200);
  await field(page, 'escribe (file)').check();
  await shot('complete');
  await fromPalette(page, 'file in', 540, 200);
  await field(page, 'Fichero').fill(path);
  await page.getByText('Más opciones').click();
  await field(page, 'Codificación').selectOption('hex');
  await field(page, 'Envía').selectOption('lines');
  assert.equal(await field(page, 'Codificación').inputValue(), 'none');
  await field(page, 'Nombre').fill('lee');
  await fromPalette(page, 'exec', 540, 300);
  await page.getByText('con sus permisos').waitFor();
  await field(page, 'Orden').fill('echo leído');
  await field(page, 'Añadir detrás').fill('payload');
  await shot('exec');
  await wire(page, 'i', 'escribe');
  await wire(page, 'complete', 'lee');
  await wire(page, 'lee', 'echo leído');
  await wire(page, 'echo leído', 'd');
  await deploy(page);
  assert.deepEqual(saved().find(({ type }) => type === 'complete').scope, [saved().find(({ name }) => name === 'escribe').id]);
  await nodeOf(page, 'i').locator('.boton').click();
  await page.locator('.mensajes > li').getByText('leído uno').first().waitFor();
  assert.equal(readFileSync(path, 'utf8'), 'uno\n');
  assert.deepEqual(problems, []);
});

test('split, sort y join: partir, ordenar y volver a juntar', async () => {
  const { page, saved, problems, shot } = await open([TAB, at('i', 'inject', 160, 60, { props: [{ p: 'payload' }], payload: 'b;c;a', payloadType: 'str' }), at('d', 'debug', 700, 340, { wires: [] })]);
  await fromPalette(page, 'split', 400, 60);
  await field(page, 'Textos y bytes, por: tipo').selectOption('len');
  assert.equal(await field(page, 'Textos y bytes, por').inputValue(), '1');
  await shot('split');
  await field(page, 'Textos y bytes, por: tipo').selectOption('str');
  await field(page, 'Textos y bytes, por').fill(';');
  await fromPalette(page, 'sort', 400, 160);
  await field(page, 'Ordenar: tipo').selectOption('seq');
  await field(page, 'Según').fill('payload');
  await fromPalette(page, 'join', 400, 260);
  await field(page, 'Cómo').selectOption('custom');
  await field(page, 'De cada mensaje: tipo').selectOption('full');
  await field(page, 'El resultado es').selectOption('string');
  assert.equal(await field(page, 'De cada mensaje: tipo').inputValue(), 'msg');
  await field(page, 'Separados por').fill('-');
  await field(page, 'Enviar cuando haya').fill('3');
  await shot('join');
  await wire(page, 'i', 'split');
  await wire(page, 'split', 'sort');
  await wire(page, 'sort', 'join');
  await wire(page, 'join', 'd');
  await deploy(page);
  const join = saved().find(({ type }) => type === 'join');
  assert.deepEqual([join.mode, join.build, join.property, join.propertyType, join.joiner, join.count], ['custom', 'string', 'payload', 'msg', '-', '3']);
  await nodeOf(page, 'i').locator('.boton').click();
  await page.locator('.mensajes > li').getByText('a-b-c').waitFor();
  assert.deepEqual(problems, []);
});

test('trigger y la cola en memoria', async () => {
  const { page, saved, problems, shot } = await open([TAB, at('i', 'inject', 160, 60, { props: [{ p: 'payload' }], payload: 'uno', payloadType: 'str' }), at('d', 'debug', 700, 340, { wires: [] })]);
  await fromPalette(page, 'memqueue in', 400, 60);
  await page.getByRole('button', { name: '+ Nuevo' }).click();
  await field(page, 'Nombre').fill('piezas');
  await field(page, 'Mensajes, como mucho').fill('5');
  await fromPalette(page, 'memqueue out', 300, 200);
  await field(page, 'Cola').selectOption('piezas');
  await fromPalette(page, 'trigger', 500, 200);
  assert.equal(await field(page, 'Envía: tipo').first().inputValue(), 'str');
  await field(page, 'Envía: tipo').first().selectOption('pay');
  await field(page, 'Tiempo').fill('20');
  await field(page, 'Envía').last().fill('después');
  await field(page, 'Lo segundo sale').selectOption('2');
  await shot('trigger');
  await wire(page, 'i', 'memqueue in');
  await wire(page, 'memqueue out', 'trigger');
  await wire(page, 'trigger', 'd');
  await wire(page, 'trigger', 'd', 1);
  await deploy(page);
  const trigger = () => saved().find(({ type }) => type === 'trigger');
  assert.deepEqual([trigger().op1type, trigger().op2, trigger().op2type, trigger().duration, trigger().wires], ['pay', 'después', 'str', '20', [['d'], ['d']]]);
  await nodeOf(page, 'i').locator('.boton').click();
  await page.locator('.mensajes > li').getByText('uno').waitFor();
  await page.locator('.mensajes > li').getByText('después').waitFor();
  await page.locator('.nodo', { hasText: 'trigger' }).click();
  await field(page, 'Y después').selectOption('loop');
  assert.equal(await field(page, 'Lo segundo sale').count(), 0);
  await deploy(page);
  assert.equal(trigger().duration, '-20');
  assert.deepEqual(problems, []);
});

test('cronplus: con una salida por programación, los cables siguen a la suya', async () => {
  const { page, saved, problems, shot } = await open([TAB, at('d', 'debug', 700, 300, { wires: [] })]);
  await fromPalette(page, 'cronplus', 400, 160);
  await page.getByRole('button', { name: '+ Añadir' }).click();
  await field(page, 'Expresión cron').fill('* * * * * *');
  await field(page, 'Envía: tipo').selectOption('str');
  await field(page, 'Envía').fill('tic');
  await page.getByText('Más opciones').click();
  await field(page, 'Salidas').selectOption('fanOut');
  await shot('cronplus');
  await wire(page, 'cronplus', 'd');
  await page.locator('.nodo', { hasText: 'cronplus' }).click();
  await page.getByRole('button', { name: '+ Añadir' }).click();
  await page.getByRole('button', { name: 'Subir' }).last().click();
  await deploy(page);
  const node = saved().find(({ type }) => type === 'cronplus');
  assert.deepEqual([node.outputs, node.wires, node.options.map(({ name }) => name)], [4, [[], ['d'], [], []], ['schedule2', 'schedule1']]);
  await page.locator('.mensajes > li').getByText('tic').first().waitFor();
  assert.deepEqual(problems, []);
});

test('cada nodo se reconoce por su icono y su familia por el color, en claro y en oscuro', async () => {
  const subflow = [
    { id: 's1', type: 'subflow', name: 'Contar', color: '#DDAA99', icon: 'node-red/cog.svg', in: [{ x: 50, y: 30, wires: [{ id: 'k' }] }], out: [] },
    { id: 'k', type: 'debug', z: 's1', name: '', active: false, x: 200, y: 30, wires: [] },
  ];
  const { page, saved, problems, shot } = await open([TAB, ...subflow,
    at('i', 'inject', 260, 80, { icon: 'node-red/alert.svg', color: '#ff0000' }), at('m', 'mqtt in', 260, 140, { d: true }),
    at('s', 'subflow:s1', 260, 200), at('r', 'tipo-raro', 260, 260), at('c', 'comment', 260, 320)]);
  const drawn = (selector) => page.locator(selector).evaluateAll((all) => all.map((path) => path.getAttribute('d')));
  await nodeOf(page, 'i').waitFor();
  const palette = await drawn('#paleta .ficha path');
  assert.equal(palette.length, await page.locator('#paleta .ficha').count());
  assert.equal(new Set(palette).size, palette.length);
  const canvas = await drawn('.nodo > .dibujo');
  assert.equal(new Set(canvas).size, 5);
  // En la paleta, los subflujos van delante: el primer nodo es `inject`.
  assert.deepEqual([canvas[0], canvas[2]], [palette[1], palette[0]]);

  // Contraste (WCAG) del icono con su franja, de la franja con el lienzo y del texto con el nodo.
  const contrast = () => page.evaluate(() => {
    const context = Object.assign(document.createElement('canvas'), { width: 1, height: 1 }).getContext('2d', { willReadFrequently: true });
    const light = (color) => {
      context.fillStyle = color;
      context.fillRect(0, 0, 1, 1);
      const [r, g, b] = [...context.getImageData(0, 0, 1, 1).data].map((c) => (c / 255 <= 0.04045 ? c / 255 / 12.92 : ((c / 255 + 0.055) / 1.055) ** 2.4));
      return 0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05;
    };
    const ratio = (a, b) => { const [x, y] = [light(a), light(b)]; return Math.max(x, y) / Math.min(x, y); };
    const back = getComputedStyle(document.querySelector('#lienzo')).backgroundColor;
    return [...document.querySelectorAll('#paleta .ficha')].map((item) => {
      const icon = getComputedStyle(item.querySelector('svg'));
      const own = getComputedStyle(item);
      return { name: item.textContent, icon: ratio(icon.stroke, icon.backgroundColor), strip: ratio(icon.backgroundColor, back), text: ratio(own.color, own.backgroundColor) };
    });
  });
  for (const colorScheme of ['light', 'dark']) {
    await page.emulateMedia({ colorScheme });
    for (const { name, icon, strip, text } of await contrast()) {
      assert.ok(icon >= 4.5 && strip >= 3 && text >= 4.5, `${name} (${colorScheme}): ${[icon, strip, text].map((n) => n.toFixed(1))}`);
    }
    await shot(`iconos-${colorScheme}`);
  }

  // En el buscador del lienzo, también.
  await page.mouse.dblclick(700, 500);
  assert.equal(new Set(await drawn('.rapido .ficha path')).size, palette.length);
  await page.keyboard.press('Escape');

  // El icono y el color que traiga un nodo se quedan en el fichero.
  await nodeOf(page, 'i').click();
  await field(page, 'Nombre').fill('otro');
  await deploy(page);
  const node = saved().find(({ id }) => id === 'i');
  assert.deepEqual([node.name, node.icon, node.color], ['otro', 'node-red/alert.svg', '#ff0000']);
  const definition = saved().find(({ id }) => id === 's1');
  assert.deepEqual([definition.icon, definition.color], ['node-red/cog.svg', '#DDAA99']);
  assert.deepEqual(problems, []);
});

const groupOf = (page, name) => page.locator(`.grupo[aria-label="Grupo «${name}»"]`);

/** Un sitio del grupo sin nodos encima: junto a la esquina de abajo. */
async function corner(group) {
  const box = await group.locator('.cuerpo').boundingBox();
  return { x: box.x + 6, y: box.y + box.height - 6 };
}

test('agrupar, mover, meter, sacar y desagrupar; Node-RED lo encuentra coherente', async () => {
  const { page, saved, problems } = await open([TAB,
    at('a', 'inject', 200, 100, { wires: [['b']] }), at('b', 'json', 400, 100, { wires: [['c']] }),
    at('c', 'debug', 700, 100), at('d', 'comment', 500, 300)]);
  await nodeOf(page, 'a').click();
  await nodeOf(page, 'b').click({ modifiers: ['Shift'] });
  await page.keyboard.press('Control+Shift+g');
  await page.locator('#formulario h2', { hasText: 'Grupo' }).waitFor();
  await field(page, 'Nombre').fill('Entrada');
  const group = groupOf(page, 'Entrada');
  assert.equal(await group.getAttribute('class'), 'grupo elegido');

  // Arrastrarlo lleva los nodos y los cables; las flechas también.
  const from = await corner(group);
  const before = await middle(nodeOf(page, 'a').locator('.cuerpo'));
  await page.keyboard.press('Escape');
  await drag(page, from, { x: from.x + 40, y: from.y + 60 });
  const after = await middle(nodeOf(page, 'a').locator('.cuerpo'));
  assert.deepEqual([Math.round(after.x - before.x), Math.round(after.y - before.y)], [40, 60]);
  await page.locator('#lienzo').focus();
  await page.keyboard.press('ArrowRight');
  assert.equal(Math.round((await middle(nodeOf(page, 'b').locator('.cuerpo'))).x - after.x), 220);

  // Un nodo de dentro se mueve solo, y el grupo lo sigue.
  const width = (await group.locator('.cuerpo').boundingBox()).width;
  const b = await middle(nodeOf(page, 'b').locator('.cuerpo'));
  await drag(page, b, { x: b.x + 60, y: b.y });
  assert.equal(Math.round((await group.locator('.cuerpo').boundingBox()).width - width), 60);

  // Uno suelto entra al soltarlo dentro; mientras, el grupo lo dice.
  const d = await middle(nodeOf(page, 'd').locator('.cuerpo'));
  const inside = await corner(group);
  await page.mouse.move(d.x, d.y);
  await page.mouse.down();
  await page.mouse.move(inside.x + 120, inside.y - 10, { steps: 6 });
  assert.match(await group.getAttribute('class'), /destino/);
  await page.mouse.up();
  await page.locator('#formulario').getByRole('button', { name: 'Sacar del grupo' }).waitFor();
  // De la paleta, igual. Los dos se deshacen de un paso.
  const spot = await corner(group);
  await fromPalette(page, 'template', spot.x + 60, spot.y - 5);
  await page.locator('#formulario nav button', { hasText: '«Entrada»' }).waitFor();
  await page.keyboard.press('Control+z');
  assert.equal(await nodeOf(page, 'template').count(), 0);

  // `c` se mete por el formulario y se saca con el botón.
  await nodeOf(page, 'c').click();
  await page.getByLabel('Añadir a un grupo').selectOption({ label: 'Entrada' });
  await nodeOf(page, 'c').click();
  await page.getByRole('button', { name: 'Sacar del grupo' }).click();
  // De niveles distintos no se puede, y se dice.
  await nodeOf(page, 'a').click({ modifiers: ['Shift'] });
  await page.getByText('No se pueden agrupar: unos están en un grupo y otros no').waitFor();
  await page.keyboard.press('Control+Shift+g');
  await page.locator('#aviso', { hasText: 'No se puede agrupar' }).waitFor();

  await page.click('#desplegar');
  await page.getByText('Todo desplegado').waitFor();
  const nodes = saved();
  const written = nodes.find((node) => node.type === 'group');
  assert.deepEqual([...written.nodes].sort(), ['a', 'b', 'd']);
  assert.deepEqual(nodes.filter((node) => node.g === written.id).map((node) => node.id).sort(), ['a', 'b', 'd']);
  const box = await group.locator('.cuerpo').boundingBox();
  const canvas = await page.locator('#lienzo').boundingBox();
  assert.deepEqual([written.w, written.h], [Math.round(box.width) - 1, Math.round(box.height) - 1]);
  assert.ok(written.x > 0 && written.y > 0 && canvas.width > written.w);

  await page.locator('#lienzo').press('Escape');
  await page.mouse.click(...Object.values(await corner(group)));
  await page.keyboard.press('Control+Shift+u');
  assert.equal(await page.locator('.grupo').count(), 0);
  assert.equal(await page.locator('.nodo.elegido').count(), 3);
  assert.equal(await page.locator('.nodo').count(), 4);
  assert.deepEqual(problems, []);
});

test('grupos anidados: copiar, borrar y deshacer, con el de fuera por debajo', async () => {
  const { page } = await open([TAB,
    { id: 'dentro', type: 'group', z: 't1', g: 'fuera', name: 'Dentro', style: { label: true }, nodes: ['a'], x: 0, y: 0, w: 0, h: 0 },
    { id: 'fuera', type: 'group', z: 't1', name: 'Fuera', style: { label: true }, nodes: ['dentro', 'b'], x: 0, y: 0, w: 0, h: 0 },
    at('a', 'json', 200, 200, { g: 'dentro' }), at('b', 'junction', 400, 200, { g: 'fuera' })].map((n) => (n.z ? { ...n, z: TAB.id } : n)));
  const [inner, outer] = [groupOf(page, 'Dentro'), groupOf(page, 'Fuera')];
  const [small, big] = [await inner.locator('.cuerpo').boundingBox(), await outer.locator('.cuerpo').boundingBox()];
  assert.ok(big.x < small.x && big.y < small.y && big.x + big.width > small.x + small.width && big.y + big.height > small.y + small.height);
  assert.deepEqual(await page.locator('.grupo').evaluateAll((all) => all.map((el) => el.dataset.group)), ['fuera', 'dentro']);
  // Abrirlo no cambia nada.
  await page.getByText('Todo desplegado').waitFor();

  await page.mouse.click(big.x + 6, big.y + big.height - 6);
  await page.locator('#lienzo').focus();
  await page.keyboard.press('Control+c');
  await page.keyboard.press('Control+v');
  assert.equal(await page.locator('.grupo').count(), 4);
  assert.equal(await page.locator('.grupo.elegido').count(), 1);
  await page.keyboard.press('Delete');
  assert.equal(await page.locator('.grupo').count(), 2);
  await page.keyboard.press('Control+z');
  assert.equal(await page.locator('.nodo').count(), 4);
  await page.keyboard.press('Control+z');
  assert.equal(await page.locator('.nodo').count(), 2);
  // Con el teclado se llega a un grupo desde la pestaña.
  await page.locator('#lienzo').press('Escape');
  await page.getByRole('navigation', { name: 'Grupos de la pestaña' }).getByRole('button', { name: 'Dentro' }).press('Enter');
  assert.match(await inner.getAttribute('class'), /elegido/);
});

test('el estilo de un grupo se cambia, se respeta el importado y se lee en los dos temas', async () => {
  const { page, saved } = await open([TAB,
    { id: 'g1', type: 'group', z: TAB.id, name: 'Caja', nodes: ['a'], x: 0, y: 0, w: 0, h: 0, env: [{ name: 'X', value: '1', type: 'str' }], info: 'hola',
      style: { label: true, fill: '#ffffbf', 'fill-opacity': '0.5', stroke: 'none', 'label-position': 'se', color: '#777777', otro: 1 } },
    at('a', 'json', 300, 200, { g: 'g1' })]);
  const group = groupOf(page, 'Caja');
  const css = (selector, name) => group.locator(selector).evaluate((el, key) => getComputedStyle(el)[key], name);
  assert.deepEqual([await css('.cuerpo', 'fill'), await css('.cuerpo', 'stroke'), await css('.cuerpo', 'fillOpacity')], ['rgb(255, 255, 191)', 'none', '0.5']);
  assert.equal(await group.locator('text').getAttribute('text-anchor'), 'end');
  assert.equal(await css('text', 'fill'), 'rgb(119, 119, 119)');
  // En oscuro ese gris no se lee sobre el fondo.
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.waitForFunction(() => getComputedStyle(document.querySelector('.grupo text')).fill !== 'rgb(119, 119, 119)');

  await page.mouse.click(...Object.values(await corner(group)));
  await field(page, 'Borde').fill('#ff0000');
  await field(page, 'Fondo').fill('');
  await field(page, 'Opacidad del borde').fill('50');
  await field(page, 'Sitio del nombre').selectOption('n');
  assert.equal(await css('.cuerpo', 'stroke'), 'rgb(255, 0, 0)');
  // A medio escribir no se guarda nada raro.
  await field(page, 'Color del nombre').fill('url(http');
  await page.click('#desplegar');
  await page.getByText('Todo desplegado').waitFor();
  const written = saved().find((node) => node.id === 'g1');
  assert.deepEqual(written.style, { label: true, 'fill-opacity': '0.5', stroke: '#ff0000', 'stroke-opacity': 0.5, 'label-position': 'n', color: '#777777', otro: 1 });
  assert.deepEqual([written.env, written.info], [[{ name: 'X', value: '1', type: 'str' }], 'hola']);
  await field(page, 'Mostrar el nombre').uncheck();
  assert.equal(await group.locator('text').count(), 0);
  assert.equal(await page.getByLabel('Sitio del nombre').count(), 0);
});

test('en solo lectura los grupos se ven y se eligen, pero no se cambian', async () => {
  const users = [{ username: 'panel', password: HASH, permissions: 'read' }];
  const { page } = await open([TAB, { id: 'g1', type: 'group', z: TAB.id, name: 'Caja', style: { label: true }, nodes: ['a'], x: 0, y: 0, w: 0, h: 0 },
    at('a', 'json', 300, 200, { g: 'g1' })], { users });
  await page.getByLabel('Usuario').fill('panel');
  await page.getByLabel('Contraseña').fill('secreta');
  await page.keyboard.press('Enter');
  const group = groupOf(page, 'Caja');
  const from = await corner(group);
  await drag(page, from, { x: from.x + 100, y: from.y + 100 });
  assert.deepEqual(await corner(group), from);
  assert.ok(await field(page, 'Nombre').isDisabled());
  for (const key of ['Control+Shift+u', 'Control+Shift+g', 'Delete']) await page.keyboard.press(key);
  assert.equal(await page.locator('.grupo').count(), 1);
});

test('variables de la pestaña: se crean de cada tipo, un function las lee y la credencial no sale', async () => {
  const code = 'msg.payload = ["TEXTO", "N", "SI", "OBJ", "BYTES", "OTRA"].map((k) => env.get(k)); msg.payload[4] = msg.payload[4][1]; msg.payload = [msg.payload.join(), env.get("CLAVE").length].join(" "); return msg;';
  const { page, url, saved, problems } = await open([TAB,
    at('i', 'inject', 160, 100, { props: [], repeat: '', once: false, wires: [['f']] }),
    at('f', 'function', 340, 100, { func: code, outputs: 1, libs: [], initialize: '', finalize: '', wires: [['d']] }),
    at('d', 'debug', 560, 100, { complete: 'payload', targetType: 'msg', active: true, tosidebar: true, wires: [] })]);
  const answers = [];
  page.on('response', async (response) => { answers.push(await response.text().catch(() => '')); });
  const rows = page.locator('.variables .filas > li');
  const add = async (name, type, value) => {
    const count = await rows.count();
    await page.locator('.variables').getByRole('button', { name: '+ Añadir' }).click();
    const row = rows.nth(count);
    await row.getByLabel('Nombre').fill(name);
    await row.getByLabel('Valor: tipo').selectOption(type);
    if (type === 'bool') await row.getByLabel('Valor', { exact: true }).selectOption(value);
    else await row.getByLabel(type === 'cred' ? 'Valor de la credencial' : 'Valor', { exact: true }).fill(value);
    return row;
  };
  await add('TEXTO', 'str', 'hola');
  const number = await add('N', 'num', '2a');
  await number.getByText('No es un número').waitFor();
  await number.getByLabel('Valor', { exact: true }).fill('2.5');
  assert.ok(await number.locator('.problema').isHidden());
  await add('SI', 'bool', 'true');
  await add('OBJ', 'json', '{"a":1}');
  await add('BYTES', 'bin', '[1,2]');
  const other = await add('TEXTO', 'env', 'TEXTO');
  await other.getByText('Hay otra variable con este nombre').waitFor();
  await other.getByLabel('Nombre').fill('OTRA');
  const secret = await add('CLAVE', 'cred', 'secreta-1');
  assert.equal(await page.locator('.variables .problema:visible').count(), 0);
  assert.equal(await page.locator('.variables select').first().locator('option', { hasText: 'JSONata' }).count(), 0);
  await page.waitForTimeout(400);
  assert.ok(!(await page.evaluate(() => JSON.stringify(localStorage))).includes('secreta'));
  await deploy(page);
  assert.deepEqual(saved()[0].env, [
    { name: 'TEXTO', value: 'hola', type: 'str' }, { name: 'N', value: '2.5', type: 'num' }, { name: 'SI', value: 'true', type: 'bool' },
    { name: 'OBJ', value: '{"a":1}', type: 'json' }, { name: 'BYTES', value: '[1,2]', type: 'bin' }, { name: 'OTRA', value: 'TEXTO', type: 'env' },
    { name: 'CLAVE', type: 'cred' }]);
  assert.deepEqual(saved()[0].credentials, { CLAVE: 'secreta-1' });
  await nodeOf(page, 'i').locator('.boton').click();
  await page.locator('.mensajes li', { hasText: 'hola,2.5,true,[object Object],2,hola 9' }).waitFor();

  // Al volver se ve que está, no cuál es. Cambiarle el nombre no la arrastra, y lo dice.
  await page.waitForFunction(() => !localStorage.getItem('ferrored-borrador'));
  await page.goto(url);
  await secret.getByText('Guardado en ferrored').waitFor();
  assert.equal(await secret.getByLabel('Valor de la credencial').inputValue(), '');
  await secret.getByLabel('Nombre').fill('CLAVE_2');
  await secret.getByText('El que está guardado como «CLAVE»').waitFor();
  await deploy(page);
  assert.equal(saved()[0].credentials, undefined);
  await secret.getByLabel('Valor de la credencial').fill('secreta-2');
  await deploy(page);
  assert.deepEqual(saved()[0].credentials, { CLAVE_2: 'secreta-2' });
  await secret.getByRole('button', { name: 'Borrar lo guardado' }).click();
  await secret.getByText('Se borrará al desplegar').waitFor();
  await secret.getByRole('button', { name: 'No borrar' }).click();
  // Ordenar, quitar y deshacer.
  await rows.nth(1).getByRole('button', { name: 'Subir' }).click();
  assert.equal(await rows.first().getByLabel('Nombre').inputValue(), 'N');
  await secret.getByRole('button', { name: 'Quitar' }).click();
  assert.equal(await rows.count(), 6);
  await page.click('#deshacer');
  assert.equal(await rows.count(), 7);
  assert.ok(answers.length > 5);
  assert.ok(!answers.some((text) => text.includes('secreta-')));
  assert.deepEqual(problems, []);
});

test('una variable de tipo jsonata se conserva y se avisa; al pegar una pestaña, faltan sus credenciales', async () => {
  const { page } = await open([TAB, at('a', 'json', 200, 100)]);
  await nodeOf(page, 'a').waitFor();
  const env = [{ name: 'J', value: '$now()', type: 'jsonata' }, { name: 'K', type: 'cred' }];
  await page.evaluate((text) => navigator.clipboard.writeText(text), JSON.stringify([{ id: 'x', type: 'tab', label: 'Otra', env }]));
  await page.locator('#lienzo').focus();
  await page.keyboard.press('Control+v');
  await page.locator('#aviso', { hasText: 'Las credenciales no se copian: escribe las de «Otra»' }).waitFor();
  await page.getByRole('tab', { name: 'Otra' }).click();
  await page.locator('.variables').getByText('no puede ejecutarla').waitFor();
  await field(page, 'Nombre').first().fill('Otra más');
  await page.click('#desplegar');
  await page.locator('#aviso', { hasText: 'jsonata' }).waitFor();
});

const bar = (page) => page.getByRole('region', { name: 'Subflujo abierto' });
/** Suelta un subflujo de la paleta en un sitio del lienzo. */
const dropSubflow = fromPalette;

test('un subflujo desde cero: entrada, salidas y estado, usado dos veces y desplegado', async () => {
  const { page, saved, problems, shot } = await open([TAB,
    at('i', 'inject', 140, 100, { props: [{ p: 'payload' }], payload: '2', payloadType: 'num' }), at('d', 'debug', 760, 100, { complete: 'payload', targetType: 'msg', active: true, tosidebar: true, wires: [] })]);
  await nodeOf(page, 'i').waitFor();
  await page.locator('#paleta').getByRole('button', { name: '+ Subflujo nuevo' }).click();
  // Nace abierto, vacío y con el nombre listo para cambiarlo.
  await bar(page).getByText('Subflujo «Subflujo 1»').waitFor();
  assert.equal(await page.locator('.nodo').count(), 0);
  await page.keyboard.type('Doblar');
  await page.getByRole('tab', { name: 'Doblar', selected: true }).waitFor();

  await page.getByLabel(/^Tiene entrada/).check();
  await page.getByRole('button', { name: 'Añadir una salida' }).click();
  await page.getByRole('button', { name: 'Añadir una salida' }).click();
  await page.getByLabel(/^Tiene salida de estado/).check();
  assert.deepEqual(await page.locator('.nodo .etiqueta').allTextContents(), ['Entrada', 'Salida 1', 'Salida 2', 'Estado']);
  const box = await page.locator('#lienzo').boundingBox();
  await fromPalette(page, 'function', box.x + 340, box.y + 200);
  await page.locator('#formulario textarea').first().fill('node.status({ fill: "green", text: "voy" });\nreturn [{ payload: msg.payload * 2 }, null];');
  await field(page, 'Nombre').fill('doble');
  await wire(page, 'Entrada', 'doble');
  await wire(page, 'doble', 'Salida 1');
  // Directo de la entrada a una salida, y del puerto de una salida hacia atrás.
  await wire(page, 'Entrada', 'Salida 2');
  await drag(page, await middle(nodeOf(page, 'Estado').locator('.entrada')), await middle(nodeOf(page, 'doble').locator('.salida')));
  assert.equal(await page.locator('[data-wire]').count(), 4);
  await nodeOf(page, 'Estado').click();
  await page.getByRole('group', { name: 'Le llega de' }).getByLabel('doble (function)').uncheck();
  assert.equal(await page.locator('[data-wire]').count(), 3);
  await page.locator('#lienzo').focus();
  await page.keyboard.press('Control+z');
  await shot('subflujo-abierto');

  // Volver a la pestaña y usarlo dos veces: con el ratón y con el teclado.
  await bar(page).getByRole('button', { name: '‹ Volver a «Uno»' }).click();
  assert.ok(await bar(page).isHidden());
  await dropSubflow(page, 'Doblar', box.x + 350, box.y + 100);
  await field(page, 'Nombre').fill('uno');
  await page.locator('#paleta .ficha', { hasText: 'Doblar' }).press('Enter');
  await field(page, 'Nombre').fill('dos');
  const two = await middle(nodeOf(page, 'dos').locator('.cuerpo'));
  await drag(page, two, { x: box.x + 560, y: box.y + 200 });
  await wire(page, 'i', 'uno');
  await wire(page, 'uno', 'dos');
  await wire(page, 'dos', 'd');
  await wire(page, 'uno', 'd', 1);
  await deploy(page);
  await nodeOf(page, 'i').locator('.boton').click();
  await page.locator('.mensajes .valor', { hasText: /^8$/ }).waitFor();
  await page.locator('.mensajes .valor', { hasText: /^2$/ }).waitFor();
  const nodes = saved();
  const template = nodes.find((node) => node.type === 'subflow');
  const inner = nodes.find((node) => node.name === 'doble');
  assert.equal(inner.z, template.id);
  assert.deepEqual([template.in[0].wires, template.out.map((end) => end.wires), template.status.wires],
    [[{ id: inner.id }], [[{ id: inner.id, port: 0 }], [{ id: template.id, port: 0 }]], [{ id: inner.id, port: 0 }]]);
  const { x, y, z, wires, id, ...instance } = nodes.find((node) => node.name === 'uno');
  assert.deepEqual([instance, wires.length], [{ type: `subflow:${template.id}`, name: 'uno', env: [] }, 2]);
  assert.deepEqual(problems, []);
});

/** «Medir» con entrada, dos salidas y un `json` dentro; `uso` y `otro` lo usan. */
const MEASURE = [TAB, { id: 't2', type: 'tab', label: 'Dos', disabled: false, info: '' },
  { id: 's', type: 'subflow', name: 'Medir', info: 'Mide.', in: [{ x: 60, y: 120, wires: [{ id: 'j' }] }],
    out: [{ x: 500, y: 80, wires: [{ id: 'j', port: 0 }] }, { x: 500, y: 160, wires: [] }] },
  at('j', 'json', 260, 120, { z: 's' }),
  at('a', 'json', 140, 100, { wires: [['uso']] }), at('uso', 'subflow:s', 340, 100, { wires: [['b'], ['c']] }),
  at('b', 'debug', 600, 60, { wires: [] }), at('c', 'debug', 600, 160, { wires: [] }),
  at('otro', 'subflow:s', 240, 100, { z: 't2', wires: [[], []] })];

test('los cables de fuera siguen a su salida, y borrar el subflujo lo dice y se deshace', async () => {
  const { page, saved, problems } = await open(MEASURE);
  await nodeOf(page, 'uso').click();
  await page.getByRole('button', { name: 'Editar el subflujo', exact: true }).click();
  await bar(page).getByText('Lo usan 2 instancias: lo que cambies aquí cambia en todas.').waitFor();
  // Abrirlo no cambia nada.
  await page.getByText('Todo desplegado').waitFor();
  await page.getByRole('navigation', { name: 'Entrada y salidas' }).getByRole('button', { name: 'Salida 1' }).press('Enter');
  await page.locator('#lienzo').focus();
  await page.keyboard.press('Delete');
  assert.equal(await nodeOf(page, 'Salida 2').count(), 0);
  assert.equal(await page.locator('.nodo.elegido').count(), 0);
  await bar(page).getByRole('button', { name: /Volver/ }).click();
  const wires = () => page.locator('[data-wire]').evaluateAll((all) => all.map((wire) => wire.dataset.wire).sort());
  assert.deepEqual(await wires(), ['a/0/uso', 'uso/0/c']);
  await page.keyboard.press('Control+z');
  assert.deepEqual(await wires(), ['a/0/uso', 'uso/0/b', 'uso/1/c']);
  await page.getByText('Todo desplegado').waitFor();

  // Sin entrada no quedan cables que lleguen.
  await page.locator('#paleta').getByRole('button', { name: 'Editar el subflujo Medir' }).click();
  await page.getByLabel(/^Tiene entrada/).uncheck();
  await page.getByRole('tab', { name: 'Uno' }).click();
  assert.deepEqual(await wires(), ['uso/0/b', 'uso/1/c']);
  await page.keyboard.press('Control+z');

  await page.locator('#paleta').getByRole('button', { name: 'Editar el subflujo Medir' }).click();
  const remove = page.getByRole('button', { name: 'Borrar el subflujo' });
  await remove.click();
  await page.locator('dialog').getByText('También se borran sus 2 instancias').waitFor();
  await page.locator('dialog').getByRole('button', { name: 'Cancelar' }).click();
  await remove.click();
  await page.locator('dialog').getByRole('button', { name: 'Borrar' }).click();
  // Estaba abierto: se vuelve a la pestaña de la que se venía.
  await page.getByRole('tab', { name: 'Uno', selected: true }).waitFor();
  assert.equal(await nodeOf(page, 'uso').count(), 0);
  assert.equal(await page.locator('#paleta .ficha', { hasText: 'Medir' }).count(), 0);
  await page.keyboard.press('Control+z');
  await nodeOf(page, 'uso').waitFor();
  await page.getByText('Todo desplegado').waitFor();
  assert.deepEqual(saved(), MEASURE);
  assert.deepEqual(problems, []);
});

test('un subflujo no cabe dentro de sí mismo, y dentro todo se edita como en una pestaña', async () => {
  const { page, problems } = await open([...MEASURE, { id: 'o', type: 'subflow', name: 'Fuera', in: [], out: [] }, at('dentro', 'subflow:s', 300, 100, { z: 'o', wires: [[], []] })]);
  await nodeOf(page, 'uso').click();
  await page.keyboard.press('Control+c');
  await page.locator('#paleta').getByRole('button', { name: 'Editar el subflujo Medir' }).click();
  const own = page.locator('#paleta .ficha', { hasText: 'Medir' });
  assert.equal(await own.getAttribute('aria-disabled'), 'true');
  await own.press('Enter');
  await page.locator('#aviso.error', { hasText: 'un subflujo no puede estar dentro de sí mismo' }).waitFor();
  await page.locator('#paleta .ficha', { hasText: 'Fuera' }).press('Enter');
  await page.locator('#aviso.error', { hasText: '«Fuera» ya contiene a «Medir»' }).waitFor();
  await page.locator('#lienzo').focus();
  await page.keyboard.press('Control+v');
  await page.locator('#aviso.error', { hasText: 'No se puede pegar' }).waitFor();
  await page.getByText('Todo desplegado').waitFor();

  // Añadir, agrupar con la entrada no, copiar, pegar y mover un extremo.
  await page.locator('#lienzo').focus();
  await page.keyboard.press('Control+a');
  await page.getByText('la entrada y las salidas de un subflujo no van en grupos').waitFor();
  await page.keyboard.press('Control+c');
  await page.keyboard.press('Control+v');
  assert.equal(await page.locator('.nodo').count(), 5);
  await page.keyboard.press('Control+Shift+g');
  await page.locator('.grupo').waitFor();
  const from = await middle(nodeOf(page, 'Salida 2').locator('.cuerpo'));
  await drag(page, from, { x: from.x - 40, y: from.y + 40 });
  await page.getByText('3 cambios sin desplegar').waitFor();
  const line = await middle(page.locator('[data-wire^="s:in:0"] .zona'));
  await fromPalette(page, 'delay', line.x, line.y);
  assert.deepEqual(await page.locator('[data-wire^="s:in:0"]').count(), 1);
  assert.equal(await page.locator('[data-wire$="/j"]').getAttribute('data-wire').then((key) => key.startsWith('s:')), false);
  // Tirar de una salida hacia un hueco ofrece un nodo que la alimente.
  const port = await middle(nodeOf(page, 'Salida 2').locator('.entrada'));
  await drag(page, port, { x: port.x - 120, y: port.y + 80 });
  await page.getByLabel('Añadir nodo').fill('temp');
  await page.keyboard.press('Enter');
  await page.locator('[data-wire$="s:out:1"]').waitFor();
  // Si se crea, abre y deshace, se vuelve a donde se estaba.
  await page.locator('#paleta').getByRole('button', { name: '+ Subflujo nuevo' }).click();
  await bar(page).getByRole('button', { name: '‹ Volver a «Medir»' }).waitFor();
  await page.locator('#lienzo').focus();
  await page.keyboard.press('Control+z');
  await bar(page).getByText('Subflujo «Medir»').waitFor();
  assert.deepEqual(problems, []);
});

test('desde el aviso se abre el nodo de dentro que no deja desplegar, y la depuración filtra por subflujo', async () => {
  const { page, saved } = await open([...MEASURE.map((node) => (node.id === 'j' ? { ...node, property: 'a..b' } : node))]);
  await page.locator('#parado').getByRole('button', { name: 'Ver el nodo' }).waitFor();
  await nodeOf(page, 'uso').and(page.locator('.fallo')).waitFor();
  await page.locator('#parado').getByRole('button', { name: 'Abrir el del subflujo' }).click();
  await nodeOf(page, 'j').and(page.locator('.fallo')).waitFor();
  await field(page, 'Propiedad').fill('payload');
  await deploy(page);
  await field(page, 'Propiedad').fill('c..d');
  await page.click('#desplegar');
  await page.locator('#aviso.error').getByRole('button', { name: 'Abrir el del subflujo' }).click();
  await nodeOf(page, 'j').and(page.locator('.elegido')).waitFor();
  assert.equal(saved().find((node) => node.id === 'j').property, 'payload');
  await field(page, 'Propiedad').fill('payload');

  // Un inject de dentro no tiene botón: el de la plantilla no está en marcha.
  await page.locator('#lienzo').focus();
  await page.keyboard.press('Escape');
  await page.locator('#paleta .ficha', { hasText: 'inject' }).press('Enter');
  await field(page, 'Nombre').fill('pulso');
  await page.getByLabel('Enviar también al arrancar').check();
  assert.equal(await nodeOf(page, 'pulso').locator('.boton').count(), 0);
  await page.locator('#paleta .ficha', { hasText: 'debug' }).press('Enter');
  await field(page, 'Nombre').fill('dice');
  await wire(page, 'pulso', 'dice');
  await field(page, 'Nombre').waitFor();
  await page.getByLabel('Qué mensajes enseñar').selectOption('tab');
  await page.click('#desplegar');
  // Las dos instancias son del subflujo abierto; en su pestaña, cada una.
  const rows = page.locator('.mensajes > li:not(.nada):visible', { hasText: '› dice' });
  await rows.nth(1).waitFor();
  await page.getByRole('tab', { name: 'Uno' }).click();
  assert.equal(await rows.count(), 1);
  await rows.getByRole('button', { name: 'uso › dice' }).waitFor();
});

test('un subflujo roto no rompe el lienzo, y en solo lectura se abre pero no se cambia', async () => {
  const broken = [TAB, { id: 's', type: 'subflow', name: 'Roto', in: [{ x: 60, y: 60, wires: [{ id: 'nadie' }] }, { x: 60, y: 120, wires: [{ id: 'j' }] }], out: [{ x: 500, y: 60, wires: [{ id: 'j', port: 3 }] }] },
    at('j', 'json', 260, 120, { z: 's' }), at('u', 'subflow:s', 300, 100), at('huerfana', 'subflow:nadie', 300, 200, { wires: [['u'], []] })];
  const users = [{ username: 'panel', password: HASH, permissions: 'read' }, { username: 'ana', password: HASH, permissions: '*' }];
  const { page, saved, problems } = await open(broken, { users, viewport: { width: 400, height: 800 } });
  await page.getByLabel('Usuario').fill('panel');
  await page.getByLabel('Contraseña').fill('secreta');
  await page.keyboard.press('Enter');
  await nodeOf(page, 'huerfana').and(page.locator('.desconocido')).click();
  await page.getByText('El subflujo de esta instancia no está en el fichero.').waitFor();
  await nodeOf(page, 'u').click();
  await page.getByRole('button', { name: 'Ver el subflujo' }).click();
  await bar(page).getByText('Subflujo «Roto»').waitFor();
  assert.ok(await field(page, 'Nombre').isDisabled());
  assert.ok(await page.getByRole('button', { name: 'Borrar el subflujo' }).isDisabled());
  assert.equal(await page.locator('.nodo').count(), 4);
  await page.locator('#lienzo').focus();
  await page.keyboard.press('Control+a');
  await page.keyboard.press('Delete');
  assert.equal(await page.locator('.nodo').count(), 4);

  await page.click('#salir');
  await page.getByLabel('Usuario').fill('ana');
  await page.getByLabel('Contraseña').fill('secreta');
  await page.keyboard.press('Enter');
  // Sin paleta, en pantalla estrecha, se llega y se crean desde la pestaña.
  await page.getByRole('navigation', { name: 'Subflujos' }).getByRole('button', { name: 'Roto' }).click();
  await field(page, 'Nombre').fill('Cambiado');
  await deploy(page);
  assert.deepEqual(saved(), broken.map((node) => (node.id === 's' ? { ...node, name: 'Cambiado' } : node)));
  await bar(page).getByRole('button', { name: /Volver/ }).click();
  await page.locator('#formulario').getByRole('button', { name: '+ Subflujo nuevo' }).click();
  await bar(page).getByText('Subflujo «Subflujo 1»').waitFor();
  assert.deepEqual(problems.filter((problem) => !problem.includes('401')), []);
});

test('variables de un subflujo: se ponen en la plantilla y cada instancia da su valor', async () => {
  const code = 'msg.payload = [env.get("NR_SUBFLOW_NAME"), env.get("LIMITE") + 1, env.get("UNIDAD")].join(" "); return msg;';
  const { page, saved, problems, shot } = await open([TAB,
    { id: 's', type: 'subflow', name: 'Medir', in: [{ x: 60, y: 80, wires: [{ id: 'f' }] }], out: [{ x: 500, y: 80, wires: [{ id: 'f', port: 0 }] }],
      env: [{ name: 'UNIDAD', type: 'str', value: '%', ui: { label: { 'en-US': 'Unidad de medida' }, type: 'input', opts: { types: ['str'] } } }] },
    at('f', 'function', 260, 80, { z: 's', func: code, outputs: 1 }), { id: 'bro', type: 'mqtt-broker', name: 'Planta', broker: 'localhost', port: '1883' },
    at('i', 'inject', 140, 100, { props: [{ p: 'payload' }], payload: '1', payloadType: 'num', wires: [['uno', 'dos']] }),
    at('uno', 'subflow:s', 340, 60, { env: [{ name: 'DE_ANTES', type: 'str', value: 'x' }], wires: [['d']] }), at('dos', 'subflow:s', 340, 160, { wires: [['d']] }),
    at('d', 'debug', 600, 100, { complete: 'payload', targetType: 'msg', active: true, tosidebar: true, wires: [] })]);
  await page.locator('#paleta').getByRole('button', { name: 'Editar el subflujo Medir' }).click();
  const add = page.locator('.variables').getByRole('button', { name: '+ Añadir' });
  await add.click();
  const rows = page.locator('.variables .filas > li');
  await rows.nth(1).getByLabel('Nombre').fill('TOPE');
  await rows.nth(1).getByLabel('Valor: tipo').selectOption('num');
  await rows.nth(1).getByLabel('Valor', { exact: true }).fill('50');
  await add.click();
  await rows.nth(2).getByLabel('Nombre').fill('BROKER');
  // Credenciales y JSONata no se ofrecen; los nodos de configuración, sí.
  const types = await rows.nth(2).getByLabel('Valor: tipo').locator('option').allTextContents();
  assert.ok(types.includes('nodo mqtt-broker') && types.includes('fecha y hora') && !types.some((type) => /cred|JSONata/i.test(type)), types.join());
  await rows.nth(2).getByLabel('Valor: tipo').selectOption({ label: 'nodo mqtt-broker' });
  await rows.nth(2).getByLabel('Valor', { exact: true }).selectOption({ label: 'Planta' });
  await shot('subflujo-variables');

  await page.getByRole('tab', { name: 'Uno' }).click();
  await nodeOf(page, 'uno').click();
  const box = page.getByRole('group', { name: 'Variables de entorno' });
  await box.getByLabel('Unidad de medida', { exact: true }).fill('°C');
  await box.getByLabel('TOPE', { exact: true }).fill('80');
  assert.equal(await box.locator('.cambiada').count(), 2);
  await box.getByText('Ya no están en el subflujo').waitFor();
  await box.getByText('DE_ANTES = x').waitFor();
  await shot('subflujo-instancia');
  // Volver al de serie, con el botón o escribiéndolo, lo quita de la instancia.
  await box.getByLabel('TOPE', { exact: true }).fill('50');
  assert.equal(await box.locator('.cambiada').count(), 1);
  await box.getByLabel('TOPE', { exact: true }).fill('80');
  await box.getByRole('button', { name: 'Unidad de medida: volver al valor por defecto' }).click();
  assert.equal(await box.getByLabel('Unidad de medida', { exact: true }).inputValue(), '%');

  // Al cambiar el nombre, el valor de la instancia va detrás, aunque a medias coincida con otro.
  await page.getByRole('button', { name: 'Editar el subflujo', exact: true }).click();
  const name = rows.nth(1).getByLabel('Nombre');
  await name.fill('');
  await name.fill('UNIDAD');
  await rows.nth(1).getByText('Hay otra variable con este nombre.').waitFor();
  await name.fill('LIMITE');
  await deploy(page);
  await page.getByRole('tab', { name: 'Uno' }).click();
  await nodeOf(page, 'i').locator('.boton').click();
  for (const text of ['uno 81 %', 'dos 51 %']) await page.locator('.mensajes .valor', { hasText: text }).waitFor();
  const nodes = saved();
  assert.deepEqual(nodes.find(({ id }) => id === 's').env, [
    { name: 'UNIDAD', type: 'str', value: '%', ui: { label: { 'en-US': 'Unidad de medida' }, type: 'input', opts: { types: ['str'] } } },
    { name: 'LIMITE', value: '50', type: 'num' }, { name: 'BROKER', value: 'bro', type: 'mqtt-broker', ui: { type: 'conf-types' } }]);
  assert.deepEqual(nodes.find(({ id }) => id === 'uno').env, [{ name: 'DE_ANTES', type: 'str', value: 'x' }, { name: 'LIMITE', type: 'num', value: '80' }]);
  assert.equal(nodes.find(({ id }) => id === 'dos').env, undefined);
  assert.deepEqual(problems, []);
});

test('una credencial de un subflujo importado se conserva, no se ve y se avisa', async () => {
  const { page, problems } = await open([TAB,
    { id: 's', type: 'subflow', name: 'Medir', in: [], out: [], env: [{ name: 'CLAVE', type: 'cred' }, { name: 'CALCULO', type: 'jsonata', value: '$now()' }], credentials: { CLAVE: 'sesamo' } },
    at('uno', 'subflow:s', 340, 60, { env: [{ name: 'CLAVE', type: 'cred', value: 'abrete' }], wires: [] })]);
  await nodeOf(page, 'uno').click();
  await page.getByText('Credencial: ferrored la conserva, pero no puede usarla en un subflujo, y no deja desplegar.').waitFor();
  await field(page, 'Nombre').fill('otro');
  await page.waitForFunction(() => localStorage.getItem('ferrored-borrador')?.includes('otro'));
  await page.locator('#lienzo').focus();
  await page.keyboard.press('Control+c');
  const seen = await page.evaluate(async () => [document.body.innerHTML, localStorage.getItem('ferrored-borrador'), await navigator.clipboard.readText(), ...[...document.querySelectorAll('input, textarea')].map((input) => input.value)].join());
  assert.ok(!/sesamo|abrete/.test(seen));
  assert.ok(seen.includes('"CLAVE"'));
  await page.getByRole('button', { name: 'Editar el subflujo', exact: true }).click();
  await page.getByText('Expresión JSONata: ferrored la conserva').waitFor();
  assert.deepEqual(problems, []);
});

test('convertir en subflujo, usarlo con otro valor y llevarlo a otro ferrored', async () => {
  const flows = [TAB,
    at('i', 'inject', 140, 100, { props: [{ p: 'payload' }], payload: '5', payloadType: 'num', wires: [['suma']] }),
    at('suma', 'function', 340, 100, { func: 'msg.payload += Number(env.get("MAS") || 1); return msg;', outputs: 1, wires: [['doble']] }),
    at('doble', 'function', 540, 100, { func: 'msg.payload *= 2; return msg;', outputs: 1, wires: [['d']] }),
    at('d', 'debug', 760, 100, { complete: 'payload', targetType: 'msg', active: true, tosidebar: true, wires: [] })];
  const { page, saved, problems, shot } = await open(flows);
  await nodeOf(page, 'suma').click();
  await nodeOf(page, 'doble').click({ modifiers: ['Shift'] });
  const convert = page.getByRole('button', { name: 'Convertir en subflujo' });
  assert.equal(await page.locator('.nodo.elegido').count(), 2);
  await convert.press('Enter');
  await page.getByText('Convertido en un subflujo.').waitFor();
  assert.deepEqual(await page.locator('.nodo .etiqueta').allTextContents(), ['i', 'd', 'Subflujo 1']);
  assert.equal(await page.locator('[data-wire]').count(), 2);
  await page.locator('#lienzo').focus();
  await page.keyboard.press('Control+z');
  assert.equal(await page.locator('.nodo').count(), 4);
  await page.getByText('Todo desplegado').waitFor();
  await page.keyboard.press('Control+y');

  await page.getByRole('button', { name: 'Editar el subflujo Subflujo 1' }).click();
  assert.equal(await page.locator('[data-wire]').count(), 3);
  await shot('convertido');
  await field(page, 'Nombre').fill('Calcular');
  await page.locator('.variables').getByRole('button', { name: '+ Añadir' }).click();
  await page.locator('.variables .filas').getByLabel('Nombre').fill('MAS');
  await page.locator('.variables .filas').getByLabel('Valor', { exact: true }).fill('1');
  await bar(page).getByRole('button', { name: /Volver/ }).click();
  await nodeOf(page, 'Calcular').click();
  await page.keyboard.press('Control+c');
  await page.keyboard.press('Control+v');
  // Pegarlo no duplica el subflujo ni suelta sus nodos.
  assert.equal(await page.locator('.nodo').count(), 4);
  assert.equal(await page.locator('#paleta .ficha', { hasText: 'Calcular' }).count(), 1);
  await field(page, 'Nombre').fill('otro');
  await page.getByRole('group', { name: 'Variables de entorno' }).getByLabel('MAS', { exact: true }).fill('10');
  const from = await middle(nodeOf(page, 'otro').locator('.cuerpo'));
  await drag(page, from, { x: from.x, y: from.y + 120 });
  await wire(page, 'i', 'otro');
  await wire(page, 'otro', 'd');
  await deploy(page);
  await nodeOf(page, 'i').locator('.boton').click();
  for (const text of [/^12$/, /^30$/]) await page.locator('.mensajes .valor', { hasText: text }).waitFor();
  const template = saved().find((node) => node.type === 'subflow');
  assert.equal(saved().filter((node) => node.z === template.id).length, 2);

  await nodeOf(page, 'otro').click();
  await page.keyboard.press('Control+c');
  const text = await page.evaluate(() => navigator.clipboard.readText());
  const other = await open([TAB]);
  await other.page.locator('#lienzo').waitFor();
  await other.page.evaluate((copied) => navigator.clipboard.writeText(copied), text);
  await other.page.locator('#lienzo').focus();
  await other.page.locator('#paleta .ficha').first().waitFor();
  await other.page.keyboard.press('Control+v');
  await nodeOf(other.page, 'otro').waitFor();
  assert.equal(await other.page.locator('.nodo').count(), 1);
  await other.page.getByRole('button', { name: 'Editar el subflujo', exact: true }).click();
  assert.equal(await other.page.locator('[data-wire]').count(), 3);
  await deploy(other.page);
  assert.deepEqual([...problems, ...other.problems], []);
});

test('pegar un subflujo distinto del que ya hay no lo pisa, y convertir avisa de lo que se rompe', async () => {
  const { page } = await open([...MEASURE, at('mal', 'catch', 200, 240, { scope: ['a'], wires: [['b']] })]);
  await nodeOf(page, 'uso').click();
  await page.keyboard.press('Control+c');
  await page.locator('#paleta').getByRole('button', { name: 'Editar el subflujo Medir' }).click();
  await page.getByRole('button', { name: 'Añadir una salida' }).click();
  await page.getByRole('tab', { name: 'Uno' }).click();
  await page.locator('#lienzo').focus();
  await page.keyboard.press('Control+v');
  await page.locator('#aviso', { hasText: 'Ya había otro «Medir» distinto: no se ha tocado.' }).waitFor();
  assert.equal(await page.locator('#paleta .ficha', { hasText: 'Medir' }).count(), 2);
  await nodeOf(page, 'a').click();
  await page.getByRole('button', { name: 'Convertir en subflujo' }).click();
  await page.locator('#aviso', { hasText: 'revisa lo que ya no funciona igual: «mal», que escuchaba a nodos del otro lado' }).waitFor();
  await page.locator('#aviso').getByRole('button', { name: 'Deshacer' }).click();
  await nodeOf(page, 'a').waitFor();
  await nodeOf(page, 'a').click();
  await nodeOf(page, 'b').click({ modifiers: ['Shift'] });
  await nodeOf(page, 'c').click({ modifiers: ['Shift'] });
  await page.getByRole('button', { name: 'Convertir en subflujo' }).click();
  await page.locator('#aviso.error', { hasText: 'un subflujo solo tiene una entrada' }).waitFor();
});
