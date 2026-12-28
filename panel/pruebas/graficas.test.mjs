// Indicadores y gráficas de los paneles.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { base, httpInput, start, until } from './comun.mjs';

const gauge = (id, fields) => ({
  id, type: 'ui-gauge', z: 'tab', group: 'group', width: 2, height: 3, title: id, units: 'bar', value: 'payload', valueType: 'msg',
  gtype: 'gauge-half', gstyle: 'needle', min: 0, max: 100, sizeThickness: 16, sizeGap: 4, sizeKeyThickness: 8, styleRounded: true,
  segments: [{ from: 0, color: '#2a9d5c', text: 'bien' }, { from: 60, color: '#e0a100', text: 'cuidado' }, { from: 85, color: '#d0342c', text: 'peligro' }],
  wires: [[]], ...fields,
});
const chart = (id, fields) => ({
  id, type: 'ui-chart', z: 'tab', group: 'group', width: 6, height: 5, label: id, chartType: 'line', category: 's', categoryType: 'property',
  xAxisProperty: 'x', xAxisPropertyType: 'property', xAxisType: 'linear', yAxisProperty: 'y', yAxisPropertyType: 'property',
  action: 'append', showLegend: true, removeOlder: 0, interpolation: 'linear', pointShape: 'circle', pointRadius: 4,
  colors: ['#2a78d6', '#eb6834', '#1baf7a'], wires: [[]], ...fields,
});
const wide = [{ id: 'group', type: 'ui-group', name: 'Datos', page: 'page', width: 12, order: 1 }];

/** `GET <url>` manda `payload`, un valor cualquiera, a esos nodos. */
const fixed = (url, payload, targets) => {
  const id = `fixed${url.replaceAll('/', '-')}`;
  return [
    { id, type: 'http in', z: 'tab', url, method: 'get', wires: [[`${id}-f`]] },
    { id: `${id}-f`, type: 'change', z: 'tab', rules: [{ t: 'set', p: 'payload', pt: 'msg', to: JSON.stringify(payload), tot: 'json' }], wires: [[...targets, `${id}-r`]] },
    { id: `${id}-r`, type: 'http response', z: 'tab', wires: [] },
  ];
};

/** Los colores de `list` que hay en el dibujo. */
const painted = (page, name, list) => page.getByRole('group', { name, exact: true }).locator('canvas').evaluate((canvas, colors) => {
  const { data } = canvas.getContext('2d').getImageData(0, 0, canvas.width, canvas.height);
  return colors.filter((color) => {
    const [r, g, b] = [1, 3, 5].map((i) => parseInt(color.slice(i, i + 2), 16));
    let count = 0;
    for (let i = 0; i < data.length; i += 4) {
      if (data[i + 3] > 250 && Math.abs(data[i] - r) + Math.abs(data[i + 1] - g) + Math.abs(data[i + 2] - b) < 12) count++;
    }
    return count > 30;
  });
}, list);

test('los cinco indicadores enseñan el valor y su tramo', async () => {
  const kinds = ['gauge-half', 'gauge-34', 'gauge-tile', 'gauge-battery', 'gauge-tank'];
  const server = await start(base([
    ...wide, ...kinds.map((gtype, order) => gauge(gtype, { gtype, order })), gauge('sin aguja', { gstyle: 'rounded', order: 9 }),
    ...httpInput('/dato', [...kinds, 'sin aguja']),
  ]));
  const { page, problems, shot } = await server.open();
  const meters = page.getByRole('meter');
  await until(async () => await meters.count() === 6, 'están los seis');
  assert.equal(await meters.first().getByText('sin datos todavía').count(), 1);
  await server.put('/dato', '72.30000000001');
  await until(async () => await page.getByText('cuidado').count() === 6, 'todos dicen el tramo');
  assert.equal(await meters.getByText('72.3', { exact: true }).count(), 6);
  assert.equal(await meters.nth(1).getAttribute('aria-valuetext'), '72.3 bar');
  await shot('indicadores');
  await server.put('/dato', '900');
  await until(async () => await page.getByText('peligro').count() === 6, 'fuera de la escala sigue el último tramo');
  assert.deepEqual(problems, []);
});

test('líneas, áreas y barras se pintan con sus colores', async () => {
  const points = Array.from({ length: 21 }, (_, x) => ['a', 'b'].map((s, i) => ({ s, x, y: 20 + 10 * i + 8 * Math.sin(x / 3 + i) }))).flat();
  const bars = ['lunes', 'martes', 'miércoles'].flatMap((x, i) => ['a', 'b'].map((s, j) => ({ s, x, y: 5 + i * 3 + j * 4 })));
  const category = { xAxisType: 'category', chartType: 'bar' };
  const server = await start(base([
    ...wide, chart('líneas', { order: 1 }), chart('áreas', { order: 2, chartType: 'area' }),
    chart('barras', { order: 3, ...category }), chart('apiladas', { order: 4, ...category, stackSeries: true }),
    chart('puntos', { order: 5, chartType: 'scatter' }), chart('tarta', { order: 6, chartType: 'pie' }),
    ...fixed('/puntos', points, ['líneas', 'áreas', 'puntos']), ...fixed('/barras', bars, ['barras', 'apiladas']),
  ]));
  const { page, problems, shot } = await server.open('/dashboard', { viewport: { width: 1280, height: 1000 } });
  await page.getByText('ferrored no pinta gráficas de tipo pie').waitFor();
  assert.equal(await page.locator('.grafica > .sin-dato:visible').count(), 5);
  await server.ask('/puntos');
  await server.ask('/barras');
  for (const name of ['líneas', 'áreas', 'barras', 'apiladas', 'puntos']) {
    await page.getByRole('group', { name, exact: true }).locator('canvas').waitFor();
    assert.deepEqual(await painted(page, name, ['#2a78d6', '#eb6834', '#1baf7a']), ['#2a78d6', '#eb6834'], name);
  }
  // La leyenda dice el valor de cada serie, sin apilar.
  const stacked = page.getByRole('group', { name: 'apiladas' });
  await stacked.locator('.u-over').hover();
  await stacked.locator('.u-legend', { hasText: 'martes' }).waitFor();
  assert.deepEqual(await stacked.locator('.u-legend .u-series:not(:first-child) .u-value').allTextContents(), ['8', '12']);
  await shot('graficas');
  assert.deepEqual(problems, []);
});

test('la gráfica crece punto a punto y se conserva al volver a conectar', async () => {
  const live = chart('caudal', { category: '', categoryType: 'str', xAxisType: 'time', xAxisProperty: '', xAxisPropertyType: 'timestamp', removeOlderPoints: '4' });
  const server = await start(base([...wide, live, ...httpInput('/dato', ['caudal'])]));
  const { page, wire, problems } = await server.open();
  const value = page.getByRole('group', { name: 'caudal' }).locator('.u-legend .u-series:last-child .u-value');
  const shown = async () => {
    const values = [];
    const box = await page.locator('.u-over').boundingBox();
    for (const at of [1, box.width - 1]) {
      await page.mouse.move(box.x + at, box.y + 20);
      values.push(await value.textContent());
    }
    return values.join();
  };
  for (const n of [1, 2, 3]) await server.put('/dato', n);
  await page.locator('.u-over').waitFor();
  await until(async () => await shown() === '1,3', 'del 1 al 3');
  for (const n of [4, 5, 6]) await server.put('/dato', n);
  await until(async () => await shown() === '3,6', 'solo los cuatro últimos');
  wire.cut();
  await page.getByText(/Sin conexión/).waitFor();
  await server.put('/dato', 7);
  wire.mend();
  await until(async () => await shown() === '4,7', 'lo que ha pasado durante el corte');
  assert.deepEqual(problems, []);
});
