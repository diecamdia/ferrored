// Las páginas con pestañas, los grupos que se abren en una ventana y los botones
// que abren unas y otras.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { base, httpInput, recorder, start, until, USERS } from './comun.mjs';

const place = { z: 'tab', topic: 'topic', topicType: 'msg', passthru: false };
const group = (id, name, order, rest = {}) => ({ id, type: 'ui-group', name, page: 'page', width: 6, order, showTitle: true, ...rest });
const button = (id, inside, label, payloadType, payload, wires = ['count']) => ({ ...place, id, type: 'ui-button', group: inside, order: 1, label, payload, payloadType, wires: [wires] });
const TABS = { id: 'page', type: 'ui-page', name: 'Bombas', ui: 'base', path: '/bombas', layout: 'tabs', theme: 'theme', order: 1,
  tabs: [{ id: 't1', name: 'Estado' }, { id: 't2', name: 'Ajustes' }, { id: 't3', name: 'Vacía' }], untabbedGroups: 'tabs' };
const steerer = [
  { id: 'control', type: 'ui-control', z: 'tab', ui: 'base', events: 'change', inputMode: 'payload', wires: [['seen']] },
  { id: 'seen', type: 'function', z: 'tab', func: 'if (msg.payload === "input") return null; return { payload: [msg.payload, msg.tab, msg.id, msg.name, msg.page].filter((x) => x !== undefined).join(" ") };', outputs: 1, wires: [['count']] },
  { id: 'in', type: 'http in', z: 'tab', url: '/manda', method: 'get', wires: [['in-f']] },
  { id: 'in-f', type: 'function', z: 'tab', func: 'return [{ payload: JSON.parse(msg.payload.v) }, { ...msg, payload: "ok" }];', outputs: 2, wires: [['control'], ['in-r']] },
  { id: 'in-r', type: 'http response', z: 'tab', wires: [] },
];
const steer = (server, payload) => server.put('/manda', JSON.stringify(payload));
const lastOrders = async (server, wanted) => {
  let seen;
  await until(async () => { seen = await server.ask('/ordenes'); return seen.length >= wanted.length; }, `llegan ${wanted.length} mensajes`).catch(() => {});
  assert.deepEqual(seen, wanted);
};

test('pestañas: se eligen, se esconden y el flujo sabe cuál se ve', async () => {
  const server = await start(base([TABS,
    { ...group('group', 'Sala', 1), tab: 't1' }, group('g2', 'Bajo', 2, { tab: 't1' }), group('g3', 'Límites', 3, { tab: 't2' }), group('g4', 'Suelto', 4),
    button('b1', 'group', 'Uno', 'str', 'uno'), button('b2', 'g2', 'Dos', 'str', 'dos'), button('b4', 'g4', 'Cuatro', 'str', 'cuatro'),
    { ...place, id: 'note', type: 'ui-text-input', group: 'g3', order: 1, label: 'Nota', mode: 'text', sendOnEnter: true, wires: [['count']] },
    ...steerer, ...recorder()]));
  const { page, problems, shot, wire } = await server.open();
  const tab = (name) => page.getByRole('tab', { name });
  await tab('Estado').waitFor();
  await lastOrders(server, ['change 0 Bombas', 'tab 0 t1 Estado Bombas']);
  assert.deepEqual(await page.getByRole('tab').allTextContents(), ['Estado', 'Ajustes', 'Suelto']);
  await page.getByRole('heading', { name: 'Bajo' }).waitFor();
  assert.ok(await page.getByLabel('Nota').isHidden());
  await shot('pestanas');
  await tab('Estado').press('ArrowRight');
  assert.equal(await tab('Ajustes').getAttribute('aria-selected'), 'true');
  assert.ok(await tab('Ajustes').evaluate((element) => element === document.activeElement));
  // Con un grupo solo, su nombre sobra.
  assert.ok(await page.getByRole('heading', { name: 'Límites' }).isHidden());
  await page.getByLabel('Nota').fill('a medias');
  // Cada pantalla cuenta como mucho una cada 100 ms: hay que esperar a cada una.
  const seen = ['change 0 Bombas', 'tab 0 t1 Estado Bombas', 'tab 1 t2 Ajustes Bombas'];
  await lastOrders(server, seen);
  await tab('Suelto').click();
  await lastOrders(server, [...seen, 'tab 2 g4 Suelto Bombas']);
  await page.getByRole('button', { name: 'Cuatro' }).click();
  await lastOrders(server, ['change 0 Bombas', 'tab 0 t1 Estado Bombas', 'tab 1 t2 Ajustes Bombas', 'tab 2 g4 Suelto Bombas', 'cuatro']);
  // Un corte no cambia de pestaña ni cuenta como ir a ella.
  await tab('Ajustes').click();
  await until(async () => (await server.ask('/ordenes')).length === 6, 'el flujo sabe que ha vuelto');
  wire.cut();
  await page.getByText(/Sin conexión con ferrored/).waitFor();
  wire.mend();
  await page.locator('#conexion').waitFor({ state: 'hidden' });
  assert.equal(await page.getByLabel('Nota').inputValue(), 'a medias');
  assert.equal(await tab('Ajustes').getAttribute('aria-selected'), 'true');
  // Al esconder la que se ve, pasa a la primera; también sale así al abrirla.
  await steer(server, { pageTabs: { hide: ['Bombas:Ajustes'] } });
  await tab('Ajustes').waitFor({ state: 'detached' });
  assert.equal(await tab('Estado').getAttribute('aria-selected'), 'true');
  await lastOrders(server, ['change 0 Bombas', 'tab 0 t1 Estado Bombas', 'tab 1 t2 Ajustes Bombas', 'tab 2 g4 Suelto Bombas', 'cuatro',
    'tab 1 t2 Ajustes Bombas', 'tab 0 t1 Estado Bombas']);
  const other = await server.open('/dashboard', { viewport: { width: 390, height: 700 } });
  await other.page.getByRole('tab', { name: 'Suelto' }).waitFor();
  assert.equal(await other.page.getByRole('tab').count(), 2);
  await steer(server, { pageTabs: { show: [{ tab: 't2' }] }, groups: { hide: ['Bajo', 'Sala'] } });
  await tab('Ajustes').waitFor();
  // Una pestaña sin nada que enseñar no sale.
  await tab('Estado').waitFor({ state: 'detached' });
  assert.equal(await page.getByLabel('Nota').inputValue(), 'a medias');
  assert.deepEqual([...problems, ...other.problems], []);
});

test('los grupos sin pestaña pueden ir encima', async () => {
  const server = await start(base([{ ...TABS, untabbedGroups: 'above' },
    group('group', 'Sala', 1, { tab: 't1' }), group('g4', 'Suelto', 4),
    button('b1', 'group', 'Uno', 'str', 'uno'), button('b4', 'g4', 'Cuatro', 'str', 'cuatro'), ...recorder()]));
  const { page, problems } = await server.open();
  await page.getByRole('button', { name: 'Cuatro' }).waitFor();
  assert.deepEqual(await page.getByRole('tab').allTextContents(), ['Estado']);
  const top = async (name) => (await page.getByRole('button', { name }).boundingBox()).y;
  assert.ok(await top('Cuatro') < await top('Uno'));
  assert.deepEqual(problems, []);
});

const WINDOWS = [
  { id: 'page2', type: 'ui-page', name: 'Lotes', ui: 'base', path: '/lotes', order: 2, theme: 'theme' },
  { id: 'g2', type: 'ui-group', name: 'Cola', page: 'page2', width: 6, order: 1 },
  group('limits', 'Límites', 2, { groupType: 'dialog' }), group('sure', '¿Seguro?', 3, { groupType: 'dialog', width: 4, visible: 'false' }),
  button('open', 'group', 'Cambiar límites', 'popup', 'limits'),
  { ...place, id: 'note', type: 'ui-text-input', group: 'limits', order: 1, label: 'Máximo', mode: 'text', sendOnEnter: true, wires: [['count']] },
  { ...button('wipe', 'limits', 'Borrar todo', 'modal', 'sure'), order: 2 },
  button('yes', 'sure', 'Sí, borrar', 'str', 'borrado'),
  button('go', 'g2', 'Volver', 'navigate', '_back'), { ...button('far', 'g2', 'Límites de aquí', 'popup', 'limits'), order: 2 },
  { ...button('next', 'group', 'Siguiente', 'navigate', '_next'), order: 2 },
  ...steerer, ...recorder(),
];

test('las ventanas se abren y se cierran con un botón y con el teclado', async () => {
  const server = await start(base(WINDOWS));
  const { page, problems, shot } = await server.open();
  const limits = page.getByRole('dialog', { name: 'Límites' });
  const sure = page.getByRole('dialog', { name: '¿Seguro?' });
  const open = page.getByRole('button', { name: 'Cambiar límites' });
  await open.click();
  await limits.waitFor();
  // Con el teclado no se llega a lo que hay detrás.
  await page.keyboard.press('Tab');
  await page.keyboard.press('Tab');
  assert.ok(await page.getByLabel('Máximo').evaluate((element) => element === document.activeElement));
  await page.keyboard.type('90');
  // Escape deja primero lo que se está escribiendo; luego cierra.
  await page.keyboard.press('Escape');
  assert.equal(await page.getByLabel('Máximo').inputValue(), '');
  await page.keyboard.press('Escape');
  await limits.waitFor({ state: 'hidden' });
  assert.ok(await open.evaluate((element) => element === document.activeElement));
  // Al pulsar fuera se cierra, salvo que sea `modal`.
  await open.click();
  await page.getByLabel('Máximo').fill('80');
  await page.getByRole('button', { name: 'Borrar todo' }).click();
  await sure.waitFor();
  await shot('ventana');
  await page.mouse.click(5, 5);
  assert.ok(await sure.isVisible());
  await sure.getByRole('button', { name: 'Sí, borrar' }).click();
  await sure.getByRole('button', { name: 'Cerrar' }).click();
  await sure.waitFor({ state: 'hidden' });
  await page.mouse.click(5, 5);
  await limits.waitFor({ state: 'hidden' });
  await open.click();
  // Cerrarla no se lleva lo que estaba a medio escribir.
  assert.equal(await page.getByLabel('Máximo').inputValue(), '80');
  await lastOrders(server, ['change 0 Bombas', 'Límites', 'Límites', '¿Seguro?', 'borrado', 'Límites']);
  assert.deepEqual(problems, []);
});

test('los botones van a otra página, y el flujo abre y cierra ventanas', async () => {
  const server = await start(base(WINDOWS), { users: USERS });
  const enter = async (name) => {
    const screen = await server.open();
    await screen.page.getByLabel('Usuario').fill(name);
    await screen.page.getByLabel('Contraseña').fill('secreta');
    await screen.page.getByRole('button', { name: 'Entrar' }).click();
    await screen.page.getByRole('button', { name: 'Siguiente' }).waitFor();
    return screen;
  };
  const { page, problems, wire } = await enter('ana');
  const limits = page.getByRole('dialog', { name: 'Límites' });
  await page.getByRole('button', { name: 'Siguiente' }).click();
  await page.waitForURL('**/lotes');
  await page.getByRole('button', { name: 'Volver' }).click();
  await page.waitForURL(/dashboard(\/bombas)?$/);
  await page.getByRole('button', { name: 'Siguiente' }).click();
  await page.getByRole('button', { name: 'Límites de aquí' }).click();
  await page.waitForURL('**/bombas');
  await limits.waitFor();
  // Un corte la deja abierta, y el aviso se ve por encima.
  wire.cut();
  await page.getByText(/Sin conexión con ferrored/).click();
  wire.mend();
  await page.locator('#conexion').waitFor({ state: 'hidden' });
  assert.ok(await limits.isVisible());
  // Quien solo mira la puede abrir, sin mandar nada.
  const viewer = await enter('luis');
  await steer(server, { groups: { hide: ['Límites'] } });
  await limits.waitFor({ state: 'hidden' });
  const before = (await server.ask('/ordenes')).filter((seen) => seen === 'Límites').length;
  await viewer.page.getByRole('button', { name: 'Cambiar límites' }).click();
  await viewer.page.getByRole('dialog').waitFor();
  assert.ok(await viewer.page.getByLabel('Máximo').isDisabled());
  await steer(server, { page: 'Bombas', groups: { show: ['sure'] } });
  await page.getByRole('dialog', { name: '¿Seguro?' }).waitFor();
  assert.equal((await server.ask('/ordenes')).filter((seen) => seen === 'Límites').length, before);
  // Quien llega después no la tiene abierta.
  const late = await enter('ana');
  assert.equal(await late.page.getByRole('dialog').count(), 0);
  assert.deepEqual([...problems, ...viewer.problems, ...late.problems], []);
});
