// El diseñador entero, en un Chromium de verdad contra un ferrored de verdad.
//
//   cargo build --features disenador
//   npm install --no-save playwright && npx playwright install chromium
//   node --test disenador/pruebas/navegador.test.mjs
//
// Otro binario: variable FERRORED. Capturas al fallar o con CAPTURAS=carpeta.

import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, afterEach, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const { chromium } = createRequire(import.meta.url)('playwright');

const ROOT = fileURLToPath(new URL('../../', import.meta.url));
const BINARY = process.env.FERRORED ?? join(ROOT, 'target/debug/ferrored');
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
async function open(flows = [], { users = null, viewport = { width: 1280, height: 800 } } = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'ferrored-'));
  const file = join(dir, 'flows.json');
  writeFileSync(file, JSON.stringify(flows));
  const args = ['--disenador', '--admin', '127.0.0.1:0'];
  if (users) {
    writeFileSync(join(dir, 'usuarios.json'), JSON.stringify({ type: 'credentials', users }));
    args.push('--admin-usuarios', join(dir, 'usuarios.json'));
  }
  const server = spawn(BINARY, [...args, file], { stdio: ['ignore', 'ignore', 'pipe'], env: { ...process.env, NO_COLOR: '1' } });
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
  await drag(page, await middle(page.locator('#paleta .ficha', { hasText: new RegExp(`^${type}$`) })), { x, y });
}

async function wire(page, from, to, port = 0) {
  await drag(page, await middle(nodeOf(page, from).locator('.salida').nth(port)), await middle(nodeOf(page, to).locator('.entrada')));
}

async function deploy(page) {
  await page.click('#desplegar');
  await page.locator('#cambios', { hasText: 'Todo desplegado' }).waitFor();
}

const TAB = { id: 't1', type: 'tab', label: 'Uno', disabled: false, info: '' };
const at = (id, type, x, y, extra = {}) => ({ id, type, z: 't1', name: id, x, y, wires: [[]], ...extra });

test('dibujar un flujo desde cero, y desplegarlo', async () => {
  const { page, saved, problems, shot } = await open();
  await fromPalette(page, 'inject', 300, 200);
  await fromPalette(page, 'function', 500, 200);
  await fromPalette(page, 'debug', 720, 200);
  await wire(page, 'inject', 'function');
  await wire(page, 'function', 'debug');
  await deploy(page);

  const flows = saved();
  const byType = (type) => flows.find((node) => node.type === type);
  assert.deepEqual(byType('inject').wires, [[byType('function').id]]);
  assert.deepEqual(byType('function').wires, [[byType('debug').id]]);
  assert.equal(byType('inject').z, byType('tab').id);

  await shot('flujo');
  assert.deepEqual(problems, []);
});

test('abrir y volver a desplegar no cambia lo que no se toca', async () => {
  const flows = JSON.parse(readFileSync(join(ROOT, 'examples/mqtt.json'), 'utf8')).map((node) => ({ ...node, raro: { a: [1] } }));
  const { page, saved } = await open(flows);
  await page.locator('.nodo').first().click();
  await page.keyboard.press('ArrowRight');
  await deploy(page);
  const after = saved();
  const changed = after.filter((node, i) => JSON.stringify(node) !== JSON.stringify(flows[i]));
  assert.equal(after.length, flows.length);
  assert.equal(changed.length, 1);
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
  const { page, saved, shot } = await open([TAB, at('a', 'json', 200, 100, { property: 'payload' }), { id: 't2', type: 'tab', label: 'Dos' }]);
  await nodeOf(page, 'a').waitFor();
  // Un nodo pegado con una propiedad que ferrored no admite.
  const bad = [at('malo', 'json', 200, 200, { property: 'a..b' })];
  await page.evaluate((text) => navigator.clipboard.writeText(text), JSON.stringify(bad));
  await page.keyboard.press('Control+v');
  await page.getByRole('tab', { name: 'Dos' }).click();
  await page.click('#desplegar');
  await page.locator('#aviso.error').waitFor();
  await page.locator('.nodo.fallo').waitFor();
  await nodeOf(page, 'malo').waitFor();
  await shot('error');
  assert.equal(saved().length, 3);
});

test('el borrador sobrevive a recargar la página y se puede descartar', async () => {
  const { page } = await open([TAB, at('a', 'json', 200, 100)]);
  await nodeOf(page, 'a').click();
  await page.keyboard.press('ArrowDown');
  await page.waitForFunction(() => localStorage.getItem('ferrored-borrador'));
  await page.reload();
  await page.locator('#cambios', { hasText: '1 cambio' }).waitFor();
  await page.getByRole('button', { name: 'Descartarlo' }).click();
  await page.locator('#cambios', { hasText: 'Todo desplegado' }).waitFor();
});

test('si otro despliega antes, se elige entre recargar y sobrescribir', async () => {
  const { page, context, url, saved } = await open([TAB, at('a', 'json', 200, 100)]);
  const other = await context.newPage();
  await other.goto(url);
  await nodeOf(page, 'a').click();
  await page.keyboard.press('ArrowDown');
  await nodeOf(other, 'a').click();
  await other.keyboard.press('ArrowRight');
  await deploy(other);
  await page.click('#desplegar');
  await page.getByRole('button', { name: 'Sobrescribir' }).click();
  await page.locator('#cambios', { hasText: 'Todo desplegado' }).waitFor();
  const { x, y } = saved().find((node) => node.id === 'a');
  assert.deepEqual([x, y], [200, 120]);
  // La otra página, sin cambios, se pone al día sola.
  await other.locator('.nodo[transform="translate(200 120)"]').waitFor();
});

test('con usuarios pide la contraseña y quien solo lee no puede cambiar nada', async () => {
  const users = [{ username: 'ana', password: HASH, permissions: '*' }, { username: 'panel', password: HASH, permissions: 'read' }];
  const { page } = await open([TAB, at('a', 'json', 200, 100)], { users });
  await page.getByLabel('Usuario').fill('panel');
  await page.getByLabel('Contraseña').fill('mal');
  await page.keyboard.press('Enter');
  await page.getByText('usuario o contraseña incorrectos').waitFor();
  await page.getByLabel('Contraseña').fill('secreta');
  await page.keyboard.press('Enter');
  await nodeOf(page, 'a').click();
  assert.ok(await page.locator('#desplegar').isHidden());
  await page.keyboard.press('Delete');
  assert.equal(await page.locator('.nodo').count(), 1);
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
