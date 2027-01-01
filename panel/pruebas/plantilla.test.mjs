// La ui-template en un Chromium de verdad: lo que enseña, y que ni un mensaje ni
// sus estilos salen de su caja.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { base, httpInput, start, until } from './comun.mjs';

const template = (format, more = {}) => ({ id: 't', type: 'ui-template', z: 'tab', group: 'group', order: 1, width: 0, height: 0, format, passthru: true, templateScope: 'local', wires: [[]], ...more });

/** `POST /json` y `POST /texto` mandan el cuerpo a la template. */
const INPUTS = [['json', 'msg.payload = JSON.parse(msg.payload); return msg;'], ['texto', 'return msg;']].flatMap(([name, func]) => [
  { id: name, type: 'http in', z: 'tab', url: `/${name}`, method: 'post', wires: [[`${name}-f`]] },
  { id: `${name}-f`, type: 'function', z: 'tab', func, outputs: 1, wires: [['t', `${name}-r`]] },
  { id: `${name}-r`, type: 'http response', z: 'tab', wires: [] },
]);
const post = async (server, path, body) => until(async () => (await fetch(`http://127.0.0.1:${server.port}${path}`, { method: 'POST', body, headers: { 'Content-Type': 'text/plain' } })).ok, `ferrored atiende ${path}`);

/** Una foto BMP de un color, sin comprimir: unos 4 MB en base64 con 900 píxeles de lado. */
function bmp(side, [r, g, b]) {
  const data = Buffer.alloc(54 + side * side * 4);
  data.write('BM');
  data.writeUInt32LE(data.length, 2);
  data.writeUInt32LE(54, 10);
  data.writeUInt32LE(40, 14);
  data.writeInt32LE(side, 18);
  data.writeInt32LE(side, 22);
  data.writeUInt16LE(1, 26);
  data.writeUInt16LE(32, 28);
  data.fill(Buffer.from([b, g, r, 255]), 54);
  return data.toString('base64');
}

test('una template enseña datos, condiciones, listas y estilos', async () => {
  const server = await start(base([template(`<template>
    <h3 :title="msg.payload?.nota">{{ msg.payload?.nombre }}</h3>
    <p v-if="msg.payload?.ok">Va bien</p><p v-else>No va</p>
    <details><summary>Más</summary>{{ msg.payload?.n.toFixed(1) }} °C</details>
    <ul><li v-for="(kilos, envase) in msg.payload?.envases" :key="envase" class="caja" :class="{ alta: kilos > 50 }" :style="{ width: kilos + 'px' }">{{ envase }}</li></ul>
    <a href="https://ejemplo.invalid/" target="_blank">manual</a>
  </template>
  <style>.caja { background-color: rgb(1, 2, 3); } .alta { color: rgb(200, 0, 0); } h1 { display: none; }</style>`), ...INPUTS]));
  const { page, problems, shot } = await server.open();
  await page.getByText('No va').waitFor();
  const send = (data) => post(server, '/json', JSON.stringify(data));
  await send({ nombre: 'Sala <b>1</b>', nota: 'una "nota"', ok: true, n: 21.45, envases: { bote: 40, saco: 80 } });
  await page.getByText('Va bien').waitFor();
  assert.equal(await page.getByRole('heading', { level: 3 }).textContent(), 'Sala <b>1</b>');
  assert.equal(await page.getByTitle('una "nota"').count(), 1);
  const look = (text) => page.getByRole('listitem').filter({ hasText: text }).evaluate((it) => { const { width, color, backgroundColor } = getComputedStyle(it); return [width, color, backgroundColor]; });
  assert.deepEqual(await look('saco'), ['80px', 'rgb(200, 0, 0)', 'rgb(1, 2, 3)']);
  assert.equal((await look('bote'))[0], '40px');
  assert.equal(await page.getByRole('link', { name: 'manual' }).getAttribute('rel'), 'noopener noreferrer');
  await shot('plantilla');
  // Sus estilos no salen de la template.
  assert.ok(await page.getByRole('heading', { level: 1 }).isVisible());

  // Lo que no cambia se queda como está: lo que alguien ha abierto sigue abierto.
  await page.getByText('Más').click();
  await page.evaluate(() => { window.saco = document.querySelector('.plantilla > div').shadowRoot.querySelectorAll('li')[1]; });
  await send({ nombre: 'Sala 2', ok: false, n: 3, envases: { bote: 10, saco: 20, cubo: 30 } });
  await page.getByText('3.0 °C').waitFor();
  assert.ok(await page.getByText('3.0 °C').isVisible());
  assert.deepEqual(await page.evaluate(() => [window.saco.isConnected, window.saco.className, window.saco.style.width]), [true, 'caja', '20px']);
  assert.equal(await page.getByTitle('una "nota"').count(), 0);
  assert.deepEqual(problems, []);
});

test('ni un mensaje ni los estilos de una template tocan el resto de la página', async () => {
  const bad = '<img src=x onerror="window.colado = 1"><script>window.colado = 1</script>{{ msg }}';
  const server = await start(base([
    template('<p :class="value" :title="value" :style="{ color: value }">{{ value }}</p><a :href="value">enlace</a><img :src="value" alt="foto"><div class="tapa">tapa</div>'
      + '<script>window.colado = 1</script><p onclick="window.colado = 1" @click="window.colado = 1">pulsa</p>'
      + '<style>.tapa { position: fixed; inset: 0; z-index: 99; background: red } :host, :host(div) { position: fixed !important; inset: 0; contain: none !important } body, header { display: none }</style>'),
    { id: 'boton', type: 'ui-button', z: 'tab', group: 'group', order: 2, label: 'Parar', payload: '', payloadType: 'str', wires: [[]] }, ...INPUTS]));
  const { page, problems } = await server.open();
  const requests = [];
  const scripts = await page.locator('script').count();
  page.on('request', (request) => requests.push(request.url()));
  for (const value of [bad, 'javascript:window.colado=1', 'https://ejemplo.invalid/foto.png', 'velo', 'red;position:fixed', 'url(https://ejemplo.invalid/x)']) {
    await post(server, '/texto', value);
    await until(async () => await page.locator('.plantilla p').first().textContent() === value, 'llega el texto');
    await page.locator('.plantilla p').last().click({ force: true });
  }
  assert.deepEqual([await page.evaluate(() => window.colado), await page.locator('script').count()], [undefined, scripts]);
  assert.deepEqual(requests.filter((url) => url.includes('ejemplo') || url.startsWith('javascript')), []);
  assert.equal(await page.locator('.plantilla img').getAttribute('src'), null);
  // El botón de al lado y la cabecera siguen a la vista y se pueden pulsar.
  await page.getByRole('button', { name: 'Parar' }).click();
  assert.ok(await page.locator('header').isVisible());
  const [box, lid] = [await page.locator('.plantilla').boundingBox(), await page.getByText('tapa').boundingBox()];
  assert.ok(lid.width <= box.width && lid.height <= box.height && lid.y >= box.y, JSON.stringify([box, lid]));
  assert.deepEqual(problems, []);
});

test('una foto grande llega a todas las pantallas sin parar el panel, y no se repite', async () => {
  const text = { id: 'text', type: 'ui-text', z: 'tab', group: 'group', order: 2, label: 'Dato', wires: [] };
  const server = await start(base([template('<img v-if="value" :src="\'data:image/bmp;base64,\' + value" alt="la foto" width="200">'), text, ...INPUTS, ...httpInput('/dato', ['text'])]));
  const screens = [await server.open(), await server.open(), await server.open()];
  const color = (page) => page.getByRole('img', { name: 'la foto' }).evaluate((it) => {
    if (!it.naturalWidth) return null;
    const context = Object.assign(document.createElement('canvas'), { width: 1, height: 1 }).getContext('2d');
    context.drawImage(it, 0, 0, 1, 1);
    return [...context.getImageData(0, 0, 1, 1).data].slice(0, 3).join();
  });
  for (const rgb of [[200, 30, 30], [30, 30, 200]]) {
    const photo = bmp(900, rgb);
    assert.ok(photo.length > 4_000_000);
    await post(server, '/texto', photo);
    // Mientras llega, lo demás sigue.
    await server.put('/dato', rgb[0]);
    for (const { page } of screens) await page.locator('.texto .valor').getByText(String(rgb[0]), { exact: true }).waitFor();
    for (const { page } of screens) await until(async () => await page.getByRole('img', { name: 'la foto' }).count() && await color(page) === rgb.join(), 'sale la foto', 10000);
  }
  // Con la foto puesta, un corte no la quita, y al volver sigue.
  const { page, wire } = screens[0];
  wire.cut();
  await page.getByText(/Sin conexión con ferrored/).waitFor();
  assert.equal(await color(page), '30,30,200');
  wire.mend();
  await page.locator('#conexion').waitFor({ state: 'hidden' });
  assert.equal(await color(page), '30,30,200');
  for (const { problems } of screens) assert.deepEqual(problems, []);
});
