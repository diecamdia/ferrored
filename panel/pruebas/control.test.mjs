// `ui-control`, `ui-event` y `ui-link`: el flujo cambia de página y enseña,
// esconde o deshabilita cosas, en todas las pantallas o en una.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { base, httpInput, recorder, start, until } from './comun.mjs';

const place = { z: 'tab', topic: 'topic', topicType: 'msg', passthru: false };
const flow = (extra = []) => base([
  { id: 'page2', type: 'ui-page', name: 'Lotes', ui: 'base', path: '/lotes', order: 3 },
  { id: 'group2', type: 'ui-group', name: 'Cola', page: 'page2', width: 6, order: 1 },
  { id: 'group3', type: 'ui-group', name: 'Avanzado', page: 'page', width: 6, order: 2, visible: 'false' },
  { id: 'manual', type: 'ui-link', name: 'Manual', ui: 'base', path: '/manual', target: '_blank', order: 2 },
  { id: 'malo', type: 'ui-link', name: 'Malo', ui: 'base', path: 'javascript:alert(1)', order: 4 },
  { ...place, id: 'button', type: 'ui-button', group: 'group', order: 1, label: 'Marcha', payload: 'ya', payloadType: 'str', wires: [['count']] },
  { ...place, id: 'note', type: 'ui-text-input', group: 'group', order: 2, label: 'Nota', mode: 'text', sendOnBlur: false, sendOnEnter: true, wires: [['count']] },
  { ...place, id: 'mine', type: 'ui-button', group: 'group2', order: 1, label: 'Volver', payload: 'Bombas', payloadType: 'str', wires: [['control']] },
  { ...place, id: 'more', type: 'ui-button', group: 'group3', order: 1, label: 'Purgar', payload: 'purga', payloadType: 'str', wires: [['count']] },
  { id: 'control', type: 'ui-control', z: 'tab', ui: 'base', events: 'change', inputMode: 'payload', wires: [['seen']] },
  { id: 'seen', type: 'function', z: 'tab', func: 'if (msg.payload !== "change") return null; return { payload: `${msg.tab} ${msg.name}` };', outputs: 1, wires: [['count']] },
  { id: 'in', type: 'http in', z: 'tab', url: '/manda', method: 'get', wires: [['in-f']] },
  { id: 'in-f', type: 'function', z: 'tab', func: 'return [{ payload: JSON.parse(msg.payload.v) }, { ...msg, payload: "ok" }];', outputs: 2, wires: [['control'], ['in-r']] },
  { id: 'in-r', type: 'http response', z: 'tab', wires: [] },
  ...recorder(), ...extra,
]);
const steer = (server, payload) => server.put('/manda', JSON.stringify(payload));
const orders = (server, count) => until(async () => (await server.ask('/ordenes')).length >= count, `llegan ${count} mensajes`);

test('enseña, esconde y deshabilita en todas las pantallas', async () => {
  const server = await start(flow());
  const { page, problems, shot } = await server.open();
  const phone = await server.open('/dashboard', { viewport: { width: 390, height: 700 } });
  const purge = page.getByRole('button', { name: 'Purgar' });
  await page.getByRole('button', { name: 'Marcha' }).waitFor();
  assert.ok(await purge.isHidden());
  await steer(server, { groups: { show: ['Avanzado'], disable: ['Sala'] }, pages: { disable: ['Lotes'] } });
  await purge.waitFor();
  await until(() => page.getByRole('button', { name: 'Marcha' }).isDisabled(), 'el grupo se deshabilita');
  await purge.click();
  await phone.page.getByRole('button', { name: 'Purgar' }).click();
  await page.getByRole('button', { name: 'Páginas' }).click();
  const menu = page.getByRole('navigation');
  assert.deepEqual(await menu.getByRole('link').allTextContents(), ['Bombas', 'Manual', 'Lotes', 'Malo']);
  assert.equal(await menu.getByText('Lotes').getAttribute('aria-disabled'), 'true');
  // Un enlace que ejecutaría código no lleva a ningún sitio.
  assert.equal(await menu.getByText('Malo').getAttribute('href'), null);
  await shot('control');
  await steer(server, { pages: { hide: ['Lotes'] }, groups: { enable: ['Sala'] }, widgets: { hide: ['note'] } });
  await menu.getByText('Lotes').waitFor({ state: 'detached' });
  await page.getByLabel('Nota').waitFor({ state: 'hidden' });
  // Una pantalla nueva sale ya así.
  const other = await server.open();
  await other.page.getByRole('button', { name: 'Purgar' }).waitFor();
  assert.ok(await other.page.getByLabel('Nota').isHidden());
  await page.keyboard.press('Escape');
  assert.deepEqual([...problems, ...phone.problems, ...other.problems], []);
});

test('cambia de página sin perder lo que se escribe, y el flujo lo sabe', async () => {
  const server = await start(flow());
  const { page, problems, wire } = await server.open();
  const other = await server.open();
  await other.page.getByLabel('Nota').waitFor();
  await page.getByLabel('Nota').fill('a medias');
  await steer(server, { page: 'Lotes', query: { lote: '7' } });
  await page.waitForURL('**/dashboard/lotes?lote=7');
  await other.page.waitForURL('**/lotes?lote=7');
  // Quien pulsa aquí vuelve solo en su pantalla.
  await page.getByRole('button', { name: 'Volver' }).click();
  await page.waitForURL('**/dashboard/bombas');
  assert.equal(await page.getByLabel('Nota').inputValue(), 'a medias');
  await other.page.getByRole('button', { name: 'Volver' }).waitFor();
  // Volver a cargar no se lleva lo escrito.
  await steer(server, '');
  await page.waitForTimeout(400);
  assert.equal(await page.getByLabel('Nota').inputValue(), 'a medias');
  // La siguiente de la última es la primera.
  await steer(server, '+1');
  await other.page.waitForURL('**/dashboard/bombas');
  await page.waitForURL('**/dashboard/lotes');
  // Volver a cargar cuenta como abrirla otra vez.
  await orders(server, 9);
  const seen = await server.ask('/ordenes');
  assert.deepEqual(seen.toSorted(), [...Array(5).fill('0 Bombas'), ...Array(4).fill('2 Lotes')].toSorted());
  // Un corte no es abrir la página otra vez.
  wire.cut();
  await page.getByText(/Sin conexión con ferrored/).waitFor();
  wire.mend();
  await page.locator('#conexion').waitFor({ state: 'hidden' });
  await page.goBack();
  await orders(server, 10);
  assert.equal((await server.ask('/ordenes')).length, 10);
  assert.deepEqual([...problems, ...other.problems], []);
});

test('abre otras direcciones', async () => {
  const server = await start(flow([
    ...httpInput('/manual', []),
  ]));
  const { page, context, problems } = await server.open();
  await page.getByLabel('Nota').waitFor();
  const opened = context.waitForEvent('page');
  await steer(server, { url: '/manual', target: '_blank' });
  assert.match((await opened).url(), /manual|blank/);
  // Si el navegador no deja abrirla, queda el enlace.
  await page.evaluate(() => { window.open = () => null; });
  await steer(server, { url: '/manual', target: '_blank' });
  const notice = page.getByRole('region', { name: 'Página nueva' });
  await notice.getByRole('link').waitFor();
  await notice.getByRole('button', { name: 'Cerrar' }).click();
  await steer(server, { url: '/manual' });
  await page.waitForURL('**/manual');
  assert.deepEqual(problems, []);
});
