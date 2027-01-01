// El led de los paneles en un Chromium de verdad.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { base, httpInput, start, until } from './comun.mjs';

const STATES = [
  { value: false, valueType: 'bool', color: '#c0392b' },
  { value: 'marcha', valueType: 'str', color: '#12a150' },
  { value: '3', valueType: 'num', color: 'red; background-image: url(https://ejemplo.invalid/x)' },
];
const LED = { id: 'led', type: 'ui-led', z: 'tab', group: 'group', order: 1, width: 0, height: 0, label: 'Bomba', labelPlacement: 'left', labelAlignment: 'left', states: STATES, shape: 'circle', showBorder: true, showGlow: true, wires: [] };
const SQUARE = { ...LED, id: 'square', order: 2, label: 'Cinta', labelPlacement: 'right', labelAlignment: 'right', shape: 'square', showBorder: false, showGlow: false };
const BIG = { ...LED, id: 'big', order: 3, label: '', name: 'Grande', width: 3, height: 3 };

test('el led dice el valor con su color y también con texto', async () => {
  const server = await start(base([LED, SQUARE, BIG, ...httpInput('/led', ['led', 'square', 'big'])]));
  const { page, wire, problems, shot } = await server.open();
  const bulb = page.getByRole('img', { name: /^Bomba/ });
  assert.equal(await bulb.getAttribute('aria-label'), 'Bomba: sin datos todavía');
  assert.equal(await page.getByText('sin datos todavía').filter({ visible: true }).count(), 3);
  assert.equal(await bulb.evaluate((it) => getComputedStyle(it).backgroundColor), 'rgb(128, 128, 128)');

  await server.put('/led', 'marcha');
  await page.getByRole('img', { name: 'Bomba: marcha', exact: true }).waitFor();
  assert.equal(await bulb.getAttribute('title'), 'marcha');
  assert.equal(await bulb.evaluate((it) => getComputedStyle(it).backgroundColor), 'rgb(18, 161, 80)');
  for (const name of ['Cinta', 'Grande']) await page.getByRole('img', { name: `${name}: marcha`, exact: true }).waitFor();
  assert.equal(await page.getByText('sin datos todavía').filter({ visible: true }).count(), 0);
  const boxes = Object.fromEntries(await Promise.all(['Bomba', 'Cinta', 'Grande'].map(async (name) => [name, await page.getByRole('img', { name: new RegExp(`^${name}`) }).boundingBox()])));
  for (const { width, height } of Object.values(boxes)) assert.ok(Math.abs(width - height) < 1 && width >= 24, JSON.stringify(boxes));
  assert.ok(boxes.Grande.height > 80 && boxes.Cinta.x < boxes.Bomba.x, JSON.stringify(boxes));
  await shot('led');

  // Un color con CSS de más no se pone, y un valor sin estado queda gris.
  for (const value of ['3', 'otra']) {
    await server.put('/led', value);
    await page.getByRole('img', { name: `Bomba: ${value} (sin color)`, exact: true }).waitFor();
    assert.equal(await bulb.evaluate((it) => getComputedStyle(it).backgroundColor), 'rgb(128, 128, 128)');
  }
  wire.cut();
  await page.getByText(/Sin conexión con ferrored/).waitFor();
  await until(() => page.locator('.led').first().evaluate((it) => Number(getComputedStyle(it).opacity) < 1), 'se atenúa');
  assert.deepEqual(problems, []);
});
