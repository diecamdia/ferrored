// La tabla, la barra de progreso y el hueco: lo que se ve, cómo se elige y que
// nada de lo que llega en una celda se interpreta.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { USERS, base, recorder, start, until } from './comun.mjs';

const TABLE = { id: 'table', type: 'ui-table', z: 'tab', group: 'group', order: 1, label: 'Lotes', action: 'append', uniqueKey: 'id', autocols: true, showSearch: true, deselect: true, selectionType: 'none', maxrows: 0, mobileBreakpointType: 'defaults', mobileBreakpoint: 'sm', columns: [], wires: [['take']] };
const wide = { id: 'group', type: 'ui-group', name: 'Sala', page: 'page', width: '12', height: '1', order: 1, showTitle: true };
/** `GET /filas?v=<json>` manda filas; lo que sale de la tabla se apunta entero. */
const wiring = [
  { id: 'in', type: 'http in', z: 'tab', url: '/filas', method: 'get', wires: [['in-f']] },
  { id: 'in-f', type: 'function', z: 'tab', func: 'msg.payload = JSON.parse(msg.payload.v); return msg;', outputs: 1, wires: [['table', 'in-r']] },
  { id: 'in-r', type: 'http response', z: 'tab', wires: [] },
  { id: 'take', type: 'function', z: 'tab', func: 'return { payload: [msg.action, msg.column ?? null, msg.payload] };', outputs: 1, wires: [['count']] },
  ...recorder(),
];
const flow = (fields = {}, extra = []) => base([wide, { ...TABLE, ...fields }, ...wiring, ...extra]);
const put = (server, rows) => server.put('/filas', JSON.stringify(rows));
const orders = (server, count) => until(async () => (await server.ask('/ordenes')).length >= count, `llegan ${count} órdenes`);
const cells = (page, column) => page.locator(`tbody tr td:nth-child(${column}) .celda`).allTextContents();

test('una tabla se llena, se ordena, se busca y se vacía', async () => {
  const server = await start(flow({ maxrows: 3 }));
  const { page, problems, shot } = await server.open();
  await page.getByText('sin datos todavía').waitFor();
  await put(server, [{ id: 10, t: 'pera' }, { id: 9, t: '<img src=x>' }, { id: 100, t: null }, { id: 1, t: 'Ánade' }]);
  await page.getByText('1–3 de 4').waitFor();
  assert.deepEqual(await cells(page, 1), ['10', '9', '100']);
  assert.equal(await page.locator('td img').count(), 0);
  await page.getByRole('button', { name: 'Página siguiente' }).click();
  assert.deepEqual(await cells(page, 1), ['1']);
  // Ordenar por números, y al revés.
  await page.getByRole('button', { name: 'id' }).click();
  await page.getByRole('button', { name: 'Página anterior' }).click();
  assert.deepEqual(await cells(page, 1), ['1', '9', '10']);
  await page.getByRole('button', { name: 'id' }).click();
  assert.deepEqual(await cells(page, 1), ['100', '10', '9']);
  assert.equal(await page.getByRole('columnheader', { name: 'id' }).getAttribute('aria-sort'), 'descending');
  await page.getByRole('button', { name: 'id' }).click();
  // Una fila con el mismo id cambia en su sitio.
  await put(server, { id: 9, t: 'nueva' });
  await page.getByText('nueva').waitFor();
  assert.deepEqual(await cells(page, 1), ['10', '9', '100']);
  await page.getByRole('searchbox').fill('PERA');
  assert.deepEqual(await cells(page, 1), ['10']);
  await page.getByRole('searchbox').fill('nadie');
  await page.getByText('Ninguna fila coincide.').waitFor();
  await page.getByRole('searchbox').fill('');
  await shot('tabla');
  await put(server, []);
  await page.getByText('Sin filas.').waitFor();
  assert.deepEqual(problems, []);
});

test('cada columna enseña su tipo, sin interpretar nada', async () => {
  const types = [['fijo', 'text', 'str'], ['html', 'html'], ['web', 'link'], ['mal', 'link'], ['color', 'color'], ['ok', 'tickcross'], ['por', 'progress'],
    ['linea', 'sparkline-trend'], ['barras', 'sparkline-bar'], ['', 'row'], ['foto', 'image'], ['cuando', 'date'], ['a.b', 'text']];
  const columns = types.map(([key, type, keyType = 'key'], i) => ({ title: `C${i + 1}`, key, keyType, type, align: 'start', width: '' }));
  const server = await start(flow({ autocols: false, columns }));
  const { page, problems, shot } = await server.open('/dashboard', { viewport: { width: 1700, height: 700 } });
  const photo = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';
  await put(server, [{ html: '<b onclick="x">negrita</b>\ndos', web: 'https://example.com/a', mal: 'javascript:alert(1)', color: '#ff8800', ok: true, por: 40,
    linea: [1, 5, 2, 8], barras: [3, -1, 4], foto: photo, cuando: 1767000000, a: { b: 'dentro' } }]);
  await page.getByText('dentro').waitFor();
  const cell = (n) => page.locator(`tbody td:nth-child(${n}) .celda`);
  assert.equal(await cell(1).textContent(), 'fijo');
  assert.equal(await cell(2).textContent(), '<b onclick="x">negrita</b>\ndos');
  assert.equal(await cell(2).locator('b').count(), 0);
  assert.equal(await cell(3).locator('a').getAttribute('href'), 'https://example.com/a');
  assert.equal(await cell(4).locator('a').count(), 0);
  assert.equal(await cell(5).locator('i').evaluate((e) => getComputedStyle(e).backgroundColor), 'rgb(255, 136, 0)');
  await cell(6).getByRole('img', { name: 'Sí' }).waitFor();
  assert.equal(await cell(7).getByRole('progressbar').getAttribute('aria-valuenow'), '40');
  assert.equal(await cell(8).locator('polyline').count(), 1);
  assert.equal(await cell(9).locator('rect').count(), 3);
  assert.equal(await cell(10).textContent(), '1');
  assert.equal(await cell(11).locator('img').evaluate((e) => e.naturalWidth), 1);
  assert.match(await cell(12).textContent(), /2025/);
  await shot('tabla-tipos');
  assert.deepEqual(problems, []);
});

test('pulsar una fila o un botón manda la fila', async () => {
  const columns = [{ title: 'Lote', key: 'id', type: 'text' }, { title: '', key: 'Parar', keyType: 'str', type: 'button' }];
  const server = await start(flow({ selectionType: 'click', autocols: false, columns }));
  const { page, wire, problems, shot } = await server.open();
  await put(server, [{ id: 1, x: 'a' }, { id: 2 }]);
  const row = (n) => page.locator('tbody tr').nth(n);
  await row(0).locator('td').first().click();
  await page.locator('tr.elegida').waitFor();
  await row(1).getByRole('button', { name: 'Parar' }).click();
  await orders(server, 2);
  // Con el teclado, y otra vez para soltarla.
  await row(1).focus();
  await row(1).press('Enter');
  await until(async () => await row(1).getAttribute('aria-selected') === 'true', 'se elige la segunda');
  assert.equal(await row(0).getAttribute('aria-selected'), 'false');
  await orders(server, 3);
  // El dato nuevo no quita el foco ni lo elegido.
  await put(server, { id: 2, x: 'b' });
  await pause(300);
  assert.ok(await row(1).evaluate((e) => e === document.activeElement));
  assert.equal(await row(1).getAttribute('aria-selected'), 'true');
  await shot('tabla-elegida');
  await row(1).press(' ');
  await orders(server, 4);
  await until(async () => await page.locator('tr.elegida').count() === 0, 'se suelta');
  assert.deepEqual(await server.ask('/ordenes'), [
    ['row_click', null, { id: 1, x: 'a' }], ['button_click', 'Parar', { id: 2 }], ['row_click', null, { id: 2 }], ['row_click', null, { id: 2, x: 'b' }],
  ]);
  wire.cut();
  await page.getByText(/Sin conexión con ferrored/).waitFor();
  assert.ok(await row(1).getByRole('button').isDisabled());
  await row(0).locator('td').first().click();
  assert.equal(await page.locator('tr.elegida').count(), 0);
  assert.deepEqual(problems, []);
});

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

test('las casillas mandan todas las elegidas', async () => {
  const server = await start(flow({ selectionType: 'checkbox', action: 'replace' }));
  const { page, problems } = await server.open();
  await put(server, [{ id: 1 }, { id: 2 }, { id: 3 }]);
  const box = (name) => page.getByRole('checkbox', { name });
  await box('Elegir la fila 3').click();
  await box('Elegir la fila 1').click();
  await orders(server, 2);
  await box('Elegir todas').click();
  await box('Elegir la fila 2').uncheck();
  await orders(server, 4);
  const ids = (await server.ask('/ordenes')).map(([action, , rows]) => [action, ...rows.map(({ id }) => id)]);
  assert.deepEqual(ids, [['multi_select', 3], ['multi_select', 3, 1], ['multi_select', 3, 1, 2], ['multi_select', 3, 1]]);
  // Al sustituir las filas se sueltan.
  await put(server, [{ id: 3 }, { id: 4 }]);
  await until(async () => await page.locator('tbody tr').count() === 2, 'llegan las nuevas');
  assert.equal(await page.locator('tbody :checked').count(), 0);
  assert.deepEqual(problems, []);
});

test('en el móvil cada fila es una ficha, y quien solo mira no elige', async () => {
  const server = await start(flow({ selectionType: 'click' }), { users: USERS });
  const { page, problems, shot } = await server.open('/dashboard', { viewport: { width: 390, height: 700 } });
  await page.getByLabel('Usuario').fill('luis');
  await page.getByLabel('Contraseña').fill('secreta');
  await page.getByRole('button', { name: 'Entrar' }).click();
  await put(server, [{ id: 1, nombre: 'Tomate triturado' }, { id: 2, nombre: 'Pimiento' }]);
  await page.locator('.fichas').waitFor();
  await page.locator('td .nombre', { hasText: 'nombre' }).first().waitFor();
  await page.getByText('Pimiento').click();
  await pause(200);
  assert.equal(await page.locator('tr.elegida').count(), 0);
  assert.deepEqual(await server.ask('/ordenes'), []);
  await shot('tabla-fichas');
  assert.deepEqual(problems, []);
});

test('una barra de progreso y un hueco', async () => {
  const bar = { id: 'table', type: 'ui-progress', z: 'tab', group: 'group', order: 2, label: 'Llenado', color: '', wires: [] };
  const gap = { id: 'gap', type: 'ui-spacer', group: 'group', order: 1, width: 6, height: 1, name: 'spacer' };
  const server = await start(base([wide, bar, gap, ...wiring]));
  const { page, problems, shot } = await server.open();
  await page.getByText('sin datos todavía').waitFor();
  assert.equal(await page.locator('.aviso-widget').count(), 0, 'el hueco no dice nada');
  await put(server, 41.2);
  await page.getByText('42 %').waitFor();
  assert.equal(await page.getByRole('progressbar', { name: 'Llenado' }).getAttribute('aria-valuenow'), '41.2');
  await shot('progreso');
  assert.deepEqual(problems, []);
});
