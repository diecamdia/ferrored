// `msg.ui_update`: los widgets cambian de aspecto y de límites en marcha, sin
// quitarle a nadie lo que tiene entre manos.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { base, recorder, start, until } from './comun.mjs';

const place = { z: 'tab', group: 'group', topic: 'topic', topicType: 'msg', passthru: false, wires: [['count']] };
const WIDGETS = [
  { ...place, id: 'button', type: 'ui-button', order: 1, label: 'Marcha', payload: 'ya', payloadType: 'str' },
  { ...place, id: 'slider', type: 'ui-slider', order: 2, label: 'Consigna', min: 0, max: 100, step: 1, outs: 'end', thumbLabel: true },
  { ...place, id: 'list', type: 'ui-dropdown', order: 3, label: 'Receta', options: ['Tomate', 'Ajo'] },
  { ...place, id: 'note', type: 'ui-text-input', order: 4, label: 'Nota', mode: 'text', sendOnBlur: false, sendOnEnter: true },
  { ...place, id: 'form', type: 'ui-form', order: 5, label: 'Lote', submit: 'Guardar', options: [{ label: 'Referencia', key: 'ref', type: 'text' }, { label: 'Clave', key: 'clave', type: 'password' }] },
  { id: 'gauge', type: 'ui-gauge', z: 'tab', group: 'group', order: 6, title: 'Presión', gtype: 'gauge-half', min: 0, max: 10, segments: [], wires: [[]] },
  { id: 'notice', type: 'ui-notification', z: 'tab', ui: 'base', name: 'Alarma', position: 'top right', displayTime: '0', allowDismiss: true, showInput: true, inputType: 'text', inputLabel: 'Motivo', wires: [[]] },
];
const IDS = WIDGETS.map(({ id }) => id);
/** `GET /cambia?v={"a": id, ...mensaje}`. */
const flow = () => base([
  ...WIDGETS, ...recorder(),
  { id: 'in', type: 'http in', z: 'tab', url: '/cambia', method: 'get', wires: [['in-f']] },
  { id: 'in-f', type: 'function', z: 'tab', outputs: 2, wires: [['in-s'], ['in-r']],
    func: 'const { a, ...own } = JSON.parse(msg.payload.v); return [{ ...own, a }, { ...msg, payload: "ok" }];' },
  { id: 'in-s', type: 'switch', z: 'tab', property: 'a', propertyType: 'msg', checkall: 'false', outputs: IDS.length,
    rules: IDS.map((id) => ({ t: 'eq', v: id, vt: 'str' })), wires: IDS.map((id) => [id]) },
  { id: 'in-r', type: 'http response', z: 'tab', wires: [] },
]);
const change = (server, a, msg) => server.put('/cambia', JSON.stringify({ a, ...msg }));
const orders = (server, count) => until(async () => (await server.ask('/ordenes')).length >= count, `llegan ${count} órdenes`);
const focused = (locator) => locator.evaluate((element) => element === document.activeElement);

test('cambian de aspecto en todas las pantallas, también en las nuevas', async () => {
  const server = await start(flow());
  const { page, problems, shot } = await server.open();
  const button = page.getByRole('button', { name: 'Marcha' });
  await button.focus();
  await button.press('Enter');
  await change(server, 'button', { ui_update: { label: 'Parar', buttonColor: '#b00020', icon: 'stop' } });
  const stop = page.getByRole('button', { name: 'Parar' });
  await stop.waitFor();
  assert.equal(await stop.evaluate((element) => getComputedStyle(element).backgroundColor), 'rgb(176, 0, 32)');
  // El teclado sigue en el mismo sitio.
  assert.ok(await focused(stop));
  await stop.press('Enter');
  await orders(server, 2);
  await change(server, 'gauge', { payload: 60, ui_update: { label: 'Caudal', units: 'l/min', max: 90 } });
  await page.getByText('Caudal').waitFor();
  await change(server, 'list', { payload: 'Cebolla', options: ['Cebolla', 'Pimiento'] });
  await page.getByRole('button', { name: /Receta Cebolla/ }).waitFor();
  await shot('cambios');
  const other = await server.open('/dashboard', { viewport: { width: 390, height: 800 } });
  await other.page.getByRole('button', { name: 'Parar' }).waitFor();
  await other.page.getByText('Caudal').waitFor();
  await other.page.getByRole('button', { name: /Receta/ }).click();
  await other.page.getByRole('option', { name: 'Pimiento' }).click();
  await orders(server, 3);
  assert.deepEqual(await server.ask('/ordenes'), ['ya', 'ya', 'Pimiento']);
  assert.deepEqual([...problems, ...other.problems], []);
});

test('lo que alguien tiene entre manos no se pierde', async () => {
  const server = await start(flow());
  const { page, problems } = await server.open();
  // A medio escribir, con el cursor en medio.
  const note = page.getByLabel('Nota');
  await note.pressSequentially('abcd');
  await note.press('ArrowLeft');
  await note.press('ArrowLeft');
  await change(server, 'note', { ui_update: { label: 'Aviso' } });
  const renamed = page.getByLabel('Aviso');
  await renamed.waitFor();
  await renamed.pressSequentially('X');
  assert.equal(await renamed.inputValue(), 'abXcd');
  await page.getByLabel('Referencia').fill('L-1');
  await page.getByLabel('Clave').fill('secreta');
  await change(server, 'form', { ui_update: { options: [{ label: 'Kilos', key: 'kilos', type: 'number' }, { label: 'Referencia', key: 'ref', type: 'text' }, { label: 'Clave', key: 'clave', type: 'text' }] } });
  await page.getByLabel('Kilos').waitFor();
  assert.equal(await page.getByLabel('Referencia').inputValue(), 'L-1');
  // La contraseña no acaba en un campo que se lee.
  assert.equal(await page.getByLabel('Clave').inputValue(), '');
  // Una lista abierta espera a cerrarse.
  await page.getByRole('button', { name: /Receta/ }).click();
  await change(server, 'list', { ui_update: { label: 'Fórmula' } });
  await page.waitForTimeout(400);
  await page.getByRole('option', { name: 'Ajo' }).click();
  await page.getByRole('button', { name: /Fórmula Ajo/ }).waitFor();
  // Y un deslizador, a que se suelte.
  const rail = page.getByLabel('Consigna');
  const { x, y, width, height } = await rail.boundingBox();
  await page.mouse.move(x + 10, y + height / 2);
  await page.mouse.down();
  await page.mouse.move(x + width / 2, y + height / 2);
  await change(server, 'slider', { ui_update: { label: 'Nivel' } });
  await page.waitForTimeout(400);
  await page.mouse.move(x + width - 1, y + height / 2);
  await page.mouse.up();
  await page.getByLabel('Nivel').waitFor();
  await orders(server, 2);
  assert.ok((await server.ask('/ordenes'))[1] > 95);
  assert.deepEqual(problems, []);
});

test('un aviso abierto también cambia', async () => {
  const server = await start(flow());
  const { page, problems } = await server.open();
  await page.getByLabel('Nota').waitFor();
  await change(server, 'notice', { payload: 'Nivel alto' });
  const notice = page.getByRole('region', { name: 'Alarma' });
  await notice.getByLabel('Motivo').fill('a medias');
  await change(server, 'notice', { ui_update: { dismissText: 'Dejarlo', position: 'bottom left', inputLabel: 'Causa' } });
  await notice.getByRole('button', { name: 'Dejarlo' }).waitFor();
  assert.equal(await notice.getByLabel('Causa').inputValue(), 'a medias');
  await page.locator('.avisos.bottom.left .aviso').waitFor();
  assert.equal(await page.locator('.aviso').count(), 1);
  await notice.getByRole('button', { name: 'Dejarlo' }).click();
  await notice.waitFor({ state: 'detached' });
  assert.deepEqual(problems, []);
});
