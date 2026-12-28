// Los mandos de los paneles: que lo que se pulsa llega, que lo que no llega se
// dice y que nada sale tarde.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { USERS, base, httpInput, start, until } from './comun.mjs';

const place = { z: 'tab', group: 'group', topic: 'topic', topicType: 'msg', wires: [['count']] };
const BUTTON = { ...place, id: 'button', type: 'ui-button', order: 1, label: 'Marcha', payload: 'marcha', payloadType: 'str', icon: 'play' };
const SWITCH = { ...place, id: 'switch', type: 'ui-switch', order: 2, label: 'Bomba', onvalue: 'true', onvalueType: 'bool', offvalue: 'false', offvalueType: 'bool' };
const SLIDER = { ...place, id: 'slider', type: 'ui-slider', order: 3, label: 'Consigna', min: 0, max: 100, step: 5, outs: 'end' };

/** Un panel con mandos; `GET /ordenes` devuelve todo lo que han mandado. */
const flows = (...nodes) => base([
  ...nodes,
  { id: 'count', type: 'function', z: 'tab', func: "flow.set('all', [...(flow.get('all') ?? []), msg.payload]); return msg;", outputs: 1, wires: [['last']] },
  { id: 'last', type: 'ui-text', z: 'tab', group: 'group', order: 9, label: 'Última', value: 'payload', valueType: 'msg' },
  { id: 'ask', type: 'http in', z: 'tab', url: '/ordenes', method: 'get', wires: [['ask-f']] },
  { id: 'ask-f', type: 'function', z: 'tab', func: "msg.payload = flow.get('all') ?? []; return msg;", outputs: 1, wires: [['ask-r']] },
  { id: 'ask-r', type: 'http response', z: 'tab', wires: [] },
  ...httpInput('/estado', ['switch', 'slider'].filter((id) => nodes.some((node) => node.id === id))),
]);

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

test('pulsar un botón cambia el valor en otra pantalla', async () => {
  const server = await start(flows(BUTTON));
  const one = await server.open();
  const other = await server.open();
  await other.page.locator('.valor', { hasText: 'sin datos' }).waitFor();
  await one.page.getByRole('button', { name: 'Marcha' }).click();
  await other.page.locator('.valor', { hasText: 'marcha' }).waitFor();
  await until(() => /alguien desde 127\.0\.0\.1 manda "marcha" en «ui-button:button»/.test(server.log()), 'la orden está en el registro');
  assert.deepEqual([...one.problems, ...other.problems], []);
});

test('tres clics sin red no mandan nada al volver', async () => {
  const server = await start(flows(BUTTON));
  const { page, wire, shot } = await server.open();
  const button = page.getByRole('button', { name: 'Marcha' });
  await button.click();
  await page.locator('.valor', { hasText: 'marcha' }).waitFor();

  // Un cable suelto: la página aún no lo sabe y deja pulsar.
  wire.freeze();
  for (let i = 0; i < 3; i++) await button.click();
  await page.getByText('La orden no se ha enviado').waitFor();
  await page.getByText(/Sin conexión con ferrored/).waitFor();
  assert.ok(await button.isDisabled());
  await shot('orden-fallida');
  wire.thaw();
  await page.locator('#conexion').waitFor({ state: 'hidden' });
  await until(() => button.isEnabled(), 'el botón vuelve');
  await pause(500);
  assert.deepEqual(await server.ask('/ordenes'), ['marcha']);

  // Con el corte a la vista, ni deja pulsar.
  wire.cut();
  await until(() => button.isDisabled(), 'el botón se bloquea');
  for (let i = 0; i < 3; i++) await button.click({ force: true });
  wire.mend();
  await until(() => button.isEnabled(), 'el botón vuelve');
  await button.click();
  await until(async () => (await server.ask('/ordenes')).length === 2, 'llega el clic nuevo');
});

test('el interruptor enseña lo que ferrored confirma', async () => {
  const server = await start(flows(SWITCH));
  const { page, wire, problems } = await server.open();
  const other = await server.open();
  const state = (screen) => screen.getByRole('switch', { name: 'Bomba' }).getAttribute('aria-checked');
  const lever = page.getByRole('switch', { name: 'Bomba' });
  assert.equal(await state(page), 'mixed', 'tras arrancar no se sabe cómo está');
  await lever.click();
  await until(async () => await state(other.page) === 'true', 'la otra pantalla lo ve');
  await lever.click();
  await until(async () => await state(other.page) === 'false', 'y también al apagar');
  assert.deepEqual(await server.ask('/ordenes'), [true, false]);

  // Una orden que no sale devuelve el interruptor a su sitio.
  wire.freeze();
  await lever.click();
  assert.equal(await state(page), 'true');
  await page.getByText('La orden no se ha enviado').waitFor();
  assert.equal(await state(page), 'false');
  assert.deepEqual(problems, []);
});

test('el deslizador manda al soltar, o mientras se mueve', async () => {
  const server = await start(flows(SLIDER, { ...SLIDER, id: 'live', label: 'Seguido', order: 4, outs: 'all', showTextField: true }));
  const { page, problems } = await server.open();
  const drag = async (name) => {
    const box = await page.getByRole('slider', { name }).boundingBox();
    const y = box.y + box.height / 2;
    await page.mouse.move(box.x + 12, y);
    await page.mouse.down();
    for (let i = 1; i <= 10; i++) {
      await page.mouse.move(box.x + 12 + (box.width - 24) * i / 10, y);
      await pause(30);
    }
    await page.mouse.up();
  };
  await drag('Consigna');
  await until(async () => (await server.ask('/ordenes')).length > 0, 'llega una orden');
  assert.deepEqual(await server.ask('/ordenes'), [100]);
  await drag('Seguido');
  await until(async () => (await server.ask('/ordenes')).length > 3, 'llegan varias');
  await until(async () => (await server.ask('/ordenes')).at(-1) === 100, 'la última es donde se ha soltado');
  const field = page.getByRole('spinbutton', { name: 'Seguido, valor' });
  await field.fill('35');
  await field.press('Enter');
  await until(async () => (await server.ask('/ordenes')).at(-1) === 35, 'también escribiendo');
  // Lo que llega a la entrada se ve.
  await server.put('/estado', '60');
  await page.locator('.deslizador .valor', { hasText: '60' }).waitFor();
  assert.deepEqual(problems, []);
});

test('quien solo puede mirar no puede mandar', async () => {
  const server = await start(flows(BUTTON, SWITCH, SLIDER), { users: USERS });
  const { page, shot } = await server.open();
  await page.getByLabel('Usuario').fill('luis');
  await page.getByLabel('Contraseña').fill('secreta');
  await page.keyboard.press('Enter');
  await page.getByText('luis (solo lectura)').waitFor();
  for (const role of ['switch', 'slider']) assert.ok(await page.getByRole(role).isDisabled());
  assert.ok(await page.getByRole('button', { name: 'Marcha' }).isDisabled());
  await shot('solo-lectura');
});
