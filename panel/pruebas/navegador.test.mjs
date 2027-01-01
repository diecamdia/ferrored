// Los paneles, en un Chromium de verdad contra un ferrored de verdad.
//
//   cargo build --features panel
//   npm install --no-save playwright && npx playwright install chromium
//   node --test panel/pruebas/*.test.mjs
//
// Otro binario: variable FERRORED. Capturas con CAPTURAS=carpeta.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';

import { ROOT, USERS, base, httpInput, start } from './comun.mjs';

const text = (id, fields = {}) => ({
  id, type: 'ui-text', z: 'tab', group: 'group', order: 1, width: 0, height: 0, label: id,
  layout: 'row-spread', value: 'payload', valueType: 'msg', wires: [], ...fields,
});
const value = (page, label) => page.locator('.texto', { hasText: label }).locator('.valor');

test('los textos enseñan el último valor, sin interpretar HTML', async () => {
  const server = await start(base([text('presion', { label: 'Presión' }), ...httpInput('/dato', ['presion'])]));
  const { page, problems } = await server.open();
  const shown = value(page, 'Presión');
  await shown.getByText('sin datos todavía').waitFor();
  await server.put('/dato', '4.5');
  await shown.getByText('4.5', { exact: true }).waitFor();
  await server.put('/dato', '<img src=x onerror="document.title=1"><b>8</b>');
  await shown.getByText('<b>8</b>').waitFor();
  assert.equal(await page.locator('main img, main b').count(), 0);
  assert.equal(await page.title(), 'Bombas · Nave');
  assert.deepEqual(problems, []);
});

test('las páginas y los grupos se colocan como en Dashboard 2', async () => {
  const server = await start(base([
    text('a'), text('b', { order: 2, width: 3 }), text('c', { order: 3, width: 3 }),
    { id: 'g2', type: 'ui-group', name: 'Otro', page: 'page', width: 6, order: 2, showTitle: false },
    text('d', { group: 'g2' }),
    { id: 'tpl', type: 'ui-markdown', z: 'tab', group: 'g2', name: 'Mapa', order: 2, wires: [] },
    { id: 'page2', type: 'ui-page', name: 'Hornos', ui: 'base', path: '/hornos', layout: 'flex', theme: 'dark', order: 2 },
    { id: 'dark', type: 'ui-theme', name: 'Oscuro', colors: { surface: '#101214', primary: '#ffb454', bgPage: '#000000', groupBg: '#181b1e', groupOutline: '#444444' }, sizes: {} },
    { id: 'g3', type: 'ui-group', name: 'Horno', page: 'page2', width: 4, order: 1 },
    text('e', { group: 'g3' }),
    { id: 'page3', type: 'ui-page', name: 'Oculta', ui: 'base', path: '/oculta', layout: 'grid', theme: 'theme', order: 3, visible: false },
  ]));
  const { page, problems, shot } = await server.open();
  const box = (label) => page.locator('.widget', { hasText: label }).first().boundingBox();
  const [a, b, c] = [await box('a'), await box('b'), await box('c')];
  assert.ok(a.width > b.width * 1.9, 'b ocupa medio grupo');
  assert.equal(b.y, c.y);
  assert.ok(c.x > b.x);
  const groups = page.locator('.grupo');
  assert.equal((await groups.nth(0).boundingBox()).y, (await groups.nth(1).boundingBox()).y, 'dos grupos de 6 en 12 columnas');
  assert.equal(await page.locator('.grupo h2').allTextContents().then(String), 'Sala');
  await page.getByText('ferrored no tiene el nodo ui-markdown').waitFor();
  await shot('claro');

  // En un móvil, uno debajo de otro y sin desplazamiento horizontal.
  await page.setViewportSize({ width: 375, height: 700 });
  await page.waitForFunction(() => {
    const [first, second] = document.querySelectorAll('.grupo');
    return second.getBoundingClientRect().top >= first.getBoundingClientRect().bottom;
  });
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await shot('movil');

  await page.getByRole('button', { name: 'Páginas' }).click();
  assert.deepEqual(await page.locator('#paginas a').allTextContents(), ['Bombas', 'Hornos']);
  await page.getByRole('link', { name: 'Hornos' }).click();
  await page.getByRole('heading', { name: 'Horno', exact: true }).waitFor();
  assert.match(page.url(), /\/dashboard\/hornos$/);
  assert.equal(await page.evaluate(() => getComputedStyle(document.querySelector('.grupo')).color), 'rgb(255, 255, 255)');
  await shot('oscuro');
  await page.goBack();
  await page.getByRole('heading', { name: 'Sala' }).waitFor();
  await page.reload();
  await page.getByRole('heading', { name: 'Sala' }).waitFor();
  assert.deepEqual(problems, []);
});

test('avisa al perder la conexión y se recupera sola', async () => {
  const flows = base([text('presion'), ...httpInput('/dato', ['presion'])]);
  const server = await start(flows);
  const { page, wire, shot } = await server.open();
  await server.put('/dato', 'uno');
  await value(page, 'presion').getByText('uno').waitFor();
  const notice = page.locator('#conexion');
  assert.ok(await notice.isHidden());

  wire.cut();
  await notice.getByText(/Sin conexión con ferrored desde las/).waitFor();
  assert.equal(await value(page, 'presion').textContent(), 'uno');
  await shot('sin-conexion');
  await server.put('/dato', 'dos');
  wire.mend();
  await value(page, 'presion').getByText('dos').waitFor();
  assert.ok(await notice.isHidden());

  // Al reiniciar ferrored no hay valores: se dice, en vez de dejar los viejos.
  await server.restart([...flows, text('nueva', { order: 2 })]);
  await page.locator('.texto', { hasText: 'nueva' }).waitFor();
  assert.equal(await value(page, 'presion').textContent(), 'sin datos todavía');
});

test('con usuarios hay que entrar', async () => {
  const server = await start(base([text('presion'), ...httpInput('/dato', ['presion'])]), { users: USERS });
  await server.put('/dato', 'secreto');
  const { page, shot } = await server.open();
  await page.getByLabel('Usuario').fill('ana');
  await page.getByLabel('Contraseña').fill('mala');
  await page.getByRole('button', { name: 'Entrar' }).click();
  await page.getByText('usuario o contraseña incorrectos').waitFor();
  await shot('acceso');
  await page.getByLabel('Contraseña').fill('secreta');
  await page.keyboard.press('Enter');
  await value(page, 'presion').getByText('secreto').waitFor();
  await page.reload();
  await value(page, 'presion').getByText('secreto').waitFor();
  assert.equal(await page.locator('#usuario').textContent(), 'ana');
  await page.getByRole('button', { name: 'Salir' }).click();
  await page.getByLabel('Usuario').waitFor();
  assert.equal(await page.getByText('secreto').count(), 0);
});

test('el ejemplo se ve entero', async () => {
  const server = await start(JSON.parse(readFileSync(join(ROOT, 'examples/panel.json'), 'utf8')));
  const { page, problems, shot } = await server.open();
  await page.locator('.grupo').first().waitFor();
  const complete = () => page.waitForFunction(() => !document.querySelector('.sin-dato:not([hidden]), .aviso-widget'));
  await complete();
  await shot('ejemplo');
  await page.getByRole('button', { name: 'Páginas' }).click();
  await page.getByRole('link', { name: 'Lotes' }).click();
  await page.getByText('tomate en la línea 1, automático').waitFor();
  await complete();
  await shot('ejemplo-lotes');
  assert.deepEqual(problems, []);
});
