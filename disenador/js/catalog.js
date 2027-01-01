// Lo que se sabe de cada tipo de nodo: su descripción, si la tiene, y cómo se
// dibuja. Los que no tienen descripción también se ven y se cablean.

import { instanceType, templateOf } from './subflows.js';

/** Los grupos de la paleta, en orden. Los que no tienen nodos no salen. */
export const CATEGORIES = {
  comunes: 'Comunes', enlaces: 'Enlaces', proceso: 'Proceso', secuencias: 'Secuencias', cola: 'Cola en memoria', ficheros: 'Ficheros y programas',
  tcp: 'TCP', mqtt: 'MQTT', web: 'HTTP y WebSocket', opcua: 'OPC UA', mssql: 'SQL Server', paneles: 'Paneles',
};

/** Los iconos de lo que no tiene descripción: comentarios, subflujos y tipos que no se conocen. */
const COMMENT = 'M3 3.5h14v10H9.5L6 17v-3.5H3zM6 7h8M6 10h5';
const SUBFLOW = 'M2.5 3h15v14h-15zM5 8h3.5v4H5zM11.5 6H15v3h-3.5zM11.5 11H15v3h-3.5zM8.5 10h1.5M10 7.5v5M10 7.5h1.5M10 12.5h1.5';
/** Los extremos de un subflujo abierto: su entrada, sus salidas y la de estado. */
const ENDS = {
  in: { name: 'Entrada', icon: 'M3 10h10M9 6l4 4-4 4M17 4v12' },
  out: { name: 'Salida', icon: 'M7 10h10M13 6l4 4-4 4M3 4v12' },
  status: { name: 'Estado', icon: 'M10 4.5a5.5 5.5 0 1 1 0 11a5.5 5.5 0 1 1 0-11M10 8v3M10 13h.01' },
};
const UNKNOWN = 'M7 7.5a3 3 0 1 1 4.7 2.5c-1.2.8-1.7 1.3-1.7 2.7M10 15.5h.01';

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

  /** Un nodo que se ejecuta o una instancia de un subflujo que existe. */
  knows(node, model) {
    const template = templateOf(node);
    return Boolean(node.side) || (template === null ? this.runs(node) : model.get(template)?.type === 'subflow');
  }

  /** Los subflujos, con la forma de una descripción: así salen en la paleta. */
  subflows(model) {
    return model.subflows().map((template) => ({
      type: instanceType(template.id), label: template.name || 'Sin nombre', category: 'subflujo', icon: SUBFLOW, subflow: template.id,
      help: typeof template.info === 'string' ? template.info : '', inputs: template.in?.length ? 1 : 0, outputs: template.out?.length ?? 0,
    }));
  }

  /** Un nodo de configuración: no se dibuja y se abre desde los que lo usan. */
  isConfig(node) {
    return Boolean(this.get(node?.type)?.config);
  }

  /** Su familia: da el color y, en la paleta, el grupo. */
  category(node) {
    if (node.side) return 'extremo';
    if (node.type === 'comment') return 'comentario';
    if (node.type.startsWith('subflow:')) return 'subflujo';
    return this.get(node.type)?.category ?? 'otros';
  }

  icon(node) {
    if (node.side) return ENDS[node.side].icon;
    if (node.type === 'comment') return COMMENT;
    if (node.type.startsWith('subflow:')) return SUBFLOW;
    return this.get(node.type)?.icon ?? UNKNOWN;
  }

  /** Un nodo recién creado, con los campos que tendría en Node-RED. */
  create(type, id, tab, x, y, model) {
    const template = templateOf({ type });
    if (template !== null) {
      return { id, type, z: tab, name: '', env: [], x, y, wires: Array.from({ length: model.get(template)?.out?.length ?? 0 }, () => []) };
    }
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
    if (node.side) return node.side === 'in' ? 0 : 1;
    if (node.type === 'comment') return 0;
    if (node.type.startsWith('subflow:')) return model?.get(node.type.slice(8))?.in?.length ? 1 : 0;
    const known = this.get(node.type);
    if (known) return known.inputs;
    return / in$/.test(node.type) && node.type !== 'file in' ? 0 : node.type === 'complete' ? 0 : 1;
  }

  /** Cuántas salidas tiene; nunca menos de las que ya están cableadas. */
  outputs(node, model) {
    if (node.side) return node.side === 'in' ? 1 : 0;
    const spec = this.get(node.type)?.outputs;
    let count = 0;
    if (typeof spec === 'number') count = spec;
    else if (spec?.list) count = node[spec.list]?.length ?? 0;
    else if (spec?.field) count = Number(node[spec.field] ?? 1);
    else if (node.type.startsWith('subflow:')) count = model?.get(node.type.slice(8))?.out?.length ?? 0;
    const used = (node.wires ?? []).findLastIndex((port) => port.length) + 1;
    return Math.max(count || 0, spec === undefined ? node.wires?.length ?? 0 : used, model?.portsToEnds(node) ?? 0);
  }

  label(node, model) {
    if (node.side) return node.side === 'out' ? `${ENDS.out.name} ${node.i + 1}` : ENDS[node.side].name;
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
