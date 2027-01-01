// Lo que se hace con los grupos de nodos, desde el teclado y desde el
// formulario: agrupar lo elegido, deshacer el grupo, meter en él y sacar.

import { h, toast } from './dom.js';

const POSITIONS = [
  ['nw', 'arriba, a la izquierda'], ['n', 'arriba, en el centro'], ['ne', 'arriba, a la derecha'],
  ['sw', 'abajo, a la izquierda'], ['s', 'abajo, en el centro'], ['se', 'abajo, a la derecha'],
];
/** Los de Node-RED, que no los guarda. */
const DEFAULTS = { stroke: '#a4a4a4', 'stroke-opacity': 1, fill: 'none', 'fill-opacity': 1, color: '#a4a4a4', 'label-position': 'nw' };

export const nameOf = (group) => (group.name ? `el grupo «${group.name}»` : 'el grupo sin nombre');

export class Groups {
  constructor(model, canvas) {
    this.model = model;
    this.canvas = canvas;
  }

  /** Lo que se puede hacer con lo elegido. `problem`, por qué no se puede agrupar. */
  state() {
    const { model, canvas: { selected, tab } } = this;
    if (!selected.size) return {};
    const { nodes, problem } = model.sameLevel(selected);
    if (problem) return { problem };
    const parent = model.parentOf(nodes[0].id);
    // A uno de los elegidos solo se añaden los demás.
    const targets = model.inTab(tab).filter((node) => node.type === 'group' && model.parentOf(node.id) === parent
      && nodes.some((other) => other !== node)).map(({ id, name }) => ({ id, name, chosen: selected.has(id) }));
    return { parent, name: model.get(parent)?.name, targets: targets.sort((a, b) => b.chosen - a.chosen) };
  }

  #try(what, change) {
    if (this.model.readOnly) return;
    try { this.canvas.select(change()); } catch (error) { toast(`No se puede ${what}: ${error.message}.`, { error: true }); }
  }

  group() {
    this.#try('agrupar', () => [this.model.group(this.canvas.selected)]);
  }

  ungroup() {
    this.#try('desagrupar', () => {
      const groups = [...this.canvas.selected].filter((id) => this.model.get(id)?.type === 'group');
      if (!groups.length) throw new Error('no hay ningún grupo elegido');
      return [...[...this.canvas.selected].filter((id) => !groups.includes(id)), ...this.model.ungroup(groups)];
    });
  }

  add(group) {
    this.#try('añadir al grupo', () => {
      this.model.addToGroup(group, [...this.canvas.selected].filter((id) => id !== group));
      return [group];
    });
  }

  take() {
    this.#try('sacar del grupo', () => {
      const ids = [...this.canvas.selected];
      this.model.removeFromGroup(ids);
      return ids;
    });
  }

  /** Los botones para lo elegido. */
  controls() {
    const { problem, parent, targets } = this.state();
    const button = (label, onclick, title = '') => h('button', { type: 'button', title, onclick }, label);
    const pick = targets?.length && h('select', { ariaLabel: 'Añadir a un grupo', onchange: (event) => this.add(event.target.value) },
      h('option', { value: '' }, 'Añadir a un grupo…'),
      targets.map(({ id, name, chosen }) => h('option', { value: id }, `${name || 'Sin nombre'}${chosen ? ' (elegido)' : ''}`)));
    const only = this.canvas.selected.size === 1 && this.model.get([...this.canvas.selected][0]);
    return h('div', { className: 'agrupar' }, problem ? h('p', { className: 'ayuda' }, `No se pueden agrupar: ${problem}.`) : [
      h('div', { className: 'botones' }, [
        button('Agrupar', () => this.group(), 'Ctrl+Mayús+G'),
        [...this.canvas.selected].some((id) => this.model.get(id)?.type === 'group') && button('Desagrupar', () => this.ungroup(), 'Ctrl+Mayús+U'),
        parent && button('Sacar del grupo', () => this.take()),
      ].filter(Boolean)),
      pick || null,
    ].filter(Boolean), only?.type === 'group' ? h('p', { className: 'ayuda' }, 'Agrupar un grupo lo mete en otro nuevo.') : null);
  }

  /** Botones que llevan a los grupos: así se eligen también con el teclado. */
  links() {
    const { model, canvas } = this;
    const link = (id, label) => h('button', { type: 'button', className: 'volver', onclick: () => canvas.reveal(id) }, label);
    if (!canvas.selected.size) {
      const groups = model.inTab(canvas.tab).filter((node) => node.type === 'group');
      return groups.length ? h('nav', { ariaLabel: model.get(canvas.tab)?.type === 'subflow' ? 'Grupos del subflujo' : 'Grupos de la pestaña' }, h('span', { className: 'titulo' }, 'Grupos'),
        groups.map((group) => link(group.id, group.name || 'Sin nombre'))) : null;
    }
    const { parent } = this.state();
    return parent ? h('nav', { ariaLabel: 'Grupo' }, link(parent, `‹ En ${nameOf(model.get(parent))}`)) : null;
  }
}

/** Los campos del estilo. `controls` son los del formulario; `save` recibe el estilo entero. */
export function styleFields(group, { labelled, color, check, select }, save) {
  let style = group.style && typeof group.style === 'object' ? group.style : { label: true };
  const set = (patch, rebuild) => {
    style = { ...style, ...patch };
    if (!style.label) { delete style['label-position']; delete style.color; }
    for (const [key, value] of Object.entries(DEFAULTS)) if (style[key] === '' || style[key] === value) delete style[key];
    save(style, rebuild);
  };
  const paint = (key, label, help) => labelled(label, color(`style.${key}`, style[key] ?? '', (value) => {
    if (value === '' || value === 'none' || CSS.supports('color', value)) set({ [key]: value });
  }), help);
  const opacity = (key, label) => {
    const input = h('input', { type: 'range', min: 0, max: 100, step: 5, value: Math.round(Number(style[key] ?? 1) * 100), oninput: () => {
      input.ariaValueText = output.textContent = `${input.value} %`;
      set({ [key]: Number(input.value) / 100 });
    } });
    const output = h('output', {}, `${input.value} %`);
    input.ariaValueText = output.textContent;
    input.dataset.key = `style.${key}`;
    return labelled(label, h('div', { className: 'deslizador' }, input, output));
  };
  return [
    paint('stroke', 'Borde', '«none», sin borde.'),
    opacity('stroke-opacity', 'Opacidad del borde'),
    paint('fill', 'Fondo'),
    opacity('fill-opacity', 'Opacidad del fondo'),
    check('style.label', 'Mostrar el nombre', Boolean(style.label), (label) => set({ label }, true)),
    ...(style.label ? [
      labelled('Sitio del nombre', select('style.label-position', style['label-position'] ?? 'nw', POSITIONS, (position) => set({ 'label-position': position }))),
      paint('color', 'Color del nombre', 'Si no se lee sobre el fondo, se dibuja en claro o en oscuro.'),
    ] : []),
  ];
}
