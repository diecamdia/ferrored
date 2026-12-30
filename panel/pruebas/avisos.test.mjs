// Los avisos: salen, se cierran, contestan, y no molestan a quien escribe.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { USERS, base, recorder, start, until } from './comun.mjs';

const NOTICE = { id: 'notice', type: 'ui-notification', z: 'tab', ui: 'base', name: 'Alarma', position: 'top right', colorDefault: true, color: null, displayTime: '0', showCountdown: true, allowDismiss: true, dismissText: 'Cerrar', allowConfirm: false, confirmText: 'Enterado', showInput: false, inputType: 'text', inputLabel: '', raw: false, outputs: 1, wires: [['only']] };
const TEXT = { id: 'text', type: 'ui-text-input', z: 'tab', group: 'group', order: 1, label: 'Nota', mode: 'text', sendOnBlur: true, sendOnEnter: true, wires: [['who']] };
/** `GET /avisa?v=<json>` manda un mensaje entero; se apunta lo que contestan. */
const wiring = [
  TEXT,
  { id: 'who', type: 'function', z: 'tab', func: "return { payload: 'solo a ti', _client: msg._client, de: 'nota' };", outputs: 1, wires: [['notice']] },
  { id: 'in', type: 'http in', z: 'tab', url: '/avisa', method: 'get', wires: [['in-f']] },
  { id: 'in-f', type: 'function', z: 'tab', func: 'return [JSON.parse(msg.payload.v), { ...msg, payload: "ok" }];', outputs: 2, wires: [['notice'], ['in-r']] },
  { id: 'in-r', type: 'http response', z: 'tab', wires: [] },
  // Lo que entra también sale: se apunta solo lo que contestan las pantallas.
  { id: 'only', type: 'function', z: 'tab', func: 'return msg._client && msg.payload !== "solo a ti" ? { payload: [msg.payload, msg.de ?? null] } : null;', outputs: 1, wires: [['count']] },
  ...recorder(),
];
const flow = (fields = {}) => base([{ ...NOTICE, ...fields }, ...wiring]);
const tell = (server, msg) => server.put('/avisa', JSON.stringify(msg));
const answers = (server, count) => until(async () => (await server.ask('/ordenes')).length >= count, `llegan ${count} respuestas`);
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

test('un aviso sale en todas las pantallas y cada una contesta', async () => {
  const server = await start(flow({ allowConfirm: true, raw: true }));
  const { page, problems, shot } = await server.open();
  const other = await server.open('/dashboard', { viewport: { width: 390, height: 700 } });
  await page.getByLabel('Nota').waitFor();
  await other.page.getByLabel('Nota').waitFor();
  await tell(server, { payload: '<b>Nivel</b> alto', de: 'silo' });
  const notice = page.getByRole('region', { name: 'Alarma' });
  await notice.getByText('<b>Nivel</b> alto').waitFor();
  assert.equal(await notice.locator('b').count(), 0);
  // Otro mensaje solo cambia lo que dice.
  await tell(server, { payload: 'Nivel muy alto', de: 'silo' });
  await notice.getByText('Nivel muy alto').waitFor();
  assert.equal(await page.locator('.aviso').count(), 1);
  await shot('aviso');
  await other.shot('aviso-movil');
  await notice.getByRole('button', { name: 'Enterado' }).click();
  await notice.waitFor({ state: 'detached' });
  await other.page.getByRole('region', { name: 'Alarma' }).press('Escape');
  await answers(server, 2);
  // `show` lo abre con el último texto, y lo cierra.
  await tell(server, { show: true });
  await notice.getByText('Nivel muy alto').waitFor();
  // A una pantalla lenta le puede llegar solo lo último: la otra también lo ve.
  await other.page.getByRole('region', { name: 'Alarma' }).getByText('Nivel muy alto').waitFor();
  await tell(server, { show: false });
  await notice.waitFor({ state: 'detached' });
  await answers(server, 4);
  assert.deepEqual(await server.ask('/ordenes'), [['confirm_clicked', 'silo'], ['dismiss_clicked', 'silo'], ['input_msg', 'silo'], ['input_msg', 'silo']]);
  // A quien abre la página después no le sale.
  const late = await server.open();
  await late.page.getByLabel('Nota').waitFor();
  await pause(300);
  assert.equal(await late.page.locator('.aviso').count(), 0);
  assert.deepEqual([...problems, ...other.problems], []);
});

test('un mensaje que llega mientras se cierra el anterior no se pierde', async () => {
  const server = await start(flow({ allowConfirm: true }));
  const { page, problems } = await server.open();
  // Las confirmaciones de ferrored se quedan en el camino hasta que se sueltan.
  const held = [];
  await page.routeWebSocket('**/ws', (socket) => {
    const real = socket.connectToServer();
    real.onMessage((data) => { if (JSON.parse(data).done) held.push(() => socket.send(data)); else socket.send(data); });
  });
  await page.reload();
  await page.getByLabel('Nota').waitFor();
  const notice = page.getByRole('region', { name: 'Alarma' });
  await tell(server, { payload: 'Nivel alto', de: 'silo' });
  await notice.getByText('Nivel alto').waitFor();
  await notice.getByRole('button', { name: 'Enterado' }).click();
  await until(() => held.length === 1, 'ferrored confirma el cierre');
  await tell(server, { payload: 'Bomba parada', de: 'bomba' });
  await notice.getByText('Bomba parada').waitFor();
  held[0]();
  await pause(300);
  assert.equal(await notice.getByText('Bomba parada').count(), 1);
  // Y el nuevo se contesta como cualquier otro.
  await notice.getByRole('button', { name: 'Enterado' }).click();
  await until(() => held.length === 2, 'ferrored confirma el segundo cierre');
  held[1]();
  await notice.waitFor({ state: 'detached' });
  await answers(server, 2);
  assert.deepEqual(await server.ask('/ordenes'), [['confirm_clicked', 'silo'], ['confirm_clicked', 'bomba']]);
  assert.deepEqual(problems, []);
});

test('un aviso se cierra solo, y puede ir a una sola pantalla', async () => {
  const server = await start(flow({ displayTime: '0.6', allowDismiss: false }));
  const { page, problems } = await server.open();
  const other = await server.open();
  await other.page.getByLabel('Nota').waitFor();
  await page.getByLabel('Nota').fill('hola');
  await page.getByLabel('Nota').press('Enter');
  const notice = page.locator('.aviso');
  await notice.getByText('solo a ti').waitFor();
  assert.equal(await notice.getByRole('button').count(), 0);
  assert.equal(await other.page.locator('.aviso').count(), 0);
  await notice.waitFor({ state: 'detached' });
  await answers(server, 1);
  assert.deepEqual(await server.ask('/ordenes'), [['timeout', 'nota']]);
  assert.deepEqual(problems, []);
});

test('se contesta escribiendo, sin quitar el cursor a nadie', async () => {
  const server = await start(flow({ showInput: true, inputType: 'number', inputLabel: 'Kilos', allowConfirm: true, position: 'center center' }));
  const { page, wire, problems, shot } = await server.open();
  const note = page.getByLabel('Nota');
  await note.pressSequentially('a medias');
  await tell(server, { payload: '¿Cuántos kilos?' });
  const field = page.getByLabel('Kilos');
  await field.waitFor();
  assert.ok(await note.evaluate((e) => e === document.activeElement), 'el cursor sigue en la nota');
  await field.fill('12.5');
  await shot('aviso-campo');
  // Sin conexión no se puede contestar, y lo escrito no se pierde.
  wire.cut();
  await page.getByText(/Sin conexión con ferrored/).waitFor();
  assert.ok(await page.getByRole('button', { name: 'Enterado' }).isDisabled());
  wire.mend();
  await page.locator('#conexion').waitFor({ state: 'hidden' });
  assert.equal(await field.inputValue(), '12.5');
  await field.press('Enter');
  await page.locator('.aviso').waitFor({ state: 'detached' });
  await until(async () => (await server.ask('/ordenes')).some(([value]) => value === 12.5), 'llega el número');
  // Sin nada a medio escribir, el cursor va al campo.
  await page.getByRole('heading').first().click();
  await tell(server, { payload: 'otra vez' });
  await field.waitFor();
  await until(() => field.evaluate((e) => e === document.activeElement), 'el cursor va al campo');
  assert.deepEqual(problems, []);
});

test('quien solo mira lo cierra sin contestar, y un corte no lo pierde', async () => {
  const server = await start(flow({ allowConfirm: true, allowDismiss: false }), { users: USERS });
  const { page, wire, problems } = await server.open();
  await page.getByLabel('Usuario').fill('luis');
  await page.getByLabel('Contraseña').fill('secreta');
  await page.getByRole('button', { name: 'Entrar' }).click();
  await page.getByLabel('Nota').waitFor();
  wire.cut();
  await page.getByText(/Sin conexión con ferrored/).waitFor();
  await tell(server, { payload: 'mientras no estabas' });
  wire.mend();
  const notice = page.locator('.aviso');
  await notice.getByText('mientras no estabas').waitFor();
  assert.equal(await notice.getByRole('button', { name: 'Enterado' }).count(), 0);
  await notice.getByRole('button', { name: 'Cerrar' }).click();
  await notice.waitFor({ state: 'detached' });
  await pause(200);
  assert.deepEqual(await server.ask('/ordenes'), []);
  assert.deepEqual(problems, []);
});
