// Pruebas del modelo, sin navegador: node --test disenador/pruebas/modelo.test.mjs

import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';

import { Model } from '../js/model.js';
import { decode, summary } from '../js/debug.js';

const node = (id, wires = [], extra = {}) => ({ id, type: 'function', z: 't', x: 100, y: 100, wires, ...extra });

function model(...nodes) {
  const it = new Model();
  it.load([{ id: 't', type: 'tab', label: 'Uno' }, ...nodes], 'r1');
  return it;
}

test('los ejemplos no cambian al moverlos y deshacer', () => {
  const dir = new URL('../../examples/', import.meta.url);
  const files = readdirSync(dir).filter((name) => name.endsWith('.json'));
  assert.ok(files.length > 20);
  for (const name of files) {
    const text = readFileSync(new URL(name, dir), 'utf8');
    const it = new Model();
    it.load(JSON.parse(text), 'r1');
    const ids = new Set(it.nodes.filter((n) => typeof n.x === 'number').map((n) => n.id));
    it.move(ids, 20, 0);
    assert.equal(it.changes(), ids.size, name);
    it.move(ids, -20, 0);
    assert.equal(it.changes(), 0, name);
    assert.equal(JSON.stringify(it.nodes), JSON.stringify(JSON.parse(text)), name);
  }
});

test('deshacer y rehacer; lo que se escribe seguido cuenta como un paso', () => {
  const it = model(node('a'));
  it.update('a', { name: 'h' }, 'a/name');
  it.update('a', { name: 'ho' }, 'a/name');
  it.move(new Set(['a']), 20, 0);
  it.undo();
  assert.equal(it.get('a').name, 'ho');
  it.undo();
  assert.equal(it.get('a').name, undefined);
  assert.equal(it.changes(), 0);
  it.redo();
  assert.equal(it.get('a').name, 'ho');
});

test('borrar un nodo quita los cables y las referencias a él', () => {
  const it = model(node('a', [['b', 'c']]), node('b'), node('c'), node('d', [], { type: 'catch', scope: ['b', 'c'] }));
  it.remove(['b']);
  assert.deepEqual(it.get('a').wires, [['c']]);
  assert.deepEqual(it.get('d').scope, ['c']);
  it.remove([], [{ from: 'a', port: 0, to: 'c' }]);
  assert.deepEqual(it.get('a').wires, [[]]);
  it.remove(['t']);
  assert.deepEqual(it.nodes, []);
});

test('conectar no repite cables y rellena las salidas que faltan', () => {
  const it = model(node('a'), node('b'));
  it.connect('a', 2, 'b');
  it.connect('a', 2, 'b');
  assert.deepEqual(it.get('a').wires, [[], [], ['b']]);
});

test('un nodo se mete en medio de un cable', () => {
  const it = model(node('a', [['b', 'c']]), node('b'), node('c'));
  it.splice(node('n', [[]]), { from: 'a', port: 0, to: 'b' });
  assert.deepEqual(it.get('a').wires, [['n', 'c']]);
  assert.deepEqual(it.get('n').wires, [['b']]);
  it.undo();
  assert.equal(it.changes(), 0);
});

test('los cables siguen a su regla al ordenarlas o quitarlas', () => {
  const it = model(node('a', [['b'], ['c']], { rules: [1, 2] }), node('b'), node('c'));
  it.updatePorts('a', { rules: [2, 1, 3] }, [1, 0, null]);
  assert.deepEqual(it.get('a').wires, [['c'], ['b'], []]);
  it.updatePorts('a', { rules: [1] }, [1]);
  assert.deepEqual(it.get('a').wires, [['b']]);
});

test('pegar da ids nuevos y conserva los cables de dentro', () => {
  const it = model(node('a', [['b', 'fuera']]), node('b'), node('fuera'));
  const ids = it.import(JSON.parse(it.export(new Set(['a', 'b']))), 't', 20);
  assert.equal(ids.length, 2);
  assert.ok(!ids.includes('a'));
  assert.deepEqual(it.get(ids[0]).wires, [[ids[1]]]);
  assert.equal(it.get(ids[0]).x, 120);
  assert.throws(() => it.import({ no: 'es' }, 't'));
});

test('pegar no toca un nombre que coincide con un id', () => {
  const it = model();
  const [id] = it.import([{ ...node('a'), name: 'a', rules: [{ to: 'a' }] }], 't');
  assert.equal(it.get(id).name, 'a');
  assert.deepEqual(it.get(id).rules, [{ to: 'a' }]);
});

test('pegar pestañas enteras y nodos de configuración', () => {
  const it = model({ id: 'broker', type: 'mqtt-broker' });
  it.import([
    { id: 'x', type: 'tab', label: 'Otra' },
    { id: 'broker', type: 'mqtt-broker' },
    { id: 'm', type: 'mqtt in', z: 'x', x: 1, y: 1, broker: 'broker', wires: [[]] },
  ], 't');
  assert.equal(it.nodes.filter((n) => n.type === 'mqtt-broker').length, 1);
  const added = it.nodes.find((n) => n.type === 'mqtt in');
  assert.equal(added.broker, 'broker');
  assert.equal(it.get(added.z).label, 'Otra');
});

test('en solo lectura no cambia nada', () => {
  const it = model(node('a'));
  it.readOnly = true;
  it.remove(['a']);
  it.update('a', { name: 'x' });
  assert.equal(it.changes(), 0);
});

test('los valores de la depuración', () => {
  assert.equal(decode({ msg: '31.2', format: 'number' }), 31.2);
  assert.equal(decode({ msg: 'false', format: 'boolean' }), false);
  assert.deepEqual(decode({ msg: '{"a":[1]}', format: 'Object' }), { a: [1] });
  assert.equal(summary({ a: [1, 'x'], b: null }), '{a: [1, "x"], b: null}');
  assert.equal(summary({ __enc__: true, type: 'Buffer', data: [1], length: 9 }), 'buffer[9]');
});
