// El flujo que se está editando. No toca la página: se prueba con Node.js.
//
// Los nodos son los objetos de flows.json tal como llegan y nunca se modifican:
// cada cambio crea objetos nuevos y deja los demás iguales. Así, deshacer es
// volver a la lista anterior, saber qué hay que repintar es comparar
// referencias y lo que el diseñador no entiende sale como entró.

import {
  contents, endsOf, instanceType, isTemplate, mapEnds, matchTemplates, remapEnv, reorderPorts, rewire, setWire, templateOf, unwire, unwireInput,
} from './subflows.js';

const UNDO_LIMIT = 200;
/** Cambios seguidos del mismo campo en menos tiempo cuentan como uno (ms). */
const MERGE_TIME = 1000;

/** Un id como los de Node-RED: 16 cifras hexadecimales. */
export function newId() {
  return Array.from(crypto.getRandomValues(new Uint8Array(8)), (b) => b.toString(16).padStart(2, '0')).join('');
}

/** Los dos extremos de un enlace, que se apuntan el uno al otro en `links`. */
const OTHER_END = { 'link in': 'link out', 'link out': 'link in' };

const same = (a, b) => a === b || JSON.stringify(a) === JSON.stringify(b);

/** Quita de `wires` los cables hacia los ids de `gone`; el mismo array si no hay. */
function withoutTargets(wires, gone) {
  if (!wires?.some((port) => port.some((id) => gone.has(id)))) return wires;
  return wires.map((port) => port.filter((id) => !gone.has(id)));
}

const isGroup = (node) => node?.type === 'group';

/**
 * Qué hay en cada grupo: `parent`, de id a id de su grupo, e `inside`, de grupo
 * a los ids de dentro. Un fichero puede traer referencias rotas: manda el `g` de
 * cada nodo y, si no vale, el `nodes` del grupo. Lo que no exista, sea de otra
 * pestaña o forme un ciclo no cuenta.
 */
function findGroups(nodes, index) {
  const parent = new Map();
  const inside = new Map(nodes.filter(isGroup).map((group) => [group.id, []]));
  const join = (node, group) => {
    if (!node || !inside.has(group) || index.get(group).z !== node.z || parent.has(node.id) || typeof node.x !== 'number') return;
    for (let up = group; up !== undefined; up = parent.get(up)) if (up === node.id) return;
    parent.set(node.id, group);
  };
  if (!inside.size) return { parent, inside };
  for (const node of nodes) if (node.g) join(node, node.g);
  for (const group of nodes.filter(isGroup)) {
    for (const id of Array.isArray(group.nodes) ? group.nodes : []) join(index.get(id), group.id);
  }
  // En el orden del grupo y, detrás, los que no nombra.
  for (const group of inside.keys()) {
    const named = index.get(group).nodes;
    for (const id of new Set(Array.isArray(named) ? named : [])) if (parent.get(id) === group) inside.get(group).push(id);
  }
  for (const [id, group] of parent) if (!inside.get(group).includes(id)) inside.get(group).push(id);
  return { parent, inside };
}

/** El mismo nodo en otro grupo, o en ninguno. */
function regroup(node, group) {
  const { g, ...rest } = node;
  return group === undefined ? rest : { ...rest, g: group };
}

export class Model {
  constructor() {
    /** Lo que ocupa un grupo, `{x, y, w, h}`. Lo pone el lienzo, que es quien mide. */
    this.fit = null;
    this.groupCache = null;
    /** Mientras varios cambios cuentan como uno. */
    this.joining = null;
    this.nodes = [];
    this.deployed = [];
    this.rev = '';
    this.readOnly = false;
    this.undoStack = [];
    this.redoStack = [];
    this.lastEdit = null;
    this.listeners = new Set();
    this.index = new Map();
  }

  /** Avisa de cada cambio en los nodos o en lo desplegado. */
  onChange(listener) {
    this.listeners.add(listener);
  }

  #set(nodes) {
    this.nodes = nodes;
    this.index = new Map(nodes.map((node) => [node.id, node]));
    for (const listener of this.listeners) listener();
  }

  /** Lo que hay desplegado en ferrored; `draft` son cambios aún sin desplegar. */
  load(nodes, rev, draft = null) {
    this.deployed = nodes;
    this.rev = rev;
    this.undoStack = draft ? [nodes] : [];
    this.redoStack = [];
    this.lastEdit = null;
    this.#set(draft ?? nodes);
  }

  /** Lo que se acaba de desplegar pasa a ser la referencia. */
  markDeployed(nodes, rev) {
    // Las credenciales ya están en ferrored: aquí no se guardan más. Las que se
    // hayan escrito mientras tanto siguen pendientes.
    const sent = new Set(nodes.map((node) => node.credentials).filter(Boolean));
    const clean = new Map();
    const strip = (node) => {
      if (!sent.has(node.credentials)) return node;
      if (!clean.has(node)) {
        const { credentials, ...rest } = node;
        clean.set(node, rest);
      }
      return clean.get(node);
    };
    const all = (list) => (sent.size ? list.map(strip) : list);
    this.undoStack = this.undoStack.map(all);
    this.redoStack = this.redoStack.map(all);
    const now = all(this.nodes);
    this.deployed = nodes === this.nodes ? now : all(nodes);
    this.rev = rev;
    this.#set(now);
  }

  /** Un nodo o un extremo (entrada o salida) de un subflujo. */
  get(id) {
    return this.index.get(id) ?? this.#ends().get(id);
  }

  tabs() {
    return this.nodes.filter((node) => node.type === 'tab');
  }

  /** Lo que se dibuja en una pestaña. */
  inTab(tab) {
    return this.nodes.filter((node) => node.z === tab && typeof node.x === 'number');
  }

  // ------------------------------------------------------------- Subflujos

  subflows() {
    return this.nodes.filter(isTemplate);
  }

  /** Los extremos de todos los subflujos, por su id. */
  #ends() {
    if (this.endCache?.nodes !== this.nodes) {
      this.endCache = { nodes: this.nodes, ends: new Map(this.subflows().flatMap(endsOf).map((end) => [end.id, end])) };
    }
    return this.endCache.ends;
  }

  /** La entrada y las salidas del subflujo abierto; de una pestaña, nada. */
  endsIn(tab) {
    return endsOf(this.index.get(tab));
  }

  /** Los cables de una pestaña o de un subflujo: `{from, port, to}`. */
  cables(tab) {
    const ends = this.endsIn(tab);
    const cables = [...this.inTab(tab), ...ends].flatMap(({ id, wires }) => (wires ?? []).flatMap((targets, port) => targets.map((to) => ({ from: id, port, to }))));
    return [...cables, ...ends.flatMap(({ id, from }) => from.map((source) => ({ ...source, to: id })))];
  }

  /** Cuántos puertos de salida de un nodo usan las salidas de su subflujo. */
  portsToEnds({ id, z }) {
    return Math.max(0, ...this.endsIn(z).flatMap(({ from }) => from).filter((source) => source.from === id).map(({ port }) => port + 1));
  }

  /** Si a un nodo le llega o le sale algún cable. */
  isWired({ id, z }) {
    return this.cables(z).some(({ from, to }) => from === id || to === id);
  }

  instances(subflow) {
    return this.nodes.filter((node) => node.type === instanceType(subflow));
  }

  /** Por qué no se puede poner una instancia de un subflujo en `z`, o `''`. */
  loops(subflow, z) {
    if (subflow === z) return 'un subflujo no puede estar dentro de sí mismo';
    if (!isTemplate(this.index.get(z)) || !contents(this.nodes, subflow).has(z)) return '';
    return `«${this.index.get(subflow)?.name ?? ''}» ya contiene a «${this.index.get(z).name ?? ''}», y se contendría a sí mismo`;
  }

  /** Crea un subflujo vacío y devuelve su id. Como en Node-RED, nace sin entrada ni salidas. */
  createSubflow() {
    const subflow = this.#newSubflow();
    this.commit([...this.nodes, subflow]);
    return subflow.id;
  }

  #newSubflow() {
    const used = this.subflows().map(({ name }) => Number(/^Subflujo (\d+)$/.exec(name ?? '')?.[1] ?? 0));
    return { id: newId(), type: 'subflow', name: `Subflujo ${Math.max(0, ...used) + 1}`, info: '', in: [], out: [] };
  }

  /**
   * Mete nodos en un subflujo nuevo y deja en su sitio una instancia con los
   * mismos cables. `size` da la anchura de un nodo. Devuelve el id de la
   * instancia y, en `broken`, lo que deja de funcionar. Como en Node-RED, los
   * enlaces que cruzan el borde se quitan y los ámbitos se quedan como estaban.
   */
  convert(ids, size = () => ({ w: 100 })) {
    if ([...ids].some((id) => this.get(id)?.side)) throw new Error('la entrada y las salidas de este subflujo se quedan en él: elige solo nodos');
    const top = this.#level(ids);
    const { z } = top[0];
    const moved = this.expand(top.map(({ id }) => id));
    const nodes = [...moved].map((id) => this.index.get(id)).filter((node) => !isGroup(node));
    if (!nodes.length) throw new Error('no hay nodos elegidos');
    const cables = this.cables(z);
    const entries = [...new Set(cables.filter(({ from, to }) => !moved.has(from) && moved.has(to)).map(({ to }) => to))];
    if (entries.length > 1) {
      throw new Error(`llegan cables de fuera a ${entries.length} nodos distintos, y un subflujo solo tiene una entrada. Haz que lleguen todos a uno, por ejemplo con un nodo delante`);
    }
    const exits = [...new Map(cables.filter(({ from, to }) => moved.has(from) && !moved.has(to)).map(({ from, port }) => [`${from}/${port}`, { id: from, port }])).values()]
      .sort((a, b) => this.index.get(a.id).y - this.index.get(b.id).y || a.port - b.port);
    const exit = (id, port) => exits.findIndex((other) => other.id === id && other.port === port);

    const grid = (value) => Math.round(value / 20) * 20;
    const left = Math.min(...nodes.map((node) => node.x - size(node).w / 2));
    const right = Math.max(...nodes.map((node) => node.x + size(node).w / 2));
    const ys = nodes.map(({ y }) => y);
    // Con la entrada a la izquierda y las salidas a la derecha, desde arriba.
    const shift = { x: 200 - grid(left), y: 80 - grid(Math.min(...ys)) };
    const subflow = this.#newSubflow();
    subflow.in = entries.map((id) => ({ x: 80, y: this.index.get(id).y + shift.y, wires: [{ id }] }));
    let last = -Infinity;
    subflow.out = exits.map((source) => {
      last = Math.max(last + 40, this.index.get(source.id).y + shift.y);
      return { x: grid(right) + shift.x + 120, y: last, wires: [source] };
    });
    const parent = this.parentOf(top[0].id);
    const instance = { id: newId(), type: instanceType(subflow.id), z, ...(parent === undefined ? {} : { g: parent }), name: '', env: [],
      x: grid((left + right) / 2), y: grid((Math.min(...ys) + Math.max(...ys)) / 2),
      wires: exits.map(({ id, port }) => cables.filter((cable) => cable.from === id && cable.port === port && !moved.has(cable.to) && this.index.has(cable.to)).map(({ to }) => to)) };

    const broken = new Set();
    const name = (node) => `«${node.name || node.type}»`;
    const outside = this.nodes.filter((node) => !moved.has(node.id));
    const gone = new Set(outside.map(({ id }) => id));
    const unlink = (node, lost) => {
      if (!OTHER_END[node.type] && node.type !== 'link call') return node;
      if (!node.links?.some((id) => lost.has(id))) return node;
      broken.add(`los enlaces de ${name(node)}`);
      return { ...node, links: node.links.filter((id) => !lost.has(id)) };
    };
    const listens = (node, lost) => {
      if (['catch', 'status', 'complete'].includes(node.type) && Array.isArray(node.scope) && node.scope.some((id) => lost.has(id))) broken.add(`${name(node)}, que escuchaba a nodos del otro lado`);
    };
    const inner = [...moved].map((id) => {
      let node = { ...this.index.get(id), z: subflow.id };
      if (top.some((other) => other.id === id)) node = regroup(node);
      node.x += shift.x;
      node.y += shift.y;
      if (node.wires) node.wires = withoutTargets(node.wires, gone);
      listens(node, gone);
      if (['catch', 'status'].includes(node.type) && !Array.isArray(node.scope) && outside.some((other) => other.z === z && typeof other.x === 'number')) broken.add(`${name(node)}, que ahora solo escucha a los nodos de dentro`);
      if (/\bflow\.(get|set|keys)\b|"flow"/.test(JSON.stringify(node).replaceAll('\\"', '"'))) broken.add(`el contexto flow de ${name(node)}, que ahora es el del subflujo`);
      return unlink(node, gone);
    });
    const kept = outside.map((node) => {
      if (node.id === z && isTemplate(node)) {
        return rewire(node, (wire, side) => {
          if (!moved.has(wire.id)) return wire;
          return side === 'in' ? { ...wire, id: instance.id } : { ...wire, id: instance.id, port: exit(wire.id, Number(wire.port) || 0) };
        });
      }
      listens(node, moved);
      let next = unlink(node, moved);
      if (node.wires?.some((port) => port.some((id) => moved.has(id)))) {
        next = { ...next, wires: node.wires.map((port) => [...new Set(port.map((id) => (moved.has(id) ? instance.id : id)))]) };
      }
      if (node.id === parent) next = { ...next, nodes: [...this.inside(parent).filter((id) => !moved.has(id)), instance.id] };
      return next;
    });
    this.commit([...kept, instance, subflow, ...inner], null, moved);
    return { id: instance.id, broken: [...broken] };
  }

  /**
   * Cambia los extremos de un subflujo. `input` y `status` dicen si los hay y
   * `order`, qué salidas: las posiciones antiguas en su orden nuevo (`null`, una
   * nueva). Los que se crean se ponen en `at`. Los cables de las instancias
   * siguen a su salida.
   */
  setEnds(id, { input, order, status }, at = {}) {
    const template = this.index.get(id);
    const before = { in: Array.isArray(template.in) ? template.in : [], out: Array.isArray(template.out) ? template.out : [] };
    const fresh = (side) => ({ x: 0, y: 0, ...at[side], wires: [] });
    const next = { ...template };
    if (input === true && !before.in.length) next.in = [fresh('in')];
    if (input === false) next.in = [];
    if (order) next.out = order.map((old) => (old === null ? fresh('out') : before.out[old]));
    if (status === true && !template.status) next.status = fresh('status');
    if (status === false) delete next.status;
    const instances = new Set(this.instances(id).map((node) => node.id));
    this.#map((old) => {
      let node = old.id === id ? next : old;
      if (isTemplate(node)) {
        // Un cable directo de la entrada a una salida se va con la entrada.
        if (node === next && input === false) node = unwire(node, new Set([id]));
        if (input === false) node = unwireInput(node, instances);
        if (order) node = reorderPorts(node, instances, order);
      }
      if (input === false) {
        const wires = withoutTargets(node.wires, instances);
        if (wires !== node.wires) node = { ...node, wires };
      }
      if (order && instances.has(node.id)) node = { ...node, wires: order.map((port) => (port === null ? [] : node.wires?.[port] ?? [])) };
      return same(node, old) ? old : node;
    });
  }

  // ---------------------------------------------------------------- Grupos

  #groups() {
    if (this.groupCache?.nodes !== this.nodes) this.groupCache = { nodes: this.nodes, ...findGroups(this.nodes, this.index) };
    return this.groupCache;
  }

  /** El id del grupo en el que está un nodo o un grupo, si está en alguno. */
  parentOf(id) {
    return this.#groups().parent.get(id);
  }

  /** Los ids que hay justo dentro de un grupo. */
  inside(group) {
    return this.#groups().inside.get(group) ?? [];
  }

  /** Cuántos grupos tiene por encima. */
  depth(id) {
    let depth = 0;
    for (let up = this.parentOf(id); up !== undefined; up = this.parentOf(up)) depth++;
    return depth;
  }

  /** Los ids dados y, de los que son grupos, también todo lo que contienen. */
  expand(ids) {
    const all = new Set();
    const visit = (id) => {
      if (all.has(id)) return;
      all.add(id);
      this.inside(id).forEach(visit);
    };
    for (const id of ids) visit(id);
    return all;
  }

  /** De los ids dados, los que no están dentro de otro de ellos. */
  outermost(ids) {
    const all = new Set(ids);
    return [...all].filter((id) => {
      for (let up = this.parentOf(id); up !== undefined; up = this.parentOf(up)) if (all.has(up)) return false;
      return true;
    });
  }

  /** Lo que se puede agrupar de una selección (`nodes`) o por qué no se puede (`problem`). */
  sameLevel(ids) {
    if ([...ids].some((id) => this.#ends().has(id))) return { problem: 'la entrada y las salidas de un subflujo no van en grupos' };
    const nodes = this.outermost(ids).map((id) => this.index.get(id)).filter((node) => typeof node?.x === 'number');
    if (!nodes.length) return { problem: 'no hay nodos elegidos' };
    if (nodes.some((node) => node.z !== nodes[0].z)) return { problem: 'no son de la misma pestaña' };
    if (nodes.some((node) => this.parentOf(node.id) !== this.parentOf(nodes[0].id))) {
      return { problem: 'unos están en un grupo y otros no, o en grupos distintos' };
    }
    return { nodes };
  }

  #level(ids) {
    const { nodes, problem } = this.sameLevel(ids);
    if (problem) throw new Error(problem);
    return nodes;
  }

  /**
   * Pone nodos en otro grupo (`undefined`, ninguno) y deja al día el `nodes` de
   * los que cambian. `added` es un grupo nuevo y `gone`, los que se quitan. Los
   * que se quedan vacíos desaparecen.
   */
  #regroup(ids, target, { added = null, gone = [] } = {}) {
    const { inside } = this.#groups();
    const members = new Map([...inside].map(([group, list]) => [group, [...list]]));
    const parent = new Map(this.#groups().parent);
    if (added) members.set(added.id, []);
    const take = (id) => {
      const list = members.get(parent.get(id));
      if (list) list.splice(list.indexOf(id), 1);
      parent.delete(id);
    };
    const put = (id, group) => {
      take(id);
      if (group === undefined) return;
      parent.set(id, group);
      members.get(group).push(id);
    };
    if (added) put(added.id, this.parentOf(ids[0]));
    for (const id of ids) put(id, target);
    const removed = new Set(gone);
    for (const id of gone) take(id);
    const empty = () => [...inside].find(([group, before]) => before.length && !removed.has(group) && !members.get(group).length);
    for (let next = empty(); next; next = empty()) {
      take(next[0]);
      removed.add(next[0]);
    }
    const all = added ? [...this.nodes, added] : this.nodes;
    this.commit(all.filter((node) => !removed.has(node.id)).map((node) => {
      let next = node;
      if (parent.get(node.id) !== this.parentOf(node.id)) next = regroup(next, parent.get(node.id));
      if (isGroup(node) && (node === added || !same(members.get(node.id), inside.get(node.id)))) next = { ...next, nodes: members.get(node.id) };
      return next;
    }));
  }

  /** Mete lo elegido en un grupo nuevo y devuelve su id. */
  group(ids) {
    const nodes = this.#level(ids);
    const group = { id: newId(), type: 'group', z: nodes[0].z, name: '', style: { label: true }, nodes: [], x: 0, y: 0, w: 0, h: 0 };
    this.#regroup(nodes.map((node) => node.id), group.id, { added: group });
    return group.id;
  }

  /** Deshace los grupos dados: lo de dentro queda donde estaba el grupo. Devuelve lo que había en ellos. */
  ungroup(ids) {
    const groups = [...ids].filter((id) => isGroup(this.index.get(id)));
    const freed = [];
    this.together(() => {
      for (const id of groups) {
        const inside = [...this.inside(id)];
        freed.push(...inside);
        this.#regroup(inside, this.parentOf(id), { gone: [id] });
      }
    });
    return freed.filter((id) => this.index.has(id));
  }

  /** Añade nodos a un grupo que ya existe. */
  addToGroup(group, ids) {
    const moving = this.expand(ids);
    if (moving.has(group)) throw new Error('un grupo no puede estar dentro de sí mismo');
    const nodes = this.#level(ids);
    if (nodes[0].z !== this.index.get(group)?.z) throw new Error('el grupo es de otra pestaña');
    this.#regroup(nodes.map((node) => node.id), group);
  }

  /** Saca nodos de su grupo: quedan en el de fuera, si lo hay. */
  removeFromGroup(ids) {
    const nodes = this.#level(ids);
    const group = this.parentOf(nodes[0].id);
    if (group === undefined) throw new Error('no están en ningún grupo');
    this.#regroup(nodes.map((node) => node.id), this.parentOf(group));
  }

  /** Varios cambios que se deshacen de una vez. */
  together(run) {
    const outer = this.joining;
    this.joining ??= { started: false };
    try { return run(); } finally { this.joining = outer; }
  }

  /**
   * Pone al día `x`, `y`, `w` y `h` de los grupos en los que ha cambiado algo. Los
   * de `moved` se han desplazado enteros y ya están bien; los demás no se tocan,
   * para que abrir un fichero de Node-RED y volver a desplegarlo no los cambie.
   */
  #fitGroups(before, moved) {
    if (!this.fit) return;
    const { inside } = this.#groups();
    const old = new Map(before.map((node) => [node.id, node]));
    const dirty = new Set();
    for (const [group, ids] of inside) {
      if (moved.has(group) && old.has(group)) continue;
      if (!old.has(group) || !same(old.get(group).nodes, this.index.get(group).nodes) || !same(old.get(group).name, this.index.get(group).name)
        || !same(old.get(group).style, this.index.get(group).style) || ids.some((id) => old.get(id) !== this.index.get(id))) dirty.add(group);
    }
    for (const group of [...dirty]) for (let up = this.parentOf(group); up !== undefined; up = this.parentOf(up)) dirty.add(up);
    if (!dirty.size) return;
    this.nodes = this.nodes.map((node) => {
      if (!dirty.has(node.id)) return node;
      const box = this.fit(node);
      return !box || Object.entries(box).every(([key, value]) => node[key] === value) ? node : { ...node, ...box };
    });
    this.index = new Map(this.nodes.map((node) => [node.id, node]));
  }

  /** Cuántos nodos y pestañas se han creado, cambiado o borrado desde el despliegue. */
  changes() {
    if (this.nodes === this.deployed) return 0;
    const before = new Map(this.deployed.map((node) => [node.id, node]));
    let count = 0;
    for (const node of this.nodes) {
      if (!before.has(node.id) || !same(before.get(node.id), node)) count++;
      before.delete(node.id);
    }
    return count + before.size;
  }

  /**
   * Aplica un cambio. Con `key`, los cambios seguidos con la misma clave
   * (escribir en un campo) se deshacen juntos.
   */
  commit(nodes, key = null, moved = new Set()) {
    if (this.readOnly || nodes === this.nodes) return;
    const now = Date.now();
    const merge = this.joining?.started || (key !== null && this.lastEdit?.key === key && now - this.lastEdit.at < MERGE_TIME);
    if (!merge) {
      this.undoStack.push(this.nodes);
      if (this.undoStack.length > UNDO_LIMIT) this.undoStack.shift();
    }
    if (this.joining) this.joining.started = true;
    this.lastEdit = { key, at: now };
    this.redoStack = [];
    const before = this.nodes;
    this.nodes = nodes;
    this.index = new Map(nodes.map((node) => [node.id, node]));
    this.#fitGroups(before, moved);
    this.#set(this.nodes);
  }

  undo() {
    if (this.readOnly || !this.undoStack.length) return;
    this.redoStack.push(this.nodes);
    this.lastEdit = null;
    this.#set(this.undoStack.pop());
  }

  redo() {
    if (this.readOnly || !this.redoStack.length) return;
    this.undoStack.push(this.nodes);
    this.lastEdit = null;
    this.#set(this.redoStack.pop());
  }

  /** Cambia varios nodos a la vez: `change(nodo)` devuelve el nuevo, o el mismo. */
  #map(change, key, moved) {
    let changed = false;
    const nodes = this.nodes.map((node) => {
      const next = change(node);
      changed ||= next !== node;
      return next;
    });
    if (changed) this.commit(nodes, key, moved);
  }

  /** Cambia campos de un nodo. */
  update(id, patch, key = null) {
    this.#map((node) => {
      if (node.id !== id || Object.entries(patch).every(([k, v]) => k in node && same(node[k], v))) return node;
      return { ...node, ...patch };
    }, key);
  }

  /** Los ids con los que está enlazado un nodo, lo diga él o el otro extremo. */
  linksOf(id) {
    const node = this.index.get(id);
    const others = this.nodes.filter((other) => other.type === OTHER_END[node.type] && other.links?.includes(id));
    return [...new Set([...node.links ?? [], ...others.map((other) => other.id)])];
  }

  /** Cambia los enlaces de un nodo (`patch.links`) también en el otro extremo. */
  setLinks(id, patch) {
    const { type } = this.index.get(id);
    this.#map((node) => {
      if (node.id === id) return { ...node, ...patch };
      if (node.type !== OTHER_END[type]) return node;
      const links = node.links ?? [];
      if (links.includes(id) === patch.links.includes(node.id)) return node;
      return { ...node, links: links.includes(id) ? links.filter((other) => other !== id) : [...links, id] };
    });
  }

  /** Cambia campos de varios nodos a la vez: `patches` va de id a cambios. */
  updateAll(patches, key = null) {
    this.#map((node) => {
      const patch = patches.get(node.id);
      if (!patch || Object.entries(patch).every(([k, v]) => k in node && same(node[k], v))) return node;
      return { ...node, ...patch };
    }, key);
  }

  /** Sustituye un nodo entero (la edición como JSON); el id no cambia. */
  replace(id, node, key = null) {
    this.#map((old) => (old.id === id && !same(old, node) ? { ...node, id } : old), key);
  }

  add(nodes) {
    this.commit([...this.nodes, ...nodes]);
  }

  /** Añade nodos y cambia, en el mismo paso, el que los va a usar. */
  addFor(id, nodes, patch) {
    this.commit([...this.nodes.map((node) => (node.id === id ? { ...node, ...patch } : node)), ...nodes]);
  }

  /** Mueve nodos y, con un grupo, todo lo que contiene. */
  move(ids, dx, dy, key = null) {
    if (!dx && !dy) return;
    const all = this.expand(ids);
    const shifted = (node) => ({ ...node, x: (Number(node.x) || 0) + dx, y: (Number(node.y) || 0) + dy });
    const ends = new Map();
    for (const id of all) {
      const end = this.#ends().get(id);
      if (end) ends.set(end.z, [...ends.get(end.z) ?? [], end]);
    }
    this.#map((node) => {
      if (ends.has(node.id)) return mapEnds(node, (end, side, i) => (ends.get(node.id).some((other) => other.side === side && other.i === i) ? shifted(end) : end));
      return all.has(node.id) && typeof node.x === 'number' ? shifted(node) : node;
    }, key, all);
  }

  /**
   * Borra nodos, cables que iban a ellos y referencias en enlaces, grupos y
   * ámbitos. Un grupo se borra con lo que contiene, y desaparece si se queda vacío.
   * Un subflujo se borra con sus instancias.
   */
  remove(ids, wires = []) {
    this.together(() => {
      this.#remove(ids, wires);
      const ends = [...ids].map((id) => this.#ends().get(id)).filter(Boolean);
      for (const z of new Set(ends.map((end) => end.z))) {
        const gone = (side, i = 0) => ends.some((end) => end.z === z && end.side === side && end.i === i);
        const template = this.index.get(z);
        // Un fichero roto puede traer más de una entrada: solo se usa la primera.
        const inputs = (template.in ?? []).filter((_, i) => !gone('in', i));
        if (inputs.length && inputs.length !== template.in.length) this.update(z, { in: inputs });
        const outputs = (template.out ?? []).map((_, i) => i);
        this.setEnds(z, {
          ...(!inputs.length && gone('in') ? { input: false } : {}), ...(gone('status') ? { status: false } : {}),
          ...(outputs.some((i) => gone('out', i)) ? { order: outputs.filter((i) => !gone('out', i)) } : {}),
        });
      }
    });
  }

  #remove(ids, wires) {
    const gone = this.expand(ids);
    for (const node of this.nodes) if (['tab', 'subflow'].includes(node.type) && gone.has(node.id)) {
      for (const inside of this.nodes) if (inside.z === node.id || templateOf(inside) === node.id) gone.add(inside.id);
    }
    const { inside } = this.#groups();
    const emptied = () => [...inside].find(([group, list]) => !gone.has(group) && list.length && list.every((id) => gone.has(id)));
    for (let next = emptied(); next; next = emptied()) gone.add(next[0]);
    const nodes = [];
    for (const node of this.nodes) {
      if (gone.has(node.id)) continue;
      let next = node;
      if (isTemplate(node)) {
        next = unwire(node, gone);
        for (const wire of wires) next = setWire(next, wire, false);
      }
      let targets = withoutTargets(node.wires, gone);
      for (const wire of wires) {
        if (wire.from !== node.id || !targets?.[wire.port]?.includes(wire.to)) continue;
        targets = targets.map((port, i) => (i === wire.port ? port.filter((id) => id !== wire.to) : port));
      }
      if (targets !== node.wires) next = { ...next, wires: targets };
      for (const field of ['links', 'scope', 'nodes']) {
        if (Array.isArray(node[field]) && node[field].some((id) => gone.has(id))) {
          next = { ...next, [field]: node[field].filter((id) => !gone.has(id)) };
        }
      }
      if (gone.has(node.theme)) next = { ...next, theme: '' };
      if (gone.has(node.g)) { next = { ...next }; delete next.g; }
      nodes.push(next);
    }
    if (nodes.length !== this.nodes.length || nodes.some((node, i) => node !== this.nodes[i])) this.commit(nodes);
  }

  static #connected(node, port, to) {
    const wires = Array.from({ length: Math.max(node.wires?.length ?? 0, port + 1) }, (_, i) => node.wires?.[i] ?? []);
    if (wires[port].includes(to)) return node;
    wires[port] = [...wires[port], to];
    return { ...node, wires };
  }

  connect(from, port, to) {
    if (this.#ends().has(from) || this.#ends().has(to)) {
      const { z } = this.get(from);
      this.#map((node) => (node.id === z ? setWire(node, { from, port, to }, true) : node));
      return;
    }
    this.#map((node) => (node.id === from ? Model.#connected(node, port, to) : node));
  }

  /** Mete un nodo (nuevo o ya existente) en medio de un cable. */
  splice(node, { from, port, to }) {
    const exists = this.index.has(node.id);
    if (this.#ends().has(from) || this.#ends().has(to)) {
      this.together(() => {
        this.commit(exists ? this.nodes.map((old) => (old.id === node.id ? node : old)) : [...this.nodes, node]);
        this.#remove([], [{ from, port, to }]);
        this.connect(from, port, node.id);
        this.connect(node.id, 0, to);
      });
      return;
    }
    const nodes = this.nodes.map((old) => {
      if (old.id === node.id) return Model.#connected(node, 0, to);
      if (old.id !== from) return old;
      const wires = old.wires.map((targets, i) =>
        (i === port ? [...new Set(targets.map((id) => (id === to ? node.id : id)))] : targets));
      return { ...old, wires };
    });
    if (!exists) nodes.push(Model.#connected(node, 0, to));
    this.commit(nodes);
  }

  /**
   * Cambia una lista que tiene una salida por elemento: los cables siguen a su
   * regla, también los que van a una salida del subflujo. `order` son las
   * posiciones antiguas en su orden nuevo (`null`, regla nueva).
   */
  updatePorts(id, patch, order) {
    this.#map((node) => {
      if (node.id === id) return { ...node, ...patch, wires: order.map((old) => (old === null ? [] : node.wires?.[old] ?? [])) };
      return isTemplate(node) ? reorderPorts(node, new Set([id]), order) : node;
    });
  }

  /**
   * Los nodos elegidos como JSON que también se puede importar en Node-RED. Las
   * instancias llevan su subflujo, con todo lo que tenga dentro.
   */
  export(ids) {
    const all = this.expand(ids);
    const templates = new Set([...all].map((id) => templateOf(this.index.get(id))).filter((id) => id !== null));
    for (const id of [...templates]) for (const inner of contents(this.nodes, id)) templates.add(inner);
    for (const node of this.nodes) if (templates.has(node.id) || templates.has(node.z)) all.add(node.id);
    return JSON.stringify(this.nodes.filter((node) => all.has(node.id)).map(({ credentials, ...node }) => {
      const parent = this.parentOf(node.id);
      return node.g && !all.has(parent) ? regroup(node) : node;
    }), null, 4);
  }

  /**
   * Mete nodos copiados o exportados, con ids nuevos. Las pestañas que traigan
   * se crean y lo demás va a `tab`, desplazado `offset`. Un nodo de
   * configuración que ya existe no se duplica, ni un subflujo igual a uno que ya
   * hay. Devuelve los ids dibujables y deja en `report` los subflujos que se han
   * añadido (`added`), los que ya estaban (`reused`) y los que existían pero eran
   * distintos y se han importado aparte (`changed`).
   */
  import(items, tab, offset = 0, report = {}) {
    if (!Array.isArray(items) || !items.every((n) => n && typeof n === 'object' && typeof n.id === 'string' && typeof n.type === 'string')) {
      throw new Error('no es una lista de nodos de Node-RED');
    }
    const drawn = (node) => typeof node.x === 'number';
    const { ids: templates, reused, changed } = matchTemplates(items, this.nodes, newId);
    const names = (chosen) => items.filter((node) => templates.has(node.id) && isTemplate(node) && chosen(node.id)).map(({ name }) => name || 'Sin nombre');
    Object.assign(report, { added: names((id) => !reused.has(id)), reused: names((id) => reused.has(id)), changed: names((id) => changed.has(id)) });
    const fresh = items.filter((node) => !reused.has(node.id) && !reused.has(node.z)
      && (drawn(node) || node.type === 'tab' || templates.has(node.id) || templates.has(node.z) || !this.index.has(node.id)));
    if (!fresh.length) return [];
    const ids = new Map([...fresh.map((node) => [node.id, newId()]), ...templates]);
    const inside = new Set(fresh.filter((node) => ['tab', 'subflow'].includes(node.type)).map((node) => node.id));
    // Los ids aparecen en campos distintos según el nodo (broker, links, scope…),
    // pero no dentro de reglas ni en lo que se escribe a mano.
    const texts = new Set(['name', 'label', 'info', 'func', 'template', 'payload']);
    const remap = (value) => {
      if (typeof value === 'string') {
        if (value.startsWith('subflow:')) return `subflow:${ids.get(value.slice(8)) ?? value.slice(8)}`;
        return ids.get(value) ?? value;
      }
      return Array.isArray(value) ? value.map(remap) : value;
    };
    const created = new Set(fresh.map(({ id }) => ids.get(id)));
    const added = fresh.map((old) => {
      let node = Object.fromEntries(Object.entries(old).map(([key, value]) => [key, texts.has(key) ? value : remap(value)]));
      if (isTemplate(node)) node = rewire(node, (wire) => (created.has(ids.get(wire.id)) ? { ...wire, id: ids.get(wire.id) } : null));
      if (Array.isArray(node.env)) node.env = remapEnv(node.env, ids);
      // Una credencial escrita a la vista en `env` va con las demás.
      const plain = Array.isArray(node.env) ? node.env.filter((variable) => variable?.type === 'cred' && variable.value) : [];
      if (plain.length) {
        node.credentials = { ...Object.fromEntries(plain.map(({ name, value }) => [name, String(value)])), ...node.credentials };
        node.env = node.env.map((variable) => (plain.includes(variable) ? { name: variable.name, type: 'cred' } : variable));
      }
      if (Array.isArray(node.wires)) node.wires = node.wires.map((port) => port.filter((id) => created.has(id)));
      if (drawn(old) && !inside.has(old.z)) {
        node.z = tab;
        node.x += offset;
        node.y += offset;
      }
      if (node.g && !created.has(node.g)) delete node.g;
      if (isGroup(node) && Array.isArray(node.nodes)) node.nodes = node.nodes.filter((id) => created.has(id));
      return node;
    });
    // Un enlace con algo que ya estaba también se apunta en ese extremo.
    const ends = (node) => added.filter((other) => OTHER_END[other.type] === node.type && other.links?.includes(node.id)).map((other) => other.id);
    const nodes = this.nodes.map((node) => {
      const links = OTHER_END[node.type] ? ends(node) : [];
      return links.length ? { ...node, links: [...node.links ?? [], ...links] } : node;
    });
    const all = [...nodes, ...added];
    const loop = added.find((node) => templateOf(node) !== null && (templateOf(node) === node.z || contents(all, templateOf(node)).has(node.z)));
    if (loop) throw new Error('un subflujo quedaría dentro de sí mismo');
    this.commit(all);
    return this.outermost(added.filter((node) => drawn(node) && node.z === tab).map((node) => node.id));
  }
}
