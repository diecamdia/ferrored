// Lo que se hace con los subflujos desde el formulario y desde la barra de
// encima del lienzo: crearlos, abrirlos, cambiar su entrada y sus salidas,
// borrarlos y decir dónde se está.

import { ask, h, toast } from './dom.js';
import { endsOf, templateOf } from './subflows.js';

const nameOf = (template) => template.name || 'Sin nombre';
/** «1 instancia», «3 instancias». */
const count = (number) => `${number} ${number === 1 ? 'instancia' : 'instancias'}`;

/** Lo que ve quien cambia una plantilla: a cuántas instancias afecta. */
function reach(number) {
  if (!number) return 'Todavía no lo usa ningún flujo: ponlo en uno desde la paleta.';
  return number === 1 ? 'Lo usa 1 instancia.' : `Lo usan ${number} instancias: lo que cambies aquí cambia en todas.`;
}

export class Subflows {
  constructor(model, catalog, canvas) {
    this.model = model;
    this.catalog = catalog;
    this.canvas = canvas;
    /** Por dónde se ha llegado al subflujo abierto: pestañas y subflujos. */
    this.trail = [];
  }

  /** El lienzo pasa de una pestaña o subflujo a otro. */
  opened(from, to) {
    if (this.model.get(to)?.type !== 'subflow') this.trail = [];
    else if (this.trail.includes(to)) this.trail = this.trail.slice(0, this.trail.indexOf(to));
    else if (from) this.trail = [...this.trail, from];
  }

  /** A dónde se vuelve: lo último que siga existiendo o, si no, la primera pestaña. */
  back() {
    return this.trail.findLast((id) => this.model.get(id)) ?? this.model.tabs()[0]?.id ?? null;
  }

  open(id) {
    this.canvas.open(id);
    this.canvas.select([]);
  }

  create() {
    if (this.model.readOnly) return;
    this.open(this.model.createSubflow());
    document.querySelector('#formulario [data-key="name"]')?.select();
  }

  async remove(template) {
    const instances = this.model.instances(template.id).length;
    const text = instances ? `También se ${instances === 1 ? 'borra su instancia, con sus cables' : `borran sus ${instances} instancias, con sus cables`}. Se puede deshacer.` : 'No lo usa ningún flujo. Se puede deshacer.';
    if (await ask(`¿Borrar el subflujo «${nameOf(template)}»?`, text, [['yes', 'Borrar'], ['', 'Cancelar']]) === 'yes') this.model.remove([template.id]);
  }

  /** Lo que dice dónde se está, encima del lienzo; `null` en una pestaña. */
  bar() {
    const template = this.model.get(this.canvas.tab);
    if (template?.type !== 'subflow') return null;
    const back = this.model.get(this.back());
    return [
      back && h('button', { type: 'button', onclick: () => this.open(back.id) }, `‹ Volver a «${back.label || back.name || 'Sin nombre'}»`),
      h('span', {}, h('strong', {}, `Subflujo «${nameOf(template)}»`), ` ${reach(this.model.instances(template.id).length)}`),
    ].filter(Boolean);
  }

  /** Dónde va un extremo nuevo: la entrada a la izquierda de lo que se ve, las salidas a la derecha. */
  #place(side) {
    const { left, top, width, height } = this.canvas.svg.getBoundingClientRect();
    const grid = (value) => Math.round(value / 20) * 20;
    const ends = this.model.endsIn(this.canvas.tab);
    const last = ends.filter((end) => end.side !== 'in').at(-1);
    const corner = this.canvas.point({ clientX: left + (side === 'in' ? Math.min(80, width / 4) : width - Math.min(100, width / 4)), clientY: top + height / 2 });
    const at = side !== 'in' && last ? { x: last.x, y: last.y + 40 } : { x: grid(corner.x), y: grid(corner.y) };
    const taken = [...this.model.inTab(this.canvas.tab).filter((node) => node.type !== 'group'), ...ends];
    while (taken.some((node) => Math.abs(node.x - at.x) < 100 && Math.abs(node.y - at.y) < 40)) at.y += 20;
    return at;
  }

  /** Cambia los extremos de la plantilla abierta. */
  #set(template, change, side) {
    this.model.setEnds(template.id, change, side ? { [side]: this.#place(side) } : {});
  }

  /** El formulario de la plantilla abierta. `controls`, los del formulario; `save(cambios)`. */
  template(template, { labelled, text, check, code, remove, variables }, save) {
    const outputs = Array.isArray(template.out) ? template.out.length : 0;
    const order = Array.from({ length: outputs }, (_, i) => i);
    const step = (label, sign, disabled, next, side) => {
      const button = h('button', { type: 'button', ariaLabel: label, title: label, disabled, onclick: () => this.#set(template, { order: next }, side) }, sign);
      button.dataset.key = `salidas${sign}`;
      return button;
    };
    return [
      h('h2', {}, 'Subflujo'),
      h('p', { className: 'ayuda' }, reach(this.model.instances(template.id).length)),
      labelled('Nombre', text('name', template.name ?? '', (name) => save({ name }))),
      check('entrada', 'Tiene entrada', Boolean(template.in?.length), (input) => this.#set(template, { input }, input && 'in'), 'Al quitarla desaparecen los cables que llegan a sus instancias.'),
      h('div', { className: 'campo', role: 'group', ariaLabel: 'Salidas' }, h('span', { className: 'titulo' }, 'Salidas'),
        h('div', { className: 'pasos' }, step('Quitar la última salida', '−', !outputs, order.slice(0, -1)), h('output', {}, String(outputs)),
          step('Añadir una salida', '+', false, [...order, null], 'out')),
        h('small', {}, 'Para quitar otra, elígela y bórrala: los cables de las instancias siguen a la suya.')),
      check('estado', 'Tiene salida de estado', Boolean(template.status), (status) => this.#set(template, { status }, status && 'status'), 'Lo que llegue a ella es el estado de cada instancia.'),
      variables(),
      labelled('Descripción', code('info', typeof template.info === 'string' ? template.info : '', 6, (info) => save({ info }))),
      remove('Borrar el subflujo', () => this.remove(template)),
    ];
  }

  /** Los botones que llevan a cada extremo: así se eligen también con el teclado. */
  ends(template) {
    const ends = endsOf(template);
    return ends.length ? h('nav', { ariaLabel: 'Entrada y salidas' }, h('span', { className: 'titulo' }, 'Entrada y salidas'), ends.map((end) =>
      h('button', { type: 'button', className: 'volver', onclick: () => this.canvas.reveal(end.id) }, this.catalog.label(end, this.model)))) : null;
  }

  /** El formulario de un extremo: con qué está conectado, para cablear sin ratón. */
  end(end, { check, remove }) {
    const { model, catalog } = this;
    const all = [...model.inTab(end.z).filter((node) => node.type !== 'group'), ...model.endsIn(end.z)].filter((node) => node.id !== end.id);
    const name = (node) => `${catalog.label(node, model)}${node.name && !node.side ? ` (${templateOf(node) === null ? node.type : 'subflujo'})` : ''}`;
    const choices = end.side === 'in'
      ? all.filter((node) => catalog.inputs(node, model)).map((node) => [{ from: end.id, port: 0, to: node.id }, name(node)])
      : all.flatMap((node) => {
        const ports = catalog.outputs(node, model);
        return Array.from({ length: ports }, (_, port) => [{ from: node.id, port, to: end.id }, `${name(node)}${ports > 1 ? `, salida ${port + 1}` : ''}`]);
      });
    const wired = model.cables(end.z);
    const on = (wire) => wired.some(({ from, port, to }) => from === wire.from && port === wire.port && to === wire.to);
    const title = end.side === 'in' ? 'Entra en' : 'Le llega de';
    return [
      h('h2', {}, end.side === 'in' ? 'Entrada del subflujo' : end.side === 'status' ? 'Salida de estado' : `Salida ${end.i + 1} del subflujo`),
      h('p', { className: 'ayuda' }, { in: 'Los mensajes que recibe cada instancia entran por aquí.', out: 'Lo que llegue aquí sale por este puerto de cada instancia.',
        status: 'El mensaje que llegue aquí es el estado de la instancia: en msg.payload, un texto o {fill, shape, text}.' }[end.side]),
      h('div', { className: 'campo' }, h('span', { className: 'titulo' }, title),
        choices.length ? h('div', { className: 'eleccion', role: 'group', ariaLabel: title }, choices.map(([wire, label]) =>
          check(`cable.${wire.from}.${wire.port}.${wire.to}`, label, on(wire), (checked) => (checked ? model.connect(wire.from, wire.port, wire.to) : model.remove([], [wire])))))
          : h('p', { className: 'ayuda' }, 'Todavía no hay nodos con los que conectarla.')),
      remove('Borrar', () => { this.canvas.select([]); model.remove([end.id]); }),
    ];
  }

  /** Lo que va delante en el formulario de una instancia. */
  instance(node) {
    const template = this.model.get(templateOf(node));
    if (template?.type !== 'subflow') return [h('h2', {}, 'Subflujo'), h('p', { className: 'formulario-aviso' }, 'El subflujo de esta instancia no está en el fichero. Se conserva, pero ferrored la ignora.')];
    return [
      h('h2', {}, nameOf(template)),
      h('p', { className: 'ayuda' }, `Un subflujo, con ${count(this.model.instances(template.id).length)}.`),
    ];
  }

  /** El botón que abre la plantilla de una instancia. Va fuera de lo que se desactiva en solo lectura. */
  opener(node) {
    const template = this.model.get(templateOf(node));
    return template?.type !== 'subflow' ? null
      : h('button', { type: 'button', className: 'abrir', onclick: () => this.open(template.id) }, this.model.readOnly ? 'Ver el subflujo' : 'Editar el subflujo');
  }

  /** Los subflujos que hay, desde el formulario de la pestaña. */
  links() {
    const all = this.model.subflows();
    return h('nav', { ariaLabel: 'Subflujos' }, all.length ? h('span', { className: 'titulo' }, 'Subflujos') : null,
      all.map((template) => h('button', { type: 'button', className: 'volver', onclick: () => this.open(template.id) }, nameOf(template))),
      this.model.readOnly ? null : h('button', { type: 'button', className: 'anadir', onclick: () => this.create() }, '+ Subflujo nuevo'));
  }

  /** Mete lo elegido en un subflujo nuevo. */
  convert() {
    if (this.model.readOnly) return;
    try {
      const { id, broken } = this.model.convert(this.canvas.selected, (node) => this.canvas.size(node));
      this.canvas.select([id]);
      if (broken.length) toast(`Convertido, pero revisa lo que ya no funciona igual: ${broken.join('; ')}.`, { actions: [['Deshacer', () => this.model.undo()]] });
      else toast('Convertido en un subflujo. Ya se puede usar desde la paleta.');
    } catch (error) { toast(`No se puede convertir en subflujo: ${error.message}.`, { error: true }); }
  }

  converter() {
    return h('button', { type: 'button', className: 'convertir', title: 'Lo mete en un subflujo nuevo y deja una instancia en su sitio', onclick: () => this.convert() }, 'Convertir en subflujo');
  }

  /** Lo que tienen en cuenta los formularios para rehacerse. */
  state() {
    const tab = this.canvas.tab;
    return [this.model.subflows().map(({ id, name, in: input, out, status, env }) => [id, name, input, out, status, env, this.model.instances(id).length]),
      this.model.endsIn(tab).length ? this.model.inTab(tab).map((node) => [this.catalog.label(node, this.model), this.catalog.outputs(node, this.model)]) : null];
  }

  /** Si un nodo se puede poner en lo que está abierto; si no, dice por qué. */
  allows(type) {
    const template = templateOf({ type });
    const problem = template === null ? '' : this.model.loops(template, this.canvas.tab);
    if (problem) toast(`No se puede: ${problem}.`, { error: true });
    return !problem;
  }
}
