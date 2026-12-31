// Lo que se sabe de cada tipo de nodo: su descripción, si la tiene, y cómo se
// dibuja. Los que no tienen descripción también se ven y se cablean.

/** Los grupos de la paleta, en orden. Los que no tienen nodos no salen. */
export const CATEGORIES = {
  comunes: 'Comunes', enlaces: 'Enlaces', proceso: 'Proceso', secuencias: 'Secuencias', cola: 'Cola en memoria', ficheros: 'Ficheros y programas',
  tcp: 'TCP', mqtt: 'MQTT', web: 'HTTP y WebSocket', opcua: 'OPC UA', mssql: 'SQL Server', paneles: 'Paneles',
};

export class Catalog {
  constructor({ nodes, types, mounted = false }) {
    this.descriptions = new Map(nodes.map((description) => [description.type, description]));
    this.types = new Set(types);
    /** Si las páginas de los flujos están en el mismo puerto que el diseñador. */
    this.mounted = mounted;
  }

  get(type) {
    return this.descriptions.get(type);
  }

  /** ferrored sabe ejecutar este tipo (los demás los ignora al desplegar). */
  runs(node) {
    return this.types.has(node.type) || ['comment', 'junction'].includes(node.type);
  }

  /** Un nodo de configuración: no se dibuja y se abre desde los que lo usan. */
  isConfig(node) {
    return Boolean(this.get(node?.type)?.config);
  }

  category(node) {
    if (node.type === 'comment') return 'comentario';
    return this.get(node.type)?.category ?? 'otros';
  }

  /** Un nodo recién creado, con los campos que tendría en Node-RED. */
  create(type, id, tab, x, y) {
    const { defaults } = this.get(type);
    const node = { id, type, z: tab, ...structuredClone(defaults), x, y };
    return { ...node, wires: Array.from({ length: this.outputs(node) }, () => []) };
  }

  /** Un nodo de configuración: ni está en una pestaña ni se dibuja. */
  createConfig(type, id, patch) {
    return { id, type, ...structuredClone(this.get(type).defaults), ...patch };
  }

  /** ¿Tiene entrada? De los nodos sin descripción se supone que sí. */
  inputs(node, model) {
    if (node.type === 'comment') return 0;
    if (node.type.startsWith('subflow:')) return model?.get(node.type.slice(8))?.in?.length ? 1 : 0;
    const known = this.get(node.type);
    if (known) return known.inputs;
    return / in$/.test(node.type) && node.type !== 'file in' ? 0 : node.type === 'complete' ? 0 : 1;
  }

  /** Cuántas salidas tiene; nunca menos de las que ya están cableadas. */
  outputs(node, model) {
    const spec = this.get(node.type)?.outputs;
    let count = 0;
    if (typeof spec === 'number') count = spec;
    else if (spec?.list) count = node[spec.list]?.length ?? 0;
    else if (spec?.field) count = Number(node[spec.field] ?? 1);
    else if (node.type.startsWith('subflow:')) count = model?.get(node.type.slice(8))?.out?.length ?? 0;
    const used = (node.wires ?? []).findLastIndex((port) => port.length) + 1;
    return Math.max(count || 0, spec === undefined ? node.wires?.length ?? 0 : used);
  }

  label(node, model) {
    if (node.type.startsWith('subflow:')) return node.name || model?.get(node.type.slice(8))?.name || 'subflujo';
    if (node.name) return node.name;
    for (const caption of [this.get(node.type)?.caption ?? []].flat()) {
      if (!caption.includes('{')) return node[caption] || node.type;
      let filled = true;
      const text = caption.replace(/\{(\w+)(?:\.(\w+))?\}/g, (_, field, inner) => {
        const value = inner ? model?.get(node[field])?.[inner] : node[field];
        filled &&= Boolean(value);
        return value ?? '';
      });
      if (filled) return text;
    }
    return node.type;
  }
}
