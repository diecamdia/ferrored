// Los paneles: `ui-base` (el panel), `ui-page`, `ui-group` y `ui-theme` son
// nodos de configuración, que no están en el lienzo. Aquí se crean, se ordenan
// y se borran, y se dibuja el árbol con lo que hay en cada uno.

import { h } from './dom.js';
import { newId } from './model.js';

/** En qué campo dice cada tipo dentro de qué está; los demás `ui-*`, en `group`. */
const PARENT = { 'ui-page': 'ui', 'ui-link': 'ui', 'ui-group': 'page', 'ui-spacer': 'group', 'ui-base': null, 'ui-theme': null };
/** Los widgets que no están en un grupo, sino en el panel entero. */
const FLOATING = { 'ui-notification': 'ui', 'ui-control': 'ui', 'ui-event': 'ui' };
const CHILD = { 'ui-base': 'ui-page', 'ui-page': 'ui-group', 'ui-group': 'ui-spacer' };
const NAMES = { 'ui-base': 'Panel', 'ui-page': 'Página', 'ui-link': 'Enlace', 'ui-group': 'Grupo', 'ui-spacer': 'Hueco', 'ui-theme': 'Tema' };

/** Los iconos que pinta ferrored (`panel/js/icons.js`). */
export const ICONS = [
  ['alert', 'Aviso'], ['arrow-down', 'Flecha abajo'], ['arrow-left', 'Flecha izquierda'], ['arrow-right', 'Flecha derecha'],
  ['arrow-up', 'Flecha arriba'], ['bell', 'Campana'], ['check', 'Visto'], ['close', 'Aspa'], ['fire', 'Fuego'], ['home', 'Casa'],
  ['lightbulb', 'Bombilla'], ['lock', 'Candado'], ['minus', 'Menos'], ['pause', 'Pausa'], ['play', 'Marcha'], ['plus', 'Más'],
  ['power', 'Encendido'], ['refresh', 'Recargar'], ['stop', 'Parada'], ['thermometer', 'Termómetro'], ['water', 'Gota'],
];

export const isPanelNode = (node) => Boolean(node?.type.startsWith('ui-'));
export const isPanelConfig = (node) => Object.hasOwn(PARENT, node?.type ?? '');

/** El campo que dice en qué está un nodo de panel; `null` si no está en ninguno. */
const parentField = (node) => (isPanelConfig(node) ? PARENT[node.type] : FLOATING[node.type] ?? 'group');

/** El nodo en el que está otro, si existe y es del tipo que toca. */
function parentOf(model, node) {
  const field = parentField(node);
  const parent = field && model.get(node[field]);
  const type = { ui: 'ui-base', page: 'ui-page', group: 'ui-group' }[field];
  return parent?.type === type ? parent : null;
}

/** Lo que hay dentro de un nodo, en el orden en que sale en el panel. */
export function children(model, parent) {
  const order = (node) => Number(node.order) || 0;
  return model.nodes
    .filter((node) => isPanelNode(node) && parentOf(model, node) === parent)
    .sort((a, b) => order(a) - order(b) || (a.id < b.id ? -1 : 1));
}

/** Todo lo que cuelga de un nodo, a cualquier profundidad. */
export function descendants(model, parent) {
  return children(model, parent).flatMap((node) => [node, ...descendants(model, node)]);
}

/** El orden para que algo nuevo quede el último de `parent`. */
export function lastOrder(model, parent) {
  return Math.max(0, ...children(model, parent).map((node) => Number(node.order) || 0)) + 1;
}

/** «Página › Grupo», y delante el panel si hay más de uno. */
export function title(model, node) {
  const several = model.nodes.filter((other) => other.type === 'ui-base').length > 1;
  const names = [];
  for (let at = node; at; at = parentOf(model, at)) {
    if (at.type === 'ui-base' && !several && at !== node) break;
    names.unshift(at.name || NAMES[at.type]);
  }
  return names.join(' › ');
}

/** Los nodos de un tipo que se pueden elegir, en el orden del árbol. */
export function choices(model, type) {
  const tops = model.nodes.filter((node) => node.type === 'ui-base');
  // Un widget cualquiera: todo lo que un `ui-control` puede enseñar o esconder.
  if (type === 'widget') return tops.flatMap((base) => descendants(model, base)).filter((node) => !isPanelConfig(node) && !FLOATING[node.type]);
  if (type === 'window') return choices(model, 'ui-group').filter((node) => node.groupType === 'dialog');
  const placed = tops.flatMap((base) => [base, ...descendants(model, base)]).filter((node) => node.type === type);
  return [...new Set([...placed, ...model.nodes.filter((node) => node.type === type)])];
}

/** Las pestañas que se pueden elegir: su página, su id y su nombre. */
export function tabsOf(model, page = null) {
  return choices(model, 'ui-page').filter((node) => node.layout === 'tabs' && (!page || node.id === page))
    .flatMap((node) => (node.tabs ?? []).map((tab) => ({ page: node, id: tab.id, name: tab.name || tab.id })));
}

/** Un nombre o una ruta que no usa nadie: «Página 2», «/pagina2». */
function free(used, make) {
  let number = 1;
  while (used.includes(make(number))) number++;
  return make(number);
}

/**
 * Los nodos que hay que añadir para tener uno nuevo de un tipo; el pedido va
 * el último. Si no se dice en qué va y no hay dónde, se crea también.
 */
export function build(model, catalog, type, parent = null) {
  const field = PARENT[type];
  const existing = (kind) => model.nodes.filter((node) => node.type === kind);
  const before = [];
  if (field && !parent) {
    const kind = field === 'ui' ? 'ui-base' : 'ui-page';
    parent = choices(model, kind).at(-1) ?? null;
    if (!parent) {
      before.push(...build(model, catalog, kind));
      parent = before.at(-1);
    }
  }
  const patch = {};
  if (field) Object.assign(patch, { [field]: parent.id, order: lastOrder(model, parent) });
  const named = existing(type).map((node) => node.name);
  patch.name = named.length ? free(named, (n) => (n === 1 ? NAMES[type] : `${NAMES[type]} ${n}`)) : NAMES[type];
  if (type === 'ui-base') patch.path = free(existing(type).map((node) => node.path), (n) => (n === 1 ? '/dashboard' : `/dashboard${n}`));
  if (type === 'ui-page') {
    patch.path = free(children(model, parent).map((node) => node.path), (n) => `/pagina${n}`);
    // Dashboard 2 necesita un tema; ferrored, no.
    let theme = existing('ui-theme')[0];
    if (!theme) before.push(theme = build(model, catalog, 'ui-theme')[0]);
    patch.theme = theme.id;
  }
  return [...before, catalog.createConfig(type, newId(), patch)];
}

/**
 * Pone un widget nuevo en un grupo: el del último widget de su pestaña o, si no
 * hay, el último grupo. Devuelve el widget y los nodos que ha hecho falta crear.
 */
export function place(model, catalog, widget) {
  if (FLOATING[widget.type]) {
    const created = choices(model, 'ui-base').length ? [] : build(model, catalog, 'ui-group');
    const base = choices(model, 'ui-base').at(-1) ?? created.find((node) => node.type === 'ui-base');
    return { widget: { ...widget, [FLOATING[widget.type]]: base.id }, created };
  }
  const groupOf = (node) => (isPanelNode(node) && !isPanelConfig(node) && !FLOATING[node.type] ? parentOf(model, node) : null);
  const neighbour = model.nodes.findLast((node) => node.z === widget.z && groupOf(node));
  let group = neighbour ? groupOf(neighbour) : choices(model, 'ui-group').at(-1);
  const created = group ? [] : build(model, catalog, 'ui-group');
  group ??= created.at(-1);
  return { widget: { ...widget, group: group.id, order: lastOrder(model, group) }, created };
}

/** Sube (-1) o baja (1) un nodo entre los que están con él. */
export function reorder(model, node, step) {
  const siblings = children(model, parentOf(model, node)).filter((other) => !FLOATING[other.type]);
  const from = siblings.findIndex(({ id }) => id === node.id);
  if (!siblings[from + step]) return;
  [siblings[from], siblings[from + step]] = [siblings[from + step], siblings[from]];
  model.updateAll(new Map(siblings.map(({ id }, i) => [id, { order: i + 1 }])));
}

/** La dirección de un panel o de una página, si está en el mismo puerto. */
function address(model, node) {
  const base = node.type === 'ui-page' ? parentOf(model, node) : node;
  const parts = [base?.path || '/dashboard', node.type === 'ui-page' ? node.path : ''];
  return `/${parts.join('/').split('/').filter(Boolean).join('/')}`;
}

/**
 * El árbol de los paneles. `open(id)` enseña el formulario de un nodo,
 * `add(tipo, padre)` crea uno y `move(nodo, paso)` lo cambia de orden.
 */
export function tree(model, catalog, { open, add, move }) {
  const editable = !model.readOnly;
  const icon = (text, label, disabled, onclick) => h('button', { type: 'button', className: 'icono', title: label, ariaLabel: label, disabled, onclick }, text);
  const adder = (type, parent, text) => editable && h('button', { type: 'button', className: 'anadir', onclick: () => add(type, parent) }, text);

  /** Dónde sale un grupo, si no es sin más en su página. */
  const whereabouts = (group) => (group.groupType === 'dialog' ? 'ventana'
    : tabsOf(model, group.page).find(({ id }) => id === group.tab)?.name ?? '');
  const row = (node, siblings) => {
    const name = catalog.label(node, model);
    const at = siblings?.indexOf(node) ?? -1;
    const link = catalog.mounted && ['ui-base', 'ui-page'].includes(node.type)
      && h('a', { href: address(model, node), target: '_blank', rel: 'noopener', title: `Abrir ${address(model, node)}` }, 'Abrir');
    return h('div', { className: `rama ${node.type}` }, ...[
      h('button', { type: 'button', className: 'nombre', onclick: () => open(node.id) }, name),
      h('small', {}, !isPanelConfig(node) ? node.type.slice(3) : node.type === 'ui-group' ? whereabouts(node) : ''),
      link,
      editable && at >= 0 && icon('↑', `Subir ${name}`, at === 0, () => move(node, -1)),
      editable && at >= 0 && icon('↓', `Bajar ${name}`, at === siblings.length - 1, () => move(node, 1)),
    ].filter(Boolean));
  };
  const branch = (parent) => {
    const inside = children(model, parent);
    const next = CHILD[parent.type];
    const ordered = inside.filter((node) => !FLOATING[node.type]);
    const floating = inside.filter((node) => FLOATING[node.type]);
    const items = [...ordered, ...floating].map((node) => h('li', {}, row(node, FLOATING[node.type] ? undefined : ordered), ...branch(node)));
    const more = next && adder(next, parent, `+ ${NAMES[next]}`);
    const link = parent.type === 'ui-base' && adder('ui-link', parent, '+ Enlace');
    if (parent.type === 'ui-group' && !items.length) return [h('p', { className: 'nada' }, 'Vacío: añade widgets desde la paleta.')];
    return [items.length ? h('ul', {}, items) : null, more, link].filter(Boolean);
  };

  const of = (type) => model.nodes.filter((node) => node.type === type);
  const bases = of('ui-base');
  const themes = of('ui-theme');
  const lost = model.nodes.filter((node) => isPanelNode(node) && parentField(node) && !parentOf(model, node));
  return [
    h('h2', {}, 'Paneles'),
    h('p', { className: 'ayuda' }, bases.length
      ? 'Páginas web para ver y mandar sobre los flujos. Pulsa un nombre para cambiarlo.'
      : 'Páginas web para ver y mandar sobre los flujos. Se crea uno al añadir un widget de «Paneles» de la paleta, o aquí.'),
    h('div', { className: 'arbol' }, ...[
      bases.length && h('ul', {}, bases.map((base) => h('li', {}, row(base), ...branch(base)))),
      adder('ui-base', null, '+ Panel'),
      lost.length && h('h2', {}, 'Sin sitio'),
      lost.length && h('p', { className: 'ayuda' }, 'No están en ningún grupo o página que exista: hasta que lo estén no se puede desplegar.'),
      lost.length && h('ul', {}, lost.map((node) => h('li', {}, row(node)))),
      (bases.length || themes.length) && h('h2', {}, 'Temas'),
      themes.length && h('ul', {}, themes.map((theme) => h('li', {}, row(theme)))),
      (bases.length || themes.length) && adder('ui-theme', null, '+ Tema'),
    ].filter(Boolean)),
  ];
}
