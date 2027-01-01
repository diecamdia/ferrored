// Lo que se escribe: texto, número y formularios. Que sale cuando toca, que no
// se borra a medio escribir y que lo mal escrito no se manda.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { USERS, base, httpInput, recorder, start, until } from './comun.mjs';

const place = { z: 'tab', group: 'group', topic: 'topic', topicType: 'msg', passthru: false, wires: [['count']] };
const TEXT = { ...place, id: 'text', type: 'ui-text-input', order: 1, label: 'Operario', mode: 'text', sendOnBlur: true, sendOnEnter: true, sendOnDelay: false, delay: 300, clearable: true, icon: 'home', iconPosition: 'left', iconInnerPosition: 'inside' };
const NUMBER = { ...place, id: 'number', type: 'ui-number-input', order: 2, label: 'Caudal', min: 0, max: 10, step: 0.5, sendOnBlur: true, sendOnEnter: true, sendOnDelay: false, delay: 0 };
const FORM = { ...place, id: 'form', type: 'ui-form', order: 3, label: 'Lote', submit: 'Guardar', cancel: 'Limpiar', resetOnSubmit: true, splitLayout: true,
  options: [
    { label: 'Referencia', key: 'ref', type: 'text', required: true }, { label: 'Kilos', key: 'kilos', type: 'number', required: false },
    { label: 'Envase', key: 'envase', type: 'dropdown', required: true }, { label: 'Destinos', key: 'destinos', type: 'multiselect' },
    { label: 'Clave', key: 'clave', type: 'password' }, { label: 'Notas', key: 'notas', type: 'multiline', rows: 3 },
    { label: 'Urgente', key: 'urgente', type: 'switch' }, { label: 'Día', key: 'dia', type: 'date' },
  ],
  dropdownOptions: [{ dropdown: 'envase', value: 'bote', label: 'Bote' }, { dropdown: 'envase', value: 'brik', label: 'Brik' }, { dropdown: 'destinos', value: 'es', label: 'España' }, { dropdown: 'destinos', value: 'pt', label: 'Portugal' }] };

const orders = (server, count) => until(async () => (await server.ask('/ordenes')).length >= count, `llegan ${count} órdenes`);
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

test('un texto sale con Intro o al salir, y no se repite', async () => {
  const server = await start(base([TEXT, ...recorder(), ...httpInput('/texto', ['text'])]));
  const { page, problems } = await server.open();
  const other = await server.open();
  const field = page.getByLabel('Operario');
  // Pasar por encima sin escribir no manda nada.
  await field.focus();
  await field.blur();
  await field.pressSequentially('Ana');
  await page.getByText('Sin enviar').waitFor();
  await field.press('Enter');
  await until(async () => await other.page.getByLabel('Operario').inputValue() === 'Ana', 'la otra pantalla lo ve');
  await until(async () => await page.getByText('Sin enviar').count() === 0, 'ya está enviado');
  await field.blur();
  await field.fill('Luis');
  // El primer tabulador lleva al botón de borrar, que es del mismo campo.
  await field.press('Tab');
  await page.keyboard.press('Tab');
  await orders(server, 2);
  await until(async () => await page.getByText('Sin enviar').count() === 0, 'la página sabe que ha llegado');
  // Escape deja lo que había.
  await field.fill('otro');
  await field.press('Escape');
  assert.equal(await field.inputValue(), 'Luis');
  await page.getByRole('button', { name: 'Borrar' }).click();
  await field.blur();
  await orders(server, 3);
  assert.deepEqual(await server.ask('/ordenes'), ['Ana', 'Luis', null]);
  assert.deepEqual([...problems, ...other.problems], []);
});

test('lo que se está escribiendo no se borra', async () => {
  const flows = base([{ ...TEXT, sendOnBlur: false }, FORM, ...recorder(), ...httpInput('/texto', ['text'])]);
  const server = await start(flows);
  const { page, wire, problems } = await server.open();
  const field = page.getByLabel('Operario');
  await page.getByLabel('Referencia').fill('L-1');
  await page.getByRole('button', { name: /Destinos/ }).click();
  await page.getByRole('option', { name: 'Portugal' }).click();
  await field.click();
  await field.pressSequentially('a medias');
  // Llega un dato.
  await server.put('/texto', 'del flujo');
  await pause(300);
  assert.equal(await field.inputValue(), 'a medias');
  // Se corta la red y vuelve.
  wire.cut();
  await page.getByText(/Sin conexión con ferrored/).waitFor();
  assert.equal(await field.inputValue(), 'a medias');
  assert.ok(await page.getByRole('button', { name: 'Guardar' }).isDisabled());
  wire.mend();
  await page.locator('#conexion').waitFor({ state: 'hidden' });
  // Se despliega un panel distinto, que vuelve a pintarlo todo.
  await server.restart([...flows, { ...NUMBER, id: 'otro', label: 'Nuevo' }]);
  await page.getByLabel('Nuevo').waitFor();
  assert.equal(await field.inputValue(), 'a medias');
  assert.ok(await field.evaluate((element) => element === document.activeElement));
  assert.equal(await page.getByLabel('Referencia').inputValue(), 'L-1');
  assert.equal(await page.locator('.ficha-elegida').textContent(), 'Portugal');
  assert.deepEqual(await server.ask('/ordenes'), [], 'nada ha salido solo');
  await field.press('Enter');
  await orders(server, 1);
  assert.deepEqual(await server.ask('/ordenes'), ['a medias']);
  assert.deepEqual(problems, []);
});

test('un texto sin conexión no sale, y se conserva', async () => {
  const server = await start(base([TEXT, ...recorder()]));
  const { page, wire } = await server.open();
  const field = page.getByLabel('Operario');
  await field.fill('Ana');
  wire.freeze();
  await field.press('Enter');
  await page.getByText('La orden no se ha enviado').waitFor();
  assert.equal(await field.inputValue(), 'Ana');
  wire.thaw();
  await page.locator('#conexion').waitFor({ state: 'hidden' });
  await pause(300);
  assert.deepEqual(await server.ask('/ordenes'), []);
});

test('un número solo sale si está dentro de los límites', async () => {
  const live = { ...NUMBER, id: 'live', label: 'Seguido', order: 3, sendOnBlur: false, sendOnEnter: false, sendOnDelay: true, delay: 100, spinner: 'stacked' };
  const server = await start(base([NUMBER, live, ...recorder(), ...httpInput('/numero', ['number'])]));
  const { page, problems, shot } = await server.open();
  const field = page.getByRole('spinbutton', { name: 'Caudal' });
  await field.fill('11');
  await field.press('Enter');
  await page.getByText('Tiene que ser un número desde 0 hasta 10.').waitFor();
  await shot('numero-mal');
  await field.fill('2.5');
  await field.press('ArrowUp');
  await field.press('Enter');
  await orders(server, 1);
  // Con los botones se manda al salir del campo.
  await page.getByRole('button', { name: 'Menos' }).first().click();
  await page.getByRole('button', { name: 'Menos' }).first().click();
  assert.equal(await field.inputValue(), '2');
  assert.equal((await server.ask('/ordenes')).length, 1);
  await page.getByRole('button', { name: 'Más' }).last().click();
  await orders(server, 3);
  assert.deepEqual(await server.ask('/ordenes'), [3, 2, 0], 'el que manda solo empieza en el mínimo');
  await server.put('/numero', '7');
  await until(async () => await field.inputValue() === '7', 'lo que llega se ve');
  assert.deepEqual(problems, []);
});

test('un formulario se manda entero, y la contraseña no se apunta', async () => {
  const fill = { id: 'fill', type: 'http in', z: 'tab', url: '/rellena', method: 'get', wires: [['fill-f']] };
  const server = await start(base([FORM, ...recorder(), fill,
    { id: 'fill-f', type: 'function', z: 'tab', func: "return [{payload: {ref: 'L-7', kilos: 12, envase: 'brik', destinos: ['es'], urgente: true, dia: '2026-12-29', clave: 'nunca'}}, {...msg, payload: {}}];", outputs: 2, wires: [['form'], ['fill-r']] },
    { id: 'fill-r', type: 'http response', z: 'tab', wires: [] }]));
  const { page, problems, shot } = await server.open();
  await page.getByRole('button', { name: 'Guardar' }).click();
  assert.equal(await page.getByText('Hay que rellenarlo.').count(), 2);
  assert.ok(await page.getByLabel('Referencia').evaluate((element) => element === document.activeElement), 'el foco va al primero');
  await shot('formulario-mal');

  // El flujo rellena los campos, menos los que alguien ha tocado.
  await page.getByLabel('Referencia').fill('mía');
  await server.ask('/rellena');
  await until(async () => await page.getByLabel('Kilos').inputValue() === '12', 'se rellena');
  assert.equal(await page.getByLabel('Referencia').inputValue(), 'mía');
  assert.equal(await page.getByLabel('Clave').inputValue(), '');
  await page.getByLabel('Clave').fill('secretísima');
  await page.getByLabel('Notas').fill('una\ndos');
  await shot('formulario');
  await page.getByLabel('Notas').press('Tab');
  await page.getByRole('button', { name: 'Guardar' }).click();
  await page.getByText(/Enviado a las/).waitFor();
  assert.deepEqual(await server.ask('/ordenes'), [{ ref: 'mía', kilos: 12, envase: 'brik', destinos: ['es'], clave: 'secretísima', notas: 'una\ndos', urgente: true, dia: '2026-12-29' }]);
  assert.equal(await page.getByLabel('Kilos').inputValue(), '', 'queda vacío');
  assert.match(server.log(), /manda .*"ref":"mía"/);
  assert.doesNotMatch(server.log(), /secretísima/);
  assert.deepEqual(problems, []);

  // Una pantalla nueva encuentra lo que rellenó el flujo, y «Limpiar» lo quita.
  const phone = await server.open('/dashboard', { viewport: { width: 375, height: 800 } });
  await until(async () => await phone.page.getByLabel('Referencia').inputValue() === 'L-7', 'se rellena al entrar');
  await phone.shot('formulario-movil');
  assert.ok(await phone.page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await phone.page.getByRole('button', { name: 'Limpiar' }).click();
  assert.equal(await phone.page.getByLabel('Referencia').inputValue(), '');
});

test('quien solo puede mirar no puede rellenar nada', async () => {
  const server = await start(base([TEXT, NUMBER, FORM, ...recorder()]), { users: USERS });
  const { page } = await server.open();
  await page.getByLabel('Usuario').fill('luis');
  await page.getByLabel('Contraseña').fill('secreta');
  await page.keyboard.press('Enter');
  await page.getByText('luis (solo lectura)').waitFor();
  for (const label of ['Operario', 'Caudal', 'Referencia']) assert.ok(await page.getByLabel(label).isDisabled(), label);
  assert.ok(await page.getByRole('button', { name: 'Guardar' }).isDisabled());
});
