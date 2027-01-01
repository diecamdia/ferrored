// Pruebas del modelo, sin navegador: node --test disenador/pruebas/modelo.test.mjs

import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';

import { Model } from '../js/model.js';
import { decode, summary } from '../js/debug.js';
import { Catalog } from '../js/catalog.js';
import { changeVariable, labelOf, nameProblem, ownValue, renamed, strayVariables, valueProblem, withOwnValue } from '../js/variables.js';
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

// ---------------------------------------------------------------- Grupos

/** Tres nodos y, si se pide, un grupo con los dos primeros. */
function grouped() {
  const model = new Model();
  model.load([
    { id: 't', type: 'tab', label: 'Uno' }, { id: 'u', type: 'tab', label: 'Dos' },
    { id: 'a', type: 'inject', z: 't', x: 100, y: 100, wires: [['b']] },
    { id: 'b', type: 'function', z: 't', x: 300, y: 100, wires: [['c']] },
    { id: 'c', type: 'debug', z: 't', x: 500, y: 100, wires: [] },
    { id: 'n', type: 'comment', z: 't', x: 100, y: 200, wires: [] },
    { id: 'j', type: 'junction', z: 't', x: 200, y: 200, wires: [[]] },
    { id: 'z', type: 'debug', z: 'u', x: 100, y: 100, wires: [] },
  ], 'r');
  // Una medida sencilla, en lugar de la del lienzo.
  model.fit = (group) => {
    const inside = model.inside(group.id).map((id) => model.get(id)).map((node) => (node.type === 'group' ? model.fit(node) : node));
    const [x, y] = ['x', 'y'].map((axis) => Math.min(...inside.map((node) => node[axis])) - 10);
    return { x, y, w: Math.max(...inside.map((node) => node.x + (node.w ?? 0))) + 10 - x, h: Math.max(...inside.map((node) => node.y + (node.h ?? 0))) + 10 - y };
  };
  return model;
}

/** Cada nodo está en el `nodes` del grupo que dice su `g`, y al revés. */
function assertCoherent(model) {
  for (const node of model.nodes) {
    if (node.g) assert.ok(model.get(node.g)?.nodes.includes(node.id), `${node.id} no está en ${node.g}`);
    for (const id of node.type === 'group' ? node.nodes : []) assert.equal(model.get(id)?.g, node.id, `${id} no dice ${node.id}`);
  }
}

test('agrupar y desagrupar, también un grupo dentro de otro, de un paso cada vez', () => {
  const model = grouped();
  const before = model.nodes;
  const inner = model.group(new Set(['a', 'b']));
  assert.deepEqual(model.get(inner), {
    id: inner, type: 'group', z: 't', name: '', style: { label: true }, nodes: ['a', 'b'], x: 90, y: 90, w: 220, h: 20,
  });
  const outer = model.group([inner, 'n', 'j']);
  assert.deepEqual(model.get(outer).nodes, [inner, 'n', 'j']);
  assert.equal(model.get(inner).g, outer);
  assert.deepEqual([model.depth(outer), model.depth(inner), model.depth('a')], [0, 1, 2]);
  assertCoherent(model);

  // Un grupo nuevo entre nodos de otro queda dentro de él.
  const third = model.group(['a']);
  assert.equal(model.get(third).g, inner);
  assert.deepEqual(model.get(inner).nodes, ['b', third]);
  assertCoherent(model);
  model.undo();

  assert.deepEqual(model.ungroup([inner]), ['a', 'b']);
  assert.equal(model.get(inner), undefined);
  assert.equal(model.get('a').g, outer);
  assert.deepEqual([...model.get(outer).nodes].sort(), ['a', 'b', 'j', 'n']);
  assertCoherent(model);
  assert.deepEqual(model.ungroup([outer]).sort(), ['a', 'b', 'j', 'n']);
  assert.deepEqual(model.nodes, before);
  for (let i = 0; i < 4; i++) model.undo();
  assert.equal(model.nodes, before);
  model.redo();
  assert.deepEqual(model.get(inner).nodes, ['a', 'b']);
});

test('solo se agrupa lo que está al mismo nivel, y sin ciclos', () => {
  const model = grouped();
  const inner = model.group(['a', 'b']);
  const outer = model.group([inner, 'n']);
  const { nodes } = model;
  assert.throws(() => model.group([]), /no hay nodos/);
  assert.throws(() => model.group(['c', 'z']), /misma pestaña/);
  assert.throws(() => model.group(['a', 'c']), /unos están en un grupo/);
  assert.throws(() => model.addToGroup(inner, [outer]), /dentro de sí mismo/);
  assert.throws(() => model.addToGroup(outer, ['z']), /otra pestaña/);
  assert.throws(() => model.removeFromGroup(['c']), /ningún grupo/);
  assert.equal(model.nodes, nodes);
  // Elegir un grupo y algo suyo es elegir el grupo.
  model.group([outer, 'a']);
  assert.equal(model.get('a').g, inner);
  assertCoherent(model);
});

test('meter y sacar cambia el tamaño, y un grupo vacío desaparece con los de fuera', () => {
  const model = grouped();
  const inner = model.group(['a']);
  const outer = model.group([inner]);
  model.addToGroup(inner, ['c']);
  assert.deepEqual([model.get(inner).w, model.get(outer).w], [420, 440]);
  assertCoherent(model);
  model.removeFromGroup(['c']);
  assert.equal(model.get('c').g, outer);
  model.removeFromGroup(['c']);
  assert.ok(!('g' in model.get('c')));
  const steps = model.undoStack.length;
  model.addToGroup(model.group(['n']), ['c']);
  model.remove(['a']);
  assert.equal(model.get(inner), undefined);
  assert.equal(model.get(outer), undefined);
  assertCoherent(model);
  assert.equal(model.undoStack.length, steps + 3);
  model.undo();
  assert.equal(model.get(inner).g, outer);
});

test('mover, borrar y copiar un grupo lleva lo que contiene', () => {
  const model = grouped();
  const inner = model.group(['a', 'b']);
  const outer = model.group([inner, 'n']);
  const box = (id) => (({ x, y, w, h }) => [x, y, w, h])(model.get(id));
  assert.deepEqual([box(inner), box(outer)], [[90, 90, 220, 20], [80, 80, 240, 130]]);
  model.move(new Set([outer]), 20, 40);
  assert.deepEqual([model.get('a').x, model.get('n').y, model.get('c').x], [120, 240, 500]);
  assert.deepEqual([box(inner), box(outer)], [[110, 130, 220, 20], [100, 120, 240, 130]]);
  // Al mover uno de dentro cambian los dos.
  model.move(new Set(['b']), 100, 0);
  assert.deepEqual([box(inner)[2], box(outer)[2]], [320, 340]);

  const copy = JSON.parse(model.export(new Set([outer])));
  assert.deepEqual(copy.map((node) => node.id).sort(), ['a', 'b', inner, 'n', outer].sort());
  const [root, ...others] = model.import(copy, 'u', 20);
  assert.equal(others.length, 0);
  assert.notEqual(root, outer);
  assert.equal(model.expand([root]).size, 5);
  for (const id of model.expand([root])) assert.equal(model.get(id).z, 'u');
  assertCoherent(model);

  // De un grupo que no se copia, sus nodos salen sueltos.
  assert.ok(JSON.parse(model.export(new Set(['a']))).every((node) => !('g' in node)));

  const count = model.nodes.length;
  model.remove(new Set([outer]));
  assert.equal(model.nodes.length, count - 5);
  assert.deepEqual(model.get('c').wires, []);
  model.undo();
  assert.equal(model.nodes.length, count);
});

test('un fichero con grupos rotos se abre, no se toca y se puede arreglar', () => {
  const model = grouped();
  const flows = [
    { id: 't', type: 'tab' }, { id: 'u', type: 'tab' },
    { id: 'g1', type: 'group', z: 't', g: 'g2', nodes: ['a', 'no', 'g2'], x: 0, y: 0, w: 9, h: 9 },
    { id: 'g2', type: 'group', z: 't', g: 'g1', nodes: ['g1', 'b'], x: 0, y: 0, w: 9, h: 9 },
    { id: 'g3', type: 'group', z: 'u', nodes: null, x: 0, y: 0, w: 9, h: 9 },
    { id: 'a', type: 'debug', z: 't', g: 'nada', x: 1, y: 1, wires: [] },
    { id: 'b', type: 'debug', z: 't', x: 2, y: 2, wires: [] },
    { id: 'c', type: 'debug', z: 't', g: 'g3', x: 3, y: 3, wires: [] },
    { id: 'd', type: 'debug', z: 't', g: 'g1', x: 4, y: 4, wires: [] },
  ];
  model.load(flows, 'r');
  assert.equal(model.nodes, flows);
  // El primero que lo dice manda; el que cerraría el ciclo no cuenta.
  assert.deepEqual([model.parentOf('g1'), model.parentOf('g2')], ['g2', undefined]);
  assert.deepEqual([model.parentOf('a'), model.parentOf('b'), model.parentOf('c'), model.parentOf('d')], ['g1', 'g2', undefined, 'g1']);
  assert.deepEqual(model.inside('g1'), ['a', 'd']);
  model.ungroup(['g1', 'g2']);
  assert.ok(['a', 'b', 'd'].every((id) => model.parentOf(id) === undefined));
  assert.ok(!model.nodes.some((node) => ['g1', 'g2'].includes(node.id)));
});

// ---------------------------------------------------------------- Variables de pestaña

test('lo escrito de una credencial sigue a su nombre y no queda en `env`', () => {
  const start = { env: [{ name: 'CLAVE', type: 'str', value: 'x1' }, { name: 'B', type: 'cred' }], credentials: { B: 'b' } };
  let now = changeVariable(start, 0, { type: 'cred', value: '' });
  assert.deepEqual(now, { env: [{ name: 'CLAVE', type: 'cred' }, { name: 'B', type: 'cred' }], credentials: { CLAVE: 'x1', B: 'b' } });
  now = changeVariable(now, 0, { name: 'API' });
  assert.deepEqual(now.credentials, { API: 'x1', B: 'b' });
  // Al pasar por el nombre de otra no se mezclan.
  const crossed = changeVariable(changeVariable(now, 0, { name: 'B' }), 0, { name: 'B2' });
  assert.deepEqual(crossed.credentials, { B: 'b' });
  now = changeVariable(now, 0, { type: 'num', value: '3' });
  assert.deepEqual(now, { env: [{ name: 'API', type: 'num', value: '3' }, { name: 'B', type: 'cred' }], credentials: { B: 'b' } });
  assert.equal(changeVariable(now, 1, { type: 'str', value: '' }).credentials, undefined);
  // «Borrar lo guardado» no pasa a otro nombre.
  assert.equal(changeVariable({ env: [{ name: 'A', type: 'cred' }], credentials: { A: '' } }, 0, { name: 'C' }).credentials, undefined);
});

test('los avisos de las variables', () => {
  const list = ['', 'A', 'A', 'NR_FLOW_ID', 'NR_X', ' B', 'C'].map((name) => ({ name }));
  assert.deepEqual(list.map((_, i) => Boolean(nameProblem(list, i))), [true, true, true, true, true, true, false]);
  const good = [['str', ''], ['num', '-2.5e3'], ['bool', 'true'], ['json', '{"a":1}'], ['json', { a: 1 }], ['bin', '[1,2]'], ['env', 'A'], ['cred', undefined]];
  for (const [type, value] of good) assert.equal(valueProblem({ type, value }), '', `${type} ${value}`);
  for (const [type, value] of [['num', ''], ['num', '2a'], ['json', '{a}'], ['bin', 'hola'], ['jsonata', '1'], ['raro', '1']]) assert.ok(valueProblem({ type, value }), `${type} ${value}`);
});

test('una pestaña importada conserva sus variables, con las credenciales aparte', () => {
  const env = [{ name: 'A', value: 't', type: 'str' }, { name: 'J', value: '$x', type: 'jsonata' }, { name: 'K', value: 'secreta', type: 'cred' }];
  const it = model();
  it.import([{ id: 't', type: 'tab', label: 'Dos', env }], 't');
  const tab = it.tabs()[1];
  assert.deepEqual(tab.env, [env[0], env[1], { name: 'K', type: 'cred' }]);
  assert.deepEqual(tab.credentials, { K: 'secreta' });
  assert.ok(!it.export(new Set([tab.id])).includes('secreta'));
});

// ------------------------------------------------------------------ Subflujos

/** Un subflujo «s» con entrada, dos salidas y estado, usado dos veces; `f` tiene dos salidas. */
const SUBFLOW = [
  { id: 's', type: 'subflow', name: 'Medir', info: '', category: 'x', color: '#DDAA99', meta: { a: 1 },
    in: [{ x: 40, y: 40, wires: [{ id: 'f' }] }],
    out: [{ x: 300, y: 40, wires: [{ id: 'f', port: 1 }, { id: 's', port: 0 }] }, { x: 300, y: 80, wires: [{ id: 'g', port: 0 }] }],
    status: { x: 300, y: 120, wires: [{ id: 'f', port: 0 }] } },
  { ...node('f', [['g'], []]), z: 's' }, { ...node('g', [[]]), z: 's' },
  node('a', [['u1', 'u2']]), { ...node('u1', [['b'], ['c']]), type: 'subflow:s' }, { ...node('u2', [['b'], []]), type: 'subflow:s' },
  node('b', [[]]), node('c', [[]]),
];
const get = (it, id) => it.nodes.find((n) => n.id === id);

test('los extremos de un subflujo se ven, se mueven y se cablean como nodos', () => {
  const it = model(...SUBFLOW);
  assert.deepEqual(it.endsIn('s').map(({ id }) => id), ['s:in:0', 's:out:0', 's:out:1', 's:status']);
  const cables = (z) => it.cables(z).map(({ from, port, to }) => `${from}/${port}>${to}`);
  assert.deepEqual(cables('s').sort(), ['f/0>g', 'f/0>s:status', 'f/1>s:out:0', 'g/0>s:out:1', 's:in:0/0>f', 's:in:0/0>s:out:0'].sort());
  it.move(['s:out:1', 'f'], 20, 40);
  assert.deepEqual([get(it, 's').out[1].x, get(it, 's').out[1].y, get(it, 'f').x, get(it, 's').out[0].x], [320, 120, 120, 300]);
  it.undo();
  assert.equal(it.changes(), 0);

  // Con un cable en cada sentido, y el directo, con el id de la plantilla.
  it.connect('s:in:0', 0, 'g');
  it.connect('s:in:0', 0, 's:out:1');
  it.connect('g', 0, 's:status');
  it.connect('g', 0, 's:status');
  assert.deepEqual(get(it, 's').in[0].wires, [{ id: 'f' }, { id: 'g' }]);
  assert.deepEqual(get(it, 's').out[1].wires, [{ id: 'g', port: 0 }, { id: 's', port: 0 }]);
  assert.deepEqual(get(it, 's').status.wires, [{ id: 'f', port: 0 }, { id: 'g', port: 0 }]);
  it.remove([], [{ from: 's:in:0', port: 0, to: 's:out:1' }]);
  it.remove([], [{ from: 's:in:0', port: 0, to: 'g' }]);
  it.remove([], [{ from: 'g', port: 0, to: 's:status' }]);
  assert.deepEqual(get(it, 's'), SUBFLOW[0]);
});

test('intercalar un nodo en un cable de la entrada o de una salida', () => {
  const it = model(...SUBFLOW);
  it.splice({ ...node('n', [[]]), z: 's' }, { from: 'f', port: 1, to: 's:out:0' });
  assert.deepEqual([get(it, 'f').wires, get(it, 's').out[0].wires], [[['g'], ['n']], [{ id: 's', port: 0 }, { id: 'n', port: 0 }]]);
  it.undo();
  assert.equal(it.changes(), 0);
  it.splice({ ...node('n', [[]]), z: 's' }, { from: 's:in:0', port: 0, to: 's:out:0' });
  assert.deepEqual([get(it, 's').in[0].wires, get(it, 's').out[0].wires], [[{ id: 'f' }, { id: 'n' }], [{ id: 'f', port: 1 }, { id: 'n', port: 0 }]]);
});

test('borrar un nodo de dentro quita sus cables con la entrada, las salidas y el estado', () => {
  const it = model(...SUBFLOW);
  it.remove(['f']);
  const { in: [input], out, status } = get(it, 's');
  assert.deepEqual([input.wires, out.map((end) => end.wires), status.wires], [[], [[{ id: 's', port: 0 }], [{ id: 'g', port: 0 }]], []]);
  it.undo();
  assert.equal(it.changes(), 0);
});

test('al quitar una salida, los cables de las instancias siguen a la suya', () => {
  const outer = [
    { id: 'o', type: 'subflow', name: 'Fuera', in: [{ x: 1, y: 1, wires: [{ id: 'u3' }] }], out: [{ x: 9, y: 1, wires: [{ id: 'u3', port: 1 }, { id: 'u3', port: 0 }] }] },
    { ...node('u3', [[], []]), type: 'subflow:s', z: 'o' },
  ];
  const it = model(...SUBFLOW, ...outer);
  it.remove(['s:out:0']);
  assert.deepEqual([get(it, 'u1').wires, get(it, 'u2').wires, get(it, 'u3').wires], [[['c']], [[]], [[]]]);
  assert.deepEqual(get(it, 'o').out[0].wires, [{ id: 'u3', port: 0 }]);
  assert.equal(get(it, 's').out[0].y, 80);
  it.undo();
  assert.equal(it.changes(), 0);

  it.setEnds('s', { order: [0, 1, null] }, { out: { x: 300, y: 200 } });
  assert.deepEqual([get(it, 'u1').wires, get(it, 's').out[2]], [[['b'], ['c'], []], { x: 300, y: 200, wires: [] }]);
  it.undo();

  // Sin entrada no llega nada a las instancias, tampoco desde otra plantilla, ni hay cable directo.
  it.setEnds('s', { input: false });
  assert.deepEqual([get(it, 'a').wires, get(it, 'o').in[0].wires, get(it, 's').in, get(it, 's').out[0].wires], [[[]], [], [], [{ id: 'f', port: 1 }]]);
  it.undo();
  it.setEnds('s', { status: false });
  assert.ok(!('status' in get(it, 's')));
  it.undo();
  assert.equal(it.changes(), 0);

  // Y lo elegido junto se quita junto.
  it.remove(['s:in:0', 's:out:1', 's:status', 'g']);
  assert.deepEqual([get(it, 's').in, get(it, 's').out.length, get(it, 'a').wires, get(it, 'u1').wires], [[], 1, [[]], [['b']]]);
  it.undo();
  assert.equal(it.changes(), 0);
});

test('al ordenar las reglas de un switch, los cables a las salidas siguen a su regla', () => {
  const it = model(...SUBFLOW);
  it.updatePorts('f', {}, [1, 0]);
  assert.deepEqual([get(it, 's').out[0].wires[0], get(it, 's').status.wires], [{ id: 'f', port: 0 }, [{ id: 'f', port: 1 }]]);
  it.updatePorts('f', {}, [1]);
  assert.deepEqual([get(it, 's').out[0].wires, get(it, 's').status.wires], [[{ id: 's', port: 0 }], [{ id: 'f', port: 0 }]]);
});

test('borrar un subflujo borra sus instancias y los grupos que se quedan vacíos', () => {
  const it = model(...SUBFLOW, { id: 'gr', type: 'group', z: 't', nodes: ['u2'], x: 0, y: 0, w: 0, h: 0 });
  it.remove(['s']);
  assert.deepEqual(it.nodes.map(({ id }) => id), ['t', 'a', 'b', 'c']);
  assert.deepEqual(get(it, 'a').wires, [[]]);
  it.undo();
  assert.equal(it.changes(), 0);
});

test('un subflujo no se puede meter en sí mismo, ni pegando', () => {
  const it = model(...SUBFLOW, { id: 'o', type: 'subflow', name: 'Fuera', in: [], out: [] }, { ...node('u3'), type: 'subflow:s', z: 'o' });
  assert.match(it.loops('s', 's'), /sí mismo/);
  assert.match(it.loops('o', 's'), /«Fuera» ya contiene a «Medir»/);
  assert.equal(it.loops('s', 'o'), '');
  assert.equal(it.loops('s', 't'), '');
  const before = it.nodes;
  assert.throws(() => it.import([{ ...node('x'), type: 'subflow:o' }], 's'), /dentro de sí mismo/);
  assert.equal(it.nodes, before);
  it.import([{ ...node('x'), type: 'subflow:s' }], 'o');
  assert.equal(it.instances('s').length, 4);
});

test('un subflujo nuevo nace vacío y con un nombre libre', () => {
  const it = model({ id: 's1', type: 'subflow', name: 'Subflujo 4' });
  const id = it.createSubflow();
  assert.deepEqual(it.get(id), { id, type: 'subflow', name: 'Subflujo 5', info: '', in: [], out: [] });
});

test('una plantilla rota no se cae ni cambia al moverla', () => {
  const broken = { id: 's', type: 'subflow', in: [{ x: 1, y: 1, wires: [{ id: 'nadie' }, null] }, { x: 2, y: 2 }, null], out: [null, { wires: [{ id: 'no', port: 'x' }] }], status: null };
  const it = model(broken, { ...node('u', [['a'], [], []]), type: 'subflow:otro' }, node('a'));
  assert.deepEqual(it.endsIn('s').map(({ id }) => id), ['s:in:0', 's:in:1', 's:out:1']);
  it.move(['a', 's:in:1'], 20, 0);
  it.move(['a', 's:in:1'], -20, 0);
  assert.equal(it.changes(), 0);
  it.remove(['s:in:1']);
  assert.equal(get(it, 's').in.length, 2);
  it.remove(['a']);
  assert.deepEqual(get(it, 's').in[0].wires, [{ id: 'nadie' }, null]);
});

test('una instancia solo guarda los valores que cambia', () => {
  const limit = { name: 'LIMITE', type: 'num', value: '50' };
  const other = { name: 'VIEJA', type: 'str', value: 'x' };
  const instance = { id: 'u', env: [other, { name: 'LIMITE', type: 'num', value: '1' }, { name: 'LIMITE', type: 'num', value: '2', ui: 1 }] };
  assert.equal(ownValue(instance, 'LIMITE').value, '2');
  assert.deepEqual(withOwnValue(instance, limit, { type: 'num', value: '3' }), [other, { name: 'LIMITE', type: 'num', value: '3', ui: 1 }]);
  // Como el de serie, o al devolverlo, no se escribe; `VIEJA` se queda.
  assert.deepEqual(withOwnValue(instance, limit, { type: 'num', value: 50 }), [other]);
  assert.deepEqual(withOwnValue(instance, limit, null), [other]);
  assert.deepEqual(withOwnValue({ id: 'u' }, limit, { type: 'str', value: '50' }), [{ name: 'LIMITE', type: 'str', value: '50' }]);
  assert.deepEqual(strayVariables(instance, { env: [limit] }), [other]);
});

test('al cambiar el nombre de una variable, las instancias conservan su valor', () => {
  const instances = [{ id: 'u', env: [{ name: 'A', value: '1', type: 'num' }] }, { id: 'v', env: [{ name: 'A', value: '2', type: 'num' }, { name: 'B', value: '3', type: 'num' }] }];
  const to = (name) => [...renamed(instances, 'A', name).values()].map(({ env }) => env.map((variable) => variable.name).join());
  assert.deepEqual(to('C'), ['C', 'C,B']);
  // Si ya tiene una con ese nombre, o no hay nombre, se queda como estaba.
  assert.deepEqual(to('B'), ['B', 'A,B']);
  assert.deepEqual(to(''), ['A', 'A,B']);
});

test('los avisos y las etiquetas de las variables de un subflujo', () => {
  const find = (id) => (id === 'b1' ? {} : undefined);
  assert.match(valueProblem({ type: 'cred' }, find), /no puede usarla en un subflujo/);
  assert.match(valueProblem({ type: 'jsonata', value: '1' }, find), /no deja desplegar/);
  assert.equal(valueProblem({ type: 'mqtt-broker', value: 'b1' }, find), '');
  assert.equal(valueProblem({ type: 'mqtt-broker', value: '${B}' }, find), '');
  assert.match(valueProblem({ type: 'mqtt-broker', value: 'b2' }, find), /ya no existe/);
  assert.match(valueProblem({ type: 'num', value: 'x' }, find), /No es un número/);
  assert.match(nameProblem([{ name: 'NR_SUBFLOW_NAME' }], 0, true), /Es de serie/);
  assert.deepEqual([{ name: 'A' }, { name: 'A', ui: { label: { 'en-US': 'Limit' } } }, { name: 'A', ui: { label: { 'en-US': 'Limit', es: 'Límite' } } }, { name: 'A', ui: { label: {} } }].map(labelOf),
    ['A', 'Limit', 'Límite', 'A']);
});

test('importar un subflujo da ids nuevos también a los de su entrada, sus salidas y su estado', () => {
  const it = model();
  const broker = { id: 'bro', type: 'mqtt-broker', name: 'B' };
  const template = { ...SUBFLOW[0], env: [{ name: 'B', type: 'mqtt-broker', value: 'bro', ui: { type: 'conf-types' } }, { name: 'T', type: 'str', value: 'bro' }] };
  const use = { ...SUBFLOW[4], env: [{ name: 'B', type: 'mqtt-broker', value: 'bro' }] };
  const [drawn] = it.import([template, SUBFLOW[1], SUBFLOW[2], broker, use], 't', 20);
  const sub = it.subflows()[0];
  const inner = it.nodes.filter((n) => n.z === sub.id);
  const { id: b } = it.nodes.find((n) => n.type === 'mqtt-broker');
  assert.equal(it.get(drawn).type, `subflow:${sub.id}`);
  assert.ok(sub.id !== 's' && b !== 'bro');
  const [f, g] = inner.map(({ id }) => id);
  assert.deepEqual([sub.in[0].wires, sub.out.map((end) => end.wires), sub.status.wires],
    [[{ id: f }], [[{ id: f, port: 1 }, { id: sub.id, port: 0 }], [{ id: g, port: 0 }]], [{ id: f, port: 0 }]]);
  assert.deepEqual([sub.env.map(({ value }) => value), it.get(drawn).env[0].value], [[b, 'bro'], b]);
});

/** «Fuera» usa «Medir»; `v` es una instancia de «Fuera». */
const NESTED = [...SUBFLOW, { id: 'o', type: 'subflow', name: 'Fuera', in: [{ x: 1, y: 1, wires: [{ id: 'u3' }] }], out: [] },
  { ...node('u3', [[], []]), type: 'subflow:s', z: 'o' }, { ...node('v', [[]]), type: 'subflow:o' }];

test('copiar una instancia lleva su subflujo y los de dentro, y pegarla donde ya está no duplica nada', () => {
  const it = model(...NESTED);
  const copied = JSON.parse(it.export(['v']));
  assert.deepEqual(copied.map(({ id }) => id).sort(), ['f', 'g', 'o', 's', 'u3', 'v']);
  const report = {};
  const [pasted] = it.import(copied, 't', 20, report);
  assert.equal(it.nodes.length, NESTED.length + 2);
  assert.equal(it.get(pasted).type, 'subflow:o');
  assert.deepEqual(report, { added: [], reused: ['Medir', 'Fuera'], changed: [] });

  // En otro sitio, entero; la segunda vez, el que se trajo la primera.
  const other = model();
  other.import(copied, 't', 20);
  assert.deepEqual([other.nodes.length, other.subflows().length], [7, 2]);
  other.import(copied, 't', 40, report);
  assert.deepEqual([other.nodes.length, report.reused.length], [8, 2]);
  const outer = other.subflows().find(({ name }) => name === 'Fuera');
  assert.equal(other.get(outer.in[0].wires[0].id).type, `subflow:${other.subflows().find(({ name }) => name === 'Medir').id}`);
  assert.equal(other.nodes.filter((n) => n.z === 't').length, 2);
});

test('un subflujo distinto con el mismo id no se pisa: se importa aparte, y el que lo contiene también', () => {
  const it = model(...NESTED);
  const copied = JSON.parse(it.export(['v']));
  it.update('f', { func: 'return null;' });
  const before = it.nodes;
  const report = {};
  const [pasted] = it.import(copied, 't', 20, report);
  assert.deepEqual(report.changed.sort(), ['Fuera', 'Medir']);
  assert.ok(before.every((n) => it.nodes.includes(n)));
  const outer = it.get(pasted).type.slice(8);
  const inner = it.nodes.find((n) => n.z === outer).type.slice(8);
  assert.ok(outer !== 'o' && inner !== 's');
  assert.equal(it.nodes.filter((n) => n.z === inner).length, 2);
  // Pegarlo otra vez usa esa copia.
  it.import(copied, 't', 40, report);
  assert.deepEqual([report.added, it.subflows().length], [[], 4]);
  it.undo();
  it.undo();
  assert.equal(it.nodes, before);
});

test('convertir en subflujo deja una instancia con los mismos cables', () => {
  const it = model(node('a', [['b']]), { ...node('a2', [['b']]), y: 300 }, { ...node('b', [['c', 'x'], ['y']]), x: 400 }, { ...node('c', [['x', 'y']]), x: 600, y: 200 },
    { ...node('x', [[]]), x: 900 }, { ...node('y', [[]]), x: 900, y: 300 });
  const { id, broken } = it.convert(['b', 'c']);
  const instance = it.get(id);
  const [sub] = it.subflows();
  assert.deepEqual(broken, []);
  assert.deepEqual([get(it, 'a').wires, get(it, 'a2').wires, instance.wires], [[[id]], [[id]], [['x'], ['y'], ['x', 'y']]]);
  assert.deepEqual([sub.name, sub.in[0].wires, sub.out.map((end) => end.wires)], ['Subflujo 1', [{ id: 'b' }], [[{ id: 'b', port: 0 }], [{ id: 'b', port: 1 }], [{ id: 'c', port: 0 }]]]);
  assert.deepEqual([get(it, 'b').z, get(it, 'b').wires, get(it, 'c').wires], [sub.id, [['c'], []], [[]]]);
  // Las posiciones se conservan; la entrada, a la izquierda, y las salidas, a la derecha y sin pisarse.
  assert.deepEqual([get(it, 'c').x - get(it, 'b').x, get(it, 'c').y - get(it, 'b').y], [200, 100]);
  assert.ok(sub.in[0].x < get(it, 'b').x && sub.out.every(({ x }) => x > get(it, 'c').x) && sub.out[1].y - sub.out[0].y >= 40);
  it.undo();
  assert.equal(it.changes(), 0);

  // Lo que llega a dos nodos no cabe en una entrada, y no cambia nada.
  const before = it.nodes;
  assert.throws(() => it.convert(['b', 'x']), /solo tiene una entrada/);
  assert.throws(() => it.convert([]), /no hay nodos/);
  assert.equal(it.nodes, before);
});

test('convertir dentro de un grupo, de otro subflujo y con enlaces', () => {
  const it = model({ id: 'gr', type: 'group', z: 't', nodes: ['a', 'b'], x: 0, y: 0, w: 0, h: 0 }, node('a', [['b']], { g: 'gr' }), node('b', [[]], { g: 'gr' }));
  const { id } = it.convert(['b']);
  assert.deepEqual([get(it, 'gr').nodes, it.get(id).g, 'g' in get(it, 'b')], [['a', id], 'gr', false]);
  it.undo();
  // El grupo entero pasa dentro.
  it.convert(['gr']);
  const [sub] = it.subflows();
  assert.deepEqual([get(it, 'gr').z, get(it, 'a').g, get(it, 'gr').nodes, sub.in, sub.out], [sub.id, 'gr', ['a', 'b'], [], []]);

  const nested = model(...SUBFLOW);
  const made = nested.convert(['f']);
  const outer = get(nested, 's');
  assert.deepEqual([outer.in[0].wires, outer.out[0].wires, outer.status.wires, nested.get(made.id).wires],
    [[{ id: made.id }], [{ id: made.id, port: 1 }, { id: 's', port: 0 }], [{ id: made.id, port: 0 }], [['g'], []]]);
  assert.throws(() => nested.convert(['g', 's:out:0']), /no van en grupos|entrada y las salidas/);

  const linked = model({ ...node('li', [['k']]), type: 'link in', name: 'entra', links: ['lo'] }, { ...node('lo'), type: 'link out', links: ['li'] },
    { ...node('k', [[]]), func: 'flow.set("x", 1);' }, { ...node('ca', [[]]), type: 'catch', name: 'mal', scope: ['k'] });
  const { broken } = linked.convert(['li', 'k']);
  assert.deepEqual([get(linked, 'li').links, get(linked, 'lo').links, get(linked, 'ca').scope], [[], [], ['k']]);
  assert.equal(broken.length, 4);
  assert.match(broken.join(), /enlaces de «entra».*contexto flow de «function»/);
});
