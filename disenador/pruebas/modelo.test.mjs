// Pruebas del modelo, sin navegador: node --test disenador/pruebas/modelo.test.mjs

import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';

import { Model } from '../js/model.js';
import { decode, summary } from '../js/debug.js';
import { Catalog } from '../js/catalog.js';
import { ICONS, build, children, choices, descendants, place, reorder, title } from '../js/panels.js';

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

const read = (name) => JSON.parse(readFileSync(new URL(`../../src/nodes/panel/${name}.json`, import.meta.url), 'utf8'));
const catalog = new Catalog({ nodes: ['base', 'page', 'group', 'theme', 'text', 'gauge', 'spacer', 'notification', 'link'].map(read), types: [] });

test('el primer widget crea su panel, y los siguientes van detrás', () => {
  const it = model();
  const first = place(it, catalog, catalog.create('ui-text', 'uno', 't', 0, 0));
  assert.deepEqual(first.created.map(({ type }) => type), ['ui-base', 'ui-theme', 'ui-page', 'ui-group']);
  it.add([...first.created, first.widget]);
  const second = place(it, catalog, catalog.create('ui-gauge', 'dos', 't', 0, 0));
  assert.deepEqual(second.created, []);
  assert.equal(second.widget.group, first.widget.group);
  assert.deepEqual([first.widget.order, second.widget.order], [1, 2]);
  it.add([second.widget]);
  const [base] = first.created;
  assert.deepEqual(descendants(it, base).map(({ type }) => type), ['ui-page', 'ui-group', 'ui-text', 'ui-gauge']);
  assert.deepEqual(choices(it, 'ui-group').map((group) => title(it, group)), ['Página › Grupo']);

  // Otra página no repite nombre, ruta ni tema.
  const page = build(it, catalog, 'ui-page');
  assert.equal(page.length, 1);
  assert.deepEqual([page[0].name, page[0].path, page[0].order, page[0].theme], ['Página 2', '/pagina2', 2, first.created[1].id]);

  reorder(it, it.get('dos'), -1);
  assert.deepEqual(children(it, it.get(first.widget.group)).map(({ id }) => id), ['dos', 'uno']);
  it.undo();
  assert.deepEqual(children(it, it.get(first.widget.group)).map(({ id }) => id), ['uno', 'dos']);

  // Un hueco no está en el lienzo: se añade desde el árbol, dentro del grupo.
  const [gap] = build(it, catalog, 'ui-spacer', it.get(first.widget.group));
  it.add([gap]);
  assert.deepEqual([gap.group, gap.order, gap.z], [first.widget.group, 3, undefined]);
  assert.deepEqual(children(it, it.get(first.widget.group)).map(({ type }) => type), ['ui-text', 'ui-gauge', 'ui-spacer']);

  // Un aviso es del panel, no de un grupo, y no cambia el orden de las páginas.
  const notice = place(it, catalog, catalog.create('ui-notification', 'aviso', 't', 0, 0));
  assert.deepEqual([notice.created, notice.widget.ui, notice.widget.group], [[], base.id, undefined]);
  it.add([notice.widget, ...page]);
  reorder(it, page[0], -1);
  assert.deepEqual(children(it, base).filter(({ type }) => type === 'ui-page').map(({ name }) => name), ['Página 2', 'Página']);
  assert.equal(it.get('aviso').order, undefined);
  // Lo que un ui-control puede enseñar o esconder.
  assert.deepEqual(choices(it, 'widget').map(({ type }) => type), ['ui-text', 'ui-gauge']);
  // Un enlace va en el panel, detrás de lo que haya.
  const [web] = build(it, catalog, 'ui-link', base);
  assert.deepEqual([web.ui, web.order, web.name], [base.id, 3, 'Enlace']);

  // Con dos paneles, el nombre dice en cuál está.
  it.add([build(it, catalog, 'ui-base')[0]]);
  assert.equal(it.nodes.at(-1).path, '/dashboard2');
  assert.deepEqual(choices(it, 'ui-group').map((group) => title(it, group)), ['Panel › Página › Grupo']);
});

test('sin tema, una página vuelve al de serie', () => {
  const it = model({ id: 'tema', type: 'ui-theme' }, { id: 'p', type: 'ui-page', theme: 'tema' });
  it.remove(['tema']);
  assert.equal(it.get('p').theme, '');
});

test('se ofrecen los mismos iconos que pinta el panel', () => {
  const source = readFileSync(new URL('../../panel/js/icons.js', import.meta.url), 'utf8');
  const painted = [...source.matchAll(/^ {2}'?([a-z-]+)'?: 'M/gm)].map(([, name]) => name);
  assert.deepEqual(ICONS.map(([name]) => name).sort(), painted.sort());
});

test('al desplegar se olvidan las credenciales enviadas, pero no las escritas después', () => {
  const it = model(node('a'), node('b'));
  it.update('a', { credentials: { password: 'p' } });
  const sent = it.nodes;
  it.update('b', { credentials: { password: 'q' } });
  it.markDeployed(sent, 'r2');
  assert.ok(!('credentials' in it.get('a')));
  assert.deepEqual(it.get('b').credentials, { password: 'q' });
  assert.equal(it.changes(), 1);
  assert.ok(!JSON.stringify([it.deployed, it.undoStack, it.redoStack]).includes('"p"'));
  it.markDeployed(it.nodes, 'r3');
  assert.equal(it.changes(), 0);
});

test('el nombre de un nodo sin nombre sale de sus campos', () => {
  const catalog = new Catalog({ nodes: [{ type: 'tcp in', caption: 'tcp:{port}' }, { type: 'json', caption: 'property' }], types: [] });
  assert.equal(catalog.label({ type: 'tcp in', port: '80' }), 'tcp:80');
  assert.equal(catalog.label({ type: 'tcp in', port: '' }), 'tcp in');
  assert.equal(catalog.label({ type: 'json', property: 'a.b' }), 'a.b');
  assert.equal(catalog.label({ type: 'tcp in', port: '80', name: 'uno' }), 'uno');
});

test('los enlaces se guardan en los dos extremos y al pegar también', () => {
  const model = new Model();
  model.load([
    { id: 'a', type: 'link out', z: 't', x: 0, y: 0, links: ['b'], wires: [] },
    { id: 'b', type: 'link in', z: 't', x: 0, y: 0, links: [], wires: [[]] },
    { id: 'c', type: 'link in', z: 't', x: 0, y: 0, wires: [[]] },
  ], '');
  // Uno importado puede tenerlo apuntado solo en un lado.
  assert.deepEqual(model.linksOf('b'), ['a']);
  model.setLinks('a', { links: ['b', 'c'] });
  assert.deepEqual([model.get('b').links, model.get('c').links], [['a'], ['a']]);
  model.setLinks('b', { links: [] });
  assert.deepEqual([model.get('a').links, model.get('b').links], [['c'], []]);
  model.undo();
  assert.deepEqual(model.get('a').links, ['b', 'c']);
  const [copy] = model.import([model.get('a')], 't');
  assert.deepEqual(model.get('b').links, ['a', copy]);
  model.undo();
  assert.deepEqual(model.get('b').links, ['a']);
});
