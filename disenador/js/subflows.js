// Los subflujos en el modelo. La plantilla (nodo `subflow`) lleva dentro su
// entrada, sus salidas y la de estado, con sus cables: aquí se convierten en
// «extremos», que el lienzo dibuja, mueve y cablea como si fueran nodos. No
// toca la página: se prueba con Node.js.

const TYPE = 'subflow:';

export const isTemplate = (node) => node?.type === 'subflow';

/** El id de la plantilla de una instancia; `null` si el nodo no lo es. */
export const templateOf = (node) => (typeof node?.type === 'string' && node.type.startsWith(TYPE) ? node.type.slice(TYPE.length) : null);

/** El tipo de las instancias de una plantilla. */
export const instanceType = (id) => `${TYPE}${id}`;

const list = (value) => (Array.isArray(value) ? value : []);
const wiresOf = (end) => list(end?.wires).filter((wire) => typeof wire?.id === 'string');
const portOf = (wire) => Number(wire.port) || 0;

const cache = new WeakMap();

/**
 * Los extremos de una plantilla: `side` es `in`, `out` o `status`, e `i`, su
 * número. La entrada guarda a dónde va (`wires`, como un nodo) y las salidas, de
 * dónde les llega (`from`).
 */
export function endsOf(template) {
  if (!isTemplate(template)) return [];
  let ends = cache.get(template);
  if (!ends) {
    const end = (side, i, value) => ({
      id: `${template.id}:${side}${side === 'status' ? '' : `:${i}`}`, type: 'extremo', z: template.id, side, i,
      x: Number(value.x) || 0, y: Number(value.y) || 0,
      wires: side === 'in' ? [wiresOf(value).map(({ id }) => id)] : [],
      from: side === 'in' ? [] : wiresOf(value).map((wire) => (wire.id === template.id
        ? { from: `${template.id}:in:0`, port: 0 } : { from: wire.id, port: portOf(wire) })),
    });
    const valid = (value) => value && typeof value === 'object';
    ends = [
      ...list(template.in).map((value, i) => valid(value) && end('in', i, value)),
      ...list(template.out).map((value, i) => valid(value) && end('out', i, value)),
      valid(template.status) && !Array.isArray(template.status) && end('status', 0, template.status),
    ].filter(Boolean);
    cache.set(template, ends);
  }
  return ends;
}

/** Cambia cada extremo de una plantilla: `change(extremo, lado, número)` da el nuevo o el mismo. */
export function mapEnds(template, change) {
  let next = template;
  const set = (key, value) => { if (next === template) next = { ...template }; next[key] = value; };
  for (const side of ['in', 'out']) {
    const before = list(template[side]);
    const after = before.map((end, i) => (end && typeof end === 'object' ? change(end, side, i) : end));
    if (after.some((end, i) => end !== before[i])) set(side, after);
  }
  if (template.status && typeof template.status === 'object') {
    const status = change(template.status, 'status', 0);
    if (status !== template.status) set('status', status);
  }
  return next;
}

/** Cambia los cables de un extremo: `change(cable)` da el nuevo, el mismo o `null` para quitarlo. */
function mapWires(end, change) {
  const before = list(end.wires);
  const after = before.flatMap((wire) => {
    const next = wire && typeof wire === 'object' ? change(wire) : wire;
    return next === null && wire !== null ? [] : [next];
  });
  return after.length === before.length && after.every((wire, i) => wire === before[i]) ? end : { ...end, wires: after };
}

/** La plantilla sin los cables de los extremos hacia los nodos de `gone`. */
export const unwire = (template, gone) => mapEnds(template, (end) => mapWires(end, (wire) => (gone.has(wire.id) ? null : wire)));

/** La plantilla sin los cables de su entrada hacia los nodos de `gone`, que ya no la tienen. */
export const unwireInput = (template, gone) =>
  mapEnds(template, (end, side) => (side === 'in' ? mapWires(end, (wire) => (gone.has(wire.id) ? null : wire)) : end));

/** Los cables que llegan de los nodos de `ids` siguen a su puerto: `order` son los antiguos en su orden nuevo. */
export const reorderPorts = (template, ids, order) => mapEnds(template, (end, side) => (side === 'in' ? end : mapWires(end, (wire) => {
  if (!ids.has(wire.id)) return wire;
  const port = order.indexOf(portOf(wire));
  if (port === portOf(wire)) return wire;
  return port < 0 ? null : { ...wire, port };
})));

const isEnd = (template, id) => id.startsWith(`${template.id}:`) && endsOf(template).some((end) => end.id === id);

/** Pone (`on`) o quita el cable entre dos ids, si alguno es un extremo de la plantilla. */
export function setWire(template, { from, port, to }, on) {
  const source = isEnd(template, from);
  // En un cable que va directo de la entrada a una salida, lo guarda la salida.
  const [holder, wire] = isEnd(template, to)
    ? [to, { id: source ? template.id : from, port: source ? 0 : port }]
    : source ? [from, { id: to }] : [null];
  if (!holder) return template;
  const has = (other) => other?.id === wire.id && (wire.port === undefined || portOf(other) === wire.port);
  return mapEnds(template, (end, side, i) => {
    if (`${template.id}:${side}${side === 'status' ? '' : `:${i}`}` !== holder) return end;
    if (!on) return mapWires(end, (other) => (has(other) ? null : other));
    return list(end.wires).some(has) ? end : { ...end, wires: [...list(end.wires), wire] };
  });
}

/**
 * Los ids de las plantillas que hay dentro de una, a cualquier profundidad. Si
 * está ella misma, el fichero trae un ciclo.
 */
export function contents(nodes, id) {
  const inside = new Map();
  for (const node of nodes) {
    const template = templateOf(node);
    if (template !== null) inside.set(node.z, [...inside.get(node.z) ?? [], template]);
  }
  const found = new Set();
  const visit = (at) => (inside.get(at) ?? []).forEach((next) => {
    if (found.has(next)) return;
    found.add(next);
    visit(next);
  });
  visit(id);
  return found;
}

/** La plantilla con los ids de sus cables cambiados: `change(cable, lado)` da el nuevo o `null`. */
export const rewire = (template, change) => mapEnds(template, (end, side) => mapWires(end, (wire) => change(wire, side)));

/** Los tipos de variable cuyo valor no es nunca el id de un nodo de configuración. */
const PLAIN = ['str', 'num', 'bool', 'json', 'bin', 'date', 'env', 'cred', 'jsonata', 'flow', 'global', 'msg', 're'];

/** Las variables con los ids de los nodos de configuración que lleven, cambiados por los de `ids`. */
export const remapEnv = (env, ids) => env.map((variable) => (variable && !PLAIN.includes(variable.type ?? 'str') && ids.has(variable.value)
  ? { ...variable, value: ids.get(variable.value) } : variable));

/** El JSON de un nodo sin lo que no se copia, con las claves ordenadas. */
function plain(node) {
  const { credentials, ...rest } = node;
  // El tamaño de un grupo lo calcula cada editor.
  const own = node.type === 'group' ? { ...rest, x: 0, y: 0, w: 0, h: 0 } : rest;
  const sorted = (value) => (Array.isArray(value) ? value.map(sorted) : value && typeof value === 'object'
    ? Object.fromEntries(Object.keys(value).sort().map((key) => [key, sorted(value[key])])) : value);
  return JSON.stringify(sorted(own));
}

/** Una plantilla y sus nodos, sin que importen los ids: para reconocer una copia. */
function shape(template, nodes) {
  const ids = [template, ...nodes].map(({ id }) => id);
  return [template, ...nodes].map(plain).map((text) => ids.reduce((all, id, i) => all.replaceAll(JSON.stringify(id), `"#${i}"`), text)).join();
}

/**
 * Qué hacer con cada plantilla que se importa: de su id, el de la que ya hay y es
 * igual (`reused`) o uno nuevo. `changed` son las que existen pero son distintas.
 * Una con otra distinta dentro tampoco es la misma.
 */
export function matchTemplates(items, existing, newId) {
  const inside = (nodes, id) => nodes.filter((node) => node.z === id);
  const incoming = new Map(items.filter(isTemplate).map((template) => [template.id, template]));
  const there = existing.filter(isTemplate);
  const ids = new Map();
  const [reused, changed] = [new Set(), new Set()];
  const resolve = (id) => {
    if (ids.has(id) || !incoming.has(id)) return;
    const template = incoming.get(id);
    const nodes = inside(items, id);
    ids.set(id, newId());
    const own = there.find((other) => other.id === id);
    nodes.forEach((node) => { if (templateOf(node) !== null) resolve(templateOf(node)); });
    const placed = nodes.map((node) => {
      const inner = templateOf(node);
      return inner === null ? node : { ...node, type: instanceType(ids.get(inner) ?? inner) };
    });
    const all = (list) => list.map(plain).sort().join();
    let match = own && all([template, ...placed]) === all([own, ...inside(existing, id)]) ? own : null;
    match ??= there.find((other) => other.name === template.name && shape(other, inside(existing, other.id)) === shape(template, placed));
    if (match) {
      ids.set(id, match.id);
      reused.add(id);
    } else if (own) changed.add(id);
  };
  for (const id of incoming.keys()) resolve(id);
  return { ids, reused, changed };
}
