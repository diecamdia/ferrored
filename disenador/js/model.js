// El flujo que se está editando. No toca la página: se prueba con Node.js.
//
// Los nodos son los objetos de flows.json tal como llegan y nunca se modifican:
// cada cambio crea objetos nuevos y deja los demás iguales. Así, deshacer es
// volver a la lista anterior, saber qué hay que repintar es comparar
// referencias y lo que el diseñador no entiende sale como entró.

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

export class Model {
  constructor() {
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

  get(id) {
    return this.index.get(id);
  }

  tabs() {
    return this.nodes.filter((node) => node.type === 'tab');
  }

  /** Lo que se dibuja en una pestaña. */
  inTab(tab) {
    return this.nodes.filter((node) => node.z === tab && typeof node.x === 'number');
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
  commit(nodes, key = null) {
    if (this.readOnly || nodes === this.nodes) return;
    const now = Date.now();
    const merge = key !== null && this.lastEdit?.key === key && now - this.lastEdit.at < MERGE_TIME;
    if (!merge) {
      this.undoStack.push(this.nodes);
      if (this.undoStack.length > UNDO_LIMIT) this.undoStack.shift();
    }
    this.lastEdit = { key, at: now };
    this.redoStack = [];
    this.#set(nodes);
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
  #map(change, key) {
    let changed = false;
    const nodes = this.nodes.map((node) => {
      const next = change(node);
      changed ||= next !== node;
      return next;
    });
    if (changed) this.commit(nodes, key);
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
  updateAll(patches) {
    this.#map((node) => {
      const patch = patches.get(node.id);
      if (!patch || Object.entries(patch).every(([k, v]) => k in node && same(node[k], v))) return node;
      return { ...node, ...patch };
    });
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

  move(ids, dx, dy, key = null) {
    if (!dx && !dy) return;
    this.#map((node) => (ids.has(node.id) ? { ...node, x: node.x + dx, y: node.y + dy } : node), key);
  }

  /** Borra nodos, cables que iban a ellos y referencias en enlaces, grupos y ámbitos. */
  remove(ids, wires = []) {
    const gone = new Set(ids);
    for (const node of this.nodes) if (node.type === 'tab' && gone.has(node.id)) {
      for (const inside of this.nodes) if (inside.z === node.id) gone.add(inside.id);
    }
    const nodes = [];
    for (const node of this.nodes) {
      if (gone.has(node.id)) continue;
      let next = node;
      let targets = withoutTargets(node.wires, gone);
      for (const wire of wires) {
        if (wire.from !== node.id || !targets[wire.port]?.includes(wire.to)) continue;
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
    this.#map((node) => (node.id === from ? Model.#connected(node, port, to) : node));
  }

  /** Mete un nodo (nuevo o ya existente) en medio de un cable. */
  splice(node, { from, port, to }) {
    const exists = this.index.has(node.id);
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
   * regla. `order` son las posiciones antiguas en su orden nuevo (`null`, regla nueva).
   */
  updatePorts(id, patch, order) {
    this.#map((node) => (node.id === id
      ? { ...node, ...patch, wires: order.map((old) => (old === null ? [] : node.wires?.[old] ?? [])) }
      : node));
  }

  /** Los nodos elegidos como JSON que también se puede importar en Node-RED. */
  export(ids) {
    return JSON.stringify(this.nodes.filter((node) => ids.has(node.id)).map(({ credentials, ...node }) => node), null, 4);
  }

  /**
   * Mete nodos copiados o exportados, con ids nuevos. Las pestañas que traigan
   * se crean y lo demás va a `tab`, desplazado `offset`. Un nodo de
   * configuración que ya existe no se duplica. Devuelve los ids dibujables.
   */
  import(items, tab, offset = 0) {
    if (!Array.isArray(items) || !items.every((n) => n && typeof n === 'object' && typeof n.id === 'string' && typeof n.type === 'string')) {
      throw new Error('no es una lista de nodos de Node-RED');
    }
    const drawn = (node) => typeof node.x === 'number';
    const fresh = items.filter((node) => drawn(node) || node.type === 'tab' || !this.index.has(node.id));
    const ids = new Map(fresh.map((node) => [node.id, newId()]));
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
    const created = new Set(ids.values());
    const added = fresh.map((old) => {
      const node = Object.fromEntries(Object.entries(old).map(([key, value]) => [key, texts.has(key) ? value : remap(value)]));
      if (Array.isArray(node.wires)) node.wires = node.wires.map((port) => port.filter((id) => created.has(id)));
      if (drawn(old) && !inside.has(old.z)) {
        node.z = tab;
        node.x += offset;
        node.y += offset;
      }
      if (node.g && !created.has(node.g)) delete node.g;
      return node;
    });
    // Un enlace con algo que ya estaba también se apunta en ese extremo.
    const ends = (node) => added.filter((other) => OTHER_END[other.type] === node.type && other.links?.includes(node.id)).map((other) => other.id);
    const nodes = this.nodes.map((node) => {
      const links = OTHER_END[node.type] ? ends(node) : [];
      return links.length ? { ...node, links: [...node.links ?? [], ...links] } : node;
    });
    this.commit([...nodes, ...added]);
    return added.filter((node) => drawn(node) && node.z === tab).map((node) => node.id);
  }
}
