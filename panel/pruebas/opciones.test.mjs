// Los que eligen entre unas opciones: la lista, las opciones y los botones.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { base, httpInput, recorder, start, until } from './comun.mjs';

const options = (...values) => values.map((value) => ({ label: `Opción ${value}`, value, type: typeof value === 'number' ? 'num' : 'str' }));
const place = { z: 'tab', group: 'group', topic: 'topic', topicType: 'msg', passthru: false, wires: [['count']] };
const DROPDOWN = { ...place, id: 'list', type: 'ui-dropdown', order: 1, label: 'Receta', options: options('a', 'b', 3), typeIsComboBox: true };
const MANY = { ...DROPDOWN, id: 'many', order: 2, label: 'Tanques', multiple: true, clearable: true, chips: true, msgTrigger: 'onClose', options: options(...Array.from({ length: 12 }, (_, i) => i + 1)) };
const RADIO = { ...place, id: 'radio', type: 'ui-radio-group', order: 3, label: 'Modo', columns: 2, options: [{ label: 'Manual', value: 'm' }, { label: '', value: 'auto' }] };
const BUTTONS = { ...place, id: 'buttons', type: 'ui-button-group', order: 4, label: 'Velocidad', rounded: true, useThemeColors: false,
  options: [{ label: 'Lenta', value: '1', valueType: 'num', color: '#009933' }, { label: '', icon: 'mdi-play', value: '2', valueType: 'num', color: '#cc0000' }] };

test('la lista manda el valor elegido y las demás pantallas lo ven', async () => {
  const server = await start(base([DROPDOWN, ...recorder(), ...httpInput('/lista', ['list'])]));
  const { page, problems, shot } = await server.open();
  const other = await server.open();
  const opener = (screen) => screen.getByRole('button', { name: 'Receta' });
  await opener(page).getByText('sin datos todavía').waitFor();
  await opener(page).click();
  await shot('lista-abierta');
  await page.getByRole('option', { name: 'Opción b' }).click();
  await opener(other.page).getByText('Opción b').waitFor();
  assert.ok(await page.getByRole('listbox').isHidden());

  // Con el teclado: abrir, bajar una y elegir. Escape cierra sin mandar.
  await opener(page).press('ArrowDown');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  await opener(other.page).getByText('Opción 3').waitFor();
  assert.ok(await opener(page).evaluate((element) => element === document.activeElement), 'el foco vuelve');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('ArrowUp');
  await page.keyboard.press('Escape');
  assert.ok(await page.getByRole('listbox').isHidden());
  assert.deepEqual(await server.ask('/ordenes'), ['b', 3]);

  // Lo que llega se ve; lo que no es una opción no cambia nada.
  await server.put('/lista', 'a');
  await opener(page).getByText('Opción a').waitFor();
  await server.put('/lista', 'zzz');
  await until(() => server.log().includes('no es ninguna de las opciones'), 'se avisa');
  assert.equal(await opener(page).innerText(), 'Opción a');
  assert.deepEqual([...problems, ...other.problems], []);
});

test('varias opciones salen juntas al cerrar la lista', async () => {
  const server = await start(base([MANY, ...recorder()]));
  const { page, problems, shot } = await server.open();
  const opener = page.getByRole('button', { name: 'Tanques' });
  await opener.click();
  const search = page.getByRole('combobox', { name: 'Buscar' });
  await search.fill('opcion 1');
  assert.equal(await page.getByRole('option').count(), 4, '1, 10, 11 y 12');
  await search.press('Enter');
  await search.fill('');
  await page.getByRole('option', { name: 'Opción 5' }).click();
  await shot('lista-varias');
  assert.deepEqual(await server.ask('/ordenes'), []);
  await page.getByRole('heading', { name: 'Sala' }).click();
  await until(async () => (await server.ask('/ordenes')).length === 1, 'sale al cerrar');
  assert.deepEqual(await server.ask('/ordenes'), [[1, 5]]);
  assert.deepEqual(await page.locator('.ficha-elegida').allTextContents(), ['Opción 1', 'Opción 5']);

  // Escape deja lo que había, y cerrar sin cambios no repite la orden.
  await opener.click();
  await page.getByRole('option', { name: 'Opción 7' }).click();
  await page.keyboard.press('Escape');
  assert.equal(await page.locator('.ficha-elegida').count(), 2);
  await opener.click();
  await opener.click();
  await page.getByRole('button', { name: 'Quitar lo elegido' }).click();
  await until(async () => (await server.ask('/ordenes')).length === 2, 'se quita');
  assert.deepEqual((await server.ask('/ordenes'))[1], []);
  await opener.getByText('Nada elegido').waitFor();
  assert.deepEqual(problems, []);
});

test('las opciones y el grupo de botones enseñan lo que ferrored confirma', async () => {
  const server = await start(base([RADIO, BUTTONS, ...recorder(), ...httpInput('/botones', ['buttons'])]));
  const { page, wire, problems, shot } = await server.open();
  const other = await server.open();
  await page.getByRole('radio', { name: 'auto' }).check();
  await until(() => other.page.getByRole('radio', { name: 'auto' }).isChecked(), 'la otra pantalla lo ve');
  const [slow, fast] = [page.getByRole('button', { name: 'Lenta' }), page.getByRole('button', { name: '2' })];
  await fast.click();
  await other.page.locator('[aria-pressed="true"][aria-label="2"]').waitFor();
  // Pulsar el que ya está puesto no manda nada.
  await fast.click();
  await slow.click();
  await until(async () => (await server.ask('/ordenes')).length === 3, 'llegan las órdenes');
  assert.deepEqual(await server.ask('/ordenes'), ['auto', 2, 1]);
  await shot('opciones');
  await server.put('/botones', '9');
  await until(async () => await page.locator('[aria-pressed="true"]').count() === 0, 'un valor desconocido no marca ninguno');

  // Una orden que no sale devuelve lo marcado a su sitio.
  wire.freeze();
  await page.getByRole('radio', { name: 'Manual' }).check();
  await page.getByText('La orden no se ha enviado').waitFor();
  assert.ok(await page.getByRole('radio', { name: 'auto' }).isChecked());
  assert.deepEqual(problems, []);
});

test('en el móvil la lista cabe y se cierra al perder la conexión', async () => {
  const server = await start(base([DROPDOWN, MANY, RADIO, BUTTONS, ...recorder()]));
  const { page, wire, shot } = await server.open('/dashboard', { viewport: { width: 375, height: 667 } });
  await page.getByRole('button', { name: 'Tanques' }).click();
  await shot('opciones-movil');
  const box = await page.locator('.desplegable:not([hidden])').boundingBox();
  assert.ok(box.x >= 0 && box.x + box.width <= 375 && box.y + box.height <= 667, JSON.stringify(box));
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await page.getByRole('option', { name: 'Opción 1', exact: true }).click();
  wire.cut();
  await page.getByText(/Sin conexión con ferrored/).waitFor();
  assert.ok(await page.getByRole('listbox').isHidden());
  assert.ok(await page.getByRole('button', { name: 'Tanques' }).isDisabled());
  wire.mend();
  await until(() => page.getByRole('button', { name: 'Tanques' }).isEnabled(), 'vuelve');
  assert.deepEqual(await server.ask('/ordenes'), []);
});
