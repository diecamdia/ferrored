// El panel de la derecha: el formulario del nodo elegido, que sale de su
// descripción, o el de la pestaña si no hay ninguno. Los cambios se aplican al
// escribir; deshacerlos es cosa del modelo.

import { ask, h } from './dom.js';
import { styleFields } from './groups.js';
import { ICONS, build, choices, descendants, isPanelConfig, isPanelNode, lastOrder, reorder, tabsOf, title, tree } from './panels.js';
import { newId } from './model.js';
import { templateOf } from './subflows.js';
import { instanceField, variablesField } from './variables.js';

const TYPES = {
  str: 'texto', num: 'número', bool: 'booleano', json: 'JSON', bin: 'bytes', date: 'fecha y hora',
  msg: 'msg.', flow: 'flow.', global: 'global.', env: 'entorno',
  jsonata: 'expresión JSONata',
};
/** Lo que no es configuración del nodo: no se enseña al editarlo como JSON. */
const STRUCTURE = ['id', 'type', 'z', 'g', 'x', 'y', 'wires', 'credentials'];
const COMMENT = {
  help: 'Una nota en el lienzo; no hace nada al ejecutar.',
  fields: [{ name: 'info', label: 'Texto', kind: 'code', rows: 8 }],
};
const UNITS = [[3600, 'horas'], [60, 'minutos'], [1, 'segundos']];

let lastId = 0;

/** Lo que cambia al mover o cablear no obliga a rehacer el formulario. */
function settings({ x, y, w, h: height, wires, ...rest } = {}) {
  return JSON.stringify(rest);
}

/** `find` da un nodo por su id: una condición puede mirar un campo del que se elige en otro. */
function isVisible(field, values, find = () => undefined) {
  return Object.entries(field.when ?? {}).every(([name, allowed]) => {
    const [own, inner] = name.split('.');
    let current = inner ? find(values[own])?.[inner] : values[own];
    if (inner === 'sign') current = Math.sign(Number(values[own]) || 0);
    return allowed.some((value) => value === (current ?? null) || (value !== null && String(value) === String(current)));
  });
}

/** Los campos, con los de las secciones. */
const flat = (fields) => fields.flatMap((field) => (field.kind === 'section' ? field.fields : [field]));

function isJson(text) {
  try { JSON.parse(text); return true; } catch { return false; }
}

const typeOf = (option) => (typeof option === 'string' ? { type: option } : option);

/** Al cambiar una opción, lo que queda a la vista tiene que poder elegirse. */
function normalize(values, fields) {
  const next = { ...values };
  for (const field of fields) {
    if (!isVisible(field, next)) continue;
    if (field.kind === 'typed' && !field.types.some((option) => typeOf(option).type === next[field.typeName])) {
      next[field.typeName] = typeOf(field.types[0]).type;
    }
    if (field.kind === 'typed') next[field.name] ??= '';
    if (field.kind === 'select' && !field.options.some(([value]) => value === String(next[field.name] ?? ''))) {
      next[field.name] = field.options[0][0];
    }
    if (field.mirror) next[field.mirror] = next[field.name];
  }
  return next;
}

export class Form {
  constructor(element, model, catalog, canvas, { groups, subflows, removeTab, reveal, credentials }) {
    this.element = element;
    this.model = model;
    this.catalog = catalog;
    this.canvas = canvas;
    this.groups = groups;
    this.subflows = subflows;
    this.removeTab = removeTab;
    this.reveal = reveal;
    this.fetchCredentials = credentials;
    /** Qué credenciales tiene guardadas cada nodo; `null` mientras se pregunta. */
    this.stored = new Map();
    /** La forma elegida en cada campo `either`, por si aún no hay nada escrito. */
    this.modes = new Map();
    /** Las filas de los campos `map`, también las que están a medias. */
    this.drafts = new Map();
    /** Las secciones desplegadas. */
    this.open = new Set();
    this.shown = null;
    this.before = '';
    this.asJson = false;
    /** Con un nodo de configuración abierto, su id; `tree` es el árbol de los paneles. */
    this.panel = null;
    /** Los nodos por los que se ha llegado a él, para volver. */
    this.trail = [];
    this.more = false;
  }

  /** Enseña el árbol de los paneles o, con un id, un nodo de configuración. */
  openPanels(id = 'tree', origin = null) {
    const trail = origin ? [...(this.panel ? this.trail : []), origin] : [];
    this.canvas.select([]);
    this.panel = id;
    this.trail = trail;
    this.refresh();
  }

  /** Vuelve al nodo desde el que se ha abierto el de configuración. */
  #leave() {
    const origin = this.model.get(this.trail.at(-1));
    if (origin && this.catalog.isConfig(origin)) {
      this.panel = origin.id;
      this.trail = this.trail.slice(0, -1);
      this.refresh();
    } else if (origin) this.reveal(origin.id);
    else if (isPanelNode(this.model.get(this.panel))) this.openPanels();
    else this.closePanels();
  }

  /** Lo que se sabía de las credenciales guardadas ya no vale: se ha desplegado. */
  forget() {
    this.stored = new Map();
    this.shown = null;
  }

  closePanels() {
    this.panel = null;
    this.refresh();
  }

  /** Al elegir algo en el lienzo, lo de los paneles deja su sitio. */
  onSelect() {
    this.panel = null;
    this.refresh();
  }

  /** El nodo del que se enseña el formulario: el elegido o, si no, la pestaña o el subflujo abierto. */
  #target() {
    if (this.panel) return this.model.get(this.panel) ?? null;
    if (this.canvas.selected.size > 1) return null;
    const [id] = this.canvas.selected;
    return this.model.get(id ?? this.canvas.tab) ?? null;
  }

  /** Se pone al día si ha cambiado algo que no ha escrito él mismo. */
  refresh() {
    const node = this.#target();
    // El nodo que se estaba viendo ya no está (deshacer, otro despliegue).
    if (this.panel && this.panel !== 'tree' && !node) {
      if (this.model.get(this.trail.at(-1))) { this.#leave(); return; }
      this.panel = this.catalog.get('ui-base') ? 'tree' : null;
      this.shown = null;
    }
    const id = this.panel ?? node?.id ?? `varios:${this.canvas.selected.size}`;
    const state = this.#state(node);
    if (this.shown === id && (this.writing || this.before === state)) {
      this.before = state;
      return;
    }
    if (this.shown !== id) this.asJson = false;
    this.shown = id;
    this.render();
  }

  /** Los controles para quien rellena una parte del formulario. */
  #controls() {
    return {
      labelled: (...args) => this.#labelled(...args), color: (...args) => this.#color(...args), text: (...args) => this.#text(...args),
      check: (...args) => this.#check(...args), select: (...args) => this.#select(...args), code: (...args) => this.#code(...args),
      rows: (...args) => this.#rows(...args), typed: (...args) => this.#typed(...args), remove: (...args) => this.#deleteButton(...args),
    };
  }

  /** Si lo que se enseña depende de los subflujos: la pestaña, una plantilla, un extremo o una instancia. */
  #aboutSubflows(node) {
    return !node || node.side || ['tab', 'subflow'].includes(node.type) || templateOf(node) !== null;
  }

  /** De lo que depende lo que se enseña: el nodo o, en el árbol, todos los suyos. */
  #state(node) {
    if (this.panel !== 'tree') return `${settings(node ?? {})}${JSON.stringify([this.groups.state(), this.canvas.selected.size ? null : this.#groupNames(), this.#aboutSubflows(node) ? this.subflows.state() : null])}`;
    return JSON.stringify(this.model.nodes.filter(isPanelNode).map(settings));
  }

  render() {
    const node = this.#target();
    if (this.panel === 'tree') {
      this.before = this.#state(null);
      this.element.replaceChildren(h('div', {}, this.#tree()));
      return;
    }
    const focused = this.element.contains(document.activeElement) ? document.activeElement.dataset.key : null;
    this.before = this.#state(node);
    /** Los controles que cambian al saber qué credenciales hay guardadas. */
    this.waiting = [];
    let content;
    if (!node) content = this.#several();
    else if (node.type === 'tab') content = this.#tab(node);
    else if (node.type === 'group') content = this.#group(node);
    else if (node.side) content = this.subflows.end(node, this.#controls());
    else if (node.type === 'subflow') content = this.subflows.template(node, { ...this.#controls(), variables: () => this.#variables(node) }, (patch) => this.#save(node.id, patch));
    else content = this.#node(node);
    const links = this.panel ? [] : [
      node?.type === 'subflow' && this.subflows.ends(node), this.groups.links(), !this.canvas.selected.size && node?.type !== 'subflow' && this.subflows.links(),
    ];
    this.element.replaceChildren(...[this.panel && this.#back(), node && this.subflows.opener(node), h('fieldset', { disabled: this.model.readOnly }, content), ...links].filter(Boolean));
    if (focused) this.element.querySelector(`[data-key="${CSS.escape(focused)}"]`)?.focus();
  }

  /** Guarda campos. `rebuild`, si el cambio enseña o esconde otros controles. */
  #save(id, patch, rebuild = false, others = null) {
    this.writing = true;
    try {
      // `others` son cambios de otros nodos que van en el mismo paso.
      if (others?.size) this.model.updateAll(new Map([...others, [id, patch]]), `${id}/${Object.keys(patch).join()}`);
      else if (patch.links) this.model.setLinks(id, patch);
      else this.model.update(id, patch, `${id}/${Object.keys(patch).join()}`);
    } finally {
      this.writing = false;
    }
    if (rebuild) this.render();
    // El nombre del nodo al que se vuelve puede salir de lo que se escribe.
    const back = this.element.querySelector('.volver');
    if (back) back.textContent = this.#backLabel();
  }

  // ------------------------------------------------------------- Paneles

  #tree() {
    return tree(this.model, this.catalog, {
      open: (id) => this.#open(id),
      add: (type, parent) => this.#create(type, parent),
      move: (node, step) => reorder(this.model, node, step),
    });
  }

  /** Un nodo del árbol: los de configuración, aquí; los widgets, en su pestaña. */
  #open(id) {
    if (isPanelConfig(this.model.get(id))) this.openPanels(id);
    else this.reveal(id);
  }

  #create(type, parent = null) {
    const nodes = build(this.model, this.catalog, type, parent);
    this.model.add(nodes);
    this.openPanels(nodes.at(-1).id);
    this.element.querySelector('[data-key="name"]')?.select();
  }

  #back() {
    return h('button', { type: 'button', className: 'volver', onclick: () => this.#leave() }, this.#backLabel());
  }

  #backLabel() {
    const origin = this.model.get(this.trail.at(-1));
    const other = isPanelNode(this.model.get(this.panel)) ? 'Paneles' : 'Cerrar';
    return `‹ ${origin ? this.catalog.label(origin, this.model) : other}`;
  }

  /** Borra un nodo de configuración; un panel, una página o un grupo, con lo que tenga dentro. */
  async #removeConfig(node) {
    if (!isPanelNode(node)) {
      const users = this.model.nodes.filter((other) => other !== node && Object.values(other).includes(node.id));
      const text = `Lo ${users.length === 1 ? 'usa un nodo' : `usan ${users.length} nodos`}: ${new Intl.ListFormat('es').format(users.slice(0, 5).map((other) => this.catalog.label(other, this.model)))}${users.length > 5 ? '…' : ''}. Se puede deshacer.`;
      if (users.length && await ask(`¿Borrar «${this.catalog.label(node, this.model)}»?`, text, [['yes', 'Borrar'], ['', 'Cancelar']]) !== 'yes') return;
      this.model.remove([node.id]);
      return;
    }
    const inside = descendants(this.model, node);
    if (inside.length) {
      const widgets = inside.filter((other) => !isPanelConfig(other)).length;
      const parts = [
        [inside.filter((other) => other.type === 'ui-page').length, 'página', 'páginas'],
        [inside.filter((other) => other.type === 'ui-link').length, 'enlace', 'enlaces'],
        [inside.filter((other) => other.type === 'ui-group').length, 'grupo', 'grupos'],
        [inside.filter((other) => other.type === 'ui-spacer').length, 'hueco', 'huecos'],
        [widgets, 'widget, con sus cables', 'widgets, con sus cables'],
      ].filter(([count]) => count).map(([count, one, many]) => `${count} ${count === 1 ? one : many}`);
      const list = new Intl.ListFormat('es').format(parts);
      const answer = await ask(`¿Borrar «${title(this.model, node)}»?`, `También se borra lo que tiene dentro: ${list}. Se puede deshacer.`, [['yes', 'Borrar'], ['', 'Cancelar']]);
      if (answer !== 'yes') return;
    }
    this.panel = 'tree';
    this.model.remove([node.id, ...inside.map(({ id }) => id)]);
  }

  #several() {
    const count = this.canvas.selected.size;
    return [
      h('h2', {}, count ? `${count} nodos elegidos` : 'Sin flujos'),
      count ? h('p', { className: 'ayuda' }, 'Arrastra uno para moverlos todos. Supr los borra y Ctrl+C los copia.') : null,
      count ? this.groups.controls() : null,
      count ? this.subflows.converter() : null,
      count ? this.#deleteButton('Borrar los elegidos', () => this.model.remove(this.canvas.selected)) : null,
    ];
  }

  #groupNames() {
    return this.model.inTab(this.canvas.tab).filter(({ type }) => type === 'group').map(({ id, name }) => [id, name]);
  }

  #group(group) {
    const controls = this.#controls();
    const count = [...this.model.expand([group.id])].filter((id) => this.model.get(id).type !== 'group').length;
    return [
      h('h2', {}, 'Grupo'),
      h('p', { className: 'ayuda' }, `${count === 1 ? 'Contiene 1 nodo' : `Contiene ${count} nodos`}. Al moverlo, copiarlo o borrarlo van con él.`),
      this.#labelled('Nombre', this.#text('name', group.name ?? '', (name) => this.#save(group.id, { name }))),
      ...styleFields(group, controls, (style, rebuild) => this.#save(group.id, { style }, rebuild)),
      this.groups.controls(),
      this.subflows.converter(),
      this.#deleteButton('Borrar el grupo y lo que contiene', () => this.model.remove([group.id])),
    ];
  }

  #deleteButton(label, onclick) {
    return h('button', { type: 'button', className: 'borrar', onclick }, label);
  }

  #tab(tab) {
    return [
      h('h2', {}, 'Pestaña'),
      this.#labelled('Nombre', this.#text('label', tab.label ?? '', (label) => this.#save(tab.id, { label }))),
      this.#check('disabled', 'Desactivada: sus nodos no se ejecutan', tab.disabled === true, (disabled) => this.#save(tab.id, { disabled })),
      this.#variables(tab),
      this.#labelled('Descripción', this.#code('info', tab.info ?? '', 6, (info) => this.#save(tab.id, { info }))),
      this.#deleteButton('Borrar la pestaña', () => this.removeTab(tab)),
    ];
  }

  #variables(tab) {
    const stored = () => {
      this.#stored(tab);
      return this.stored.get(tab.id) ?? null;
    };
    const { element, check } = variablesField(() => this.model.get(tab.id), stored, this.#controls(), (patch, rebuild, instances) => this.#save(tab.id, patch, rebuild, instances),
    tab.type === 'subflow' ? { ...this.#configs(), instances: () => this.model.instances(tab.id) } : null);
    this.waiting.push({ check });
    return element;
  }

  /** Los nodos de configuración que puede llevar una variable de un subflujo. */
  #configs() {
    return { configs: [...this.catalog.descriptions.values()].filter(({ config }) => config).map(({ type }) => type), find: (id) => this.model.get(id) };
  }

  /** Los valores de una instancia; sin su plantilla no se sabe cuáles hay. */
  #values(node) {
    const template = () => this.model.get(templateOf(node));
    if (template()?.type !== 'subflow') return this.#json(node);
    return instanceField(() => this.model.get(node.id), template, this.#configs(), this.#controls(), (env, rebuild) => this.#save(node.id, { env }, rebuild));
  }

  #node(node) {
    const description = node.type === 'comment' ? COMMENT : this.catalog.get(node.type);
    const json = this.asJson || (!description && templateOf(node) === null);
    const instance = templateOf(node) !== null;
    const known = instance || this.catalog.runs(node);
    // A los nodos de versiones viejas les faltan campos: los de serie. `inject`,
    // `debug` y compañía sin un campo no siempre hacen lo que uno nuevo.
    const values = { ...(['comunes', 'proceso'].includes(description?.category) ? {} : description?.defaults), ...node };
    const store = (patch, rebuild) => this.#save(node.id, patch, rebuild);
    const controls = (more) => description.fields.filter((field) => Boolean(field.more) === more)
      .map((field) => this.#field(field, values, 'n', store, description, node));
    const folded = json || instance ? [] : controls(true).filter(Boolean);
    return [
      ...(instance ? this.subflows.instance(node) : [h('h2', {}, node.type === 'comment' ? 'comentario' : node.type)]),
      description ? h('p', { className: 'ayuda' }, description.help) : null,
      description?.warning ? h('p', { className: 'formulario-aviso' }, description.warning) : null,
      known ? null : h('p', { className: 'ayuda' }, 'ferrored no tiene este tipo de nodo: lo conserva, pero no lo ejecuta.'),
      // Hay nodos de configuración que en Node-RED no tienen nombre.
      !description?.config || 'name' in description.defaults ? this.#labelled('Nombre', this.#text('name', node.name ?? '', (name) => this.#save(node.id, { name }))) : null,
      ...(json ? [this.#json(node)] : instance ? [this.#values(node)] : controls(false)),
      folded.length ? h('details', { open: this.more, ontoggle: (event) => { this.more = event.target.open; } }, h('summary', {}, 'Más opciones'), folded) : null,
      this.panel ? null : this.#check('d', 'Desactivado', node.d === true, (d) => this.#save(node.id, { d })),
      this.panel ? null : this.groups.controls(),
      this.panel ? null : this.subflows.converter(),
      h('div', { className: 'botones' },
        description || instance ? h('button', { type: 'button', onclick: () => { this.asJson = !this.asJson; this.render(); } }, json ? 'Ver el formulario' : 'Editar como JSON') : null,
        this.#deleteButton('Borrar', () => (this.panel ? this.#removeConfig(node) : this.model.remove([node.id])))),
    ];
  }

  // ------------------------------------------------------------- Controles

  #labelled(label, control, help) {
    // En un valor con tipo, la etiqueta es la del valor, que va el último.
    const inner = control.matches('.tipado') ? control.lastElementChild : control;
    const target = inner.matches('input, select, textarea') ? inner : inner.querySelector('input, select, textarea');
    if (target) target.id ||= `campo-${++lastId}`;
    return h('div', { className: 'campo' }, h('label', { htmlFor: target?.id }, label), control, help ? h('small', {}, help) : null);
  }

  #text(key, value, save, props = {}) {
    const input = h('input', { type: 'text', value: String(value), autocomplete: 'off', spellcheck: false, ...props, oninput: () => save(input.value, input) });
    input.dataset.key = key;
    return input;
  }

  #check(key, label, checked, save, help) {
    const input = h('input', { type: 'checkbox', checked, onchange: () => save(input.checked) });
    input.dataset.key = key;
    return h('label', { className: 'marca' }, input, help ? h('span', {}, label, h('small', {}, help)) : label);
  }

  #select(key, value, options, save) {
    const select = h('select', { onchange: () => save(select.value) }, options.map(([v, label]) => h('option', { value: v }, label)));
    // Un valor que no se ofrece (otra versión de Node-RED) se enseña, no se pisa.
    if (!options.some(([v]) => v === value)) select.prepend(h('option', { value }, `${value} (no soportado)`));
    select.value = value;
    select.dataset.key = key;
    return select;
  }

  #code(key, value, rows, save) {
    const lines = h('div', { className: 'lineas', ariaHidden: 'true' });
    const area = h('textarea', { rows, spellcheck: false, wrap: 'off', title: 'Tab sangra; Esc y luego Tab sale del cuadro' });
    area.value = value;
    area.dataset.key = key;
    const number = () => { lines.textContent = Array.from({ length: area.value.split('\n').length }, (_, i) => i + 1).join('\n'); };
    let escaped = false;
    area.addEventListener('input', () => { number(); save(area.value); });
    area.addEventListener('scroll', () => { lines.scrollTop = area.scrollTop; });
    area.addEventListener('keydown', (event) => {
      if (event.key === 'Tab' && !event.shiftKey && !escaped) {
        event.preventDefault();
        // La única forma de insertar que respeta el deshacer del propio cuadro.
        document.execCommand('insertText', false, '    ');
      }
      escaped = event.key === 'Escape';
    });
    number();
    return h('div', { className: 'codigo' }, lines, area);
  }

  /** Un valor y su tipo (`msg.payload`, un número, una clave de `flow`…). */
  #typed(key, field, values, store) {
    // Con `native`, un número o un booleano se guarda como tal, no como texto.
    const save = (patch, rebuild) => {
      const [text, type] = [patch[field.name], patch[field.typeName]];
      let value = text;
      if (field.native && type === 'bool') value = text === 'true';
      if (field.native && type === 'num' && text !== '' && !Number.isNaN(Number(text))) value = Number(text);
      store({ ...patch, [field.name]: value }, rebuild);
    };
    const options = field.types.map(typeOf);
    const kind = field.same?.[values[field.typeName]] ?? values[field.typeName] ?? options[0].type;
    if (field.open && kind && !options.some(({ type }) => type === kind)) options.push({ type: kind, label: kind, value: '' });
    const option = options.find(({ type }) => type === kind);
    const initial = values[field.name] ?? '';
    const types = this.#select(`${key}.tipo`, kind, options.map(({ type, label }) => [type, label ?? TYPES[type]]), (type) => {
      const next = options.find((other) => other.type === type);
      const fixed = next?.value ?? (next?.pick ? next.options?.[0][0] ?? '' : type === 'date' ? '' : undefined);
      const wasFixed = option?.value !== undefined || option?.pick || kind === 'date';
      let text = String(values[field.name] ?? '');
      if (fixed !== undefined) text = fixed;
      else if (next?.number) text = Number(text) > 0 ? text : '1';
      else if (type === 'bool') text = text === 'false' ? 'false' : 'true';
      else if (type === 'json' && text && !isJson(text)) text = JSON.stringify(text);
      else if (wasFixed || kind === 'bool') text = ['msg', 'flow', 'global'].includes(type) ? 'payload' : '';
      save({ [field.typeName]: type, [field.name]: text }, true);
    });
    let control = null;
    if (kind === 'bool') {
      control = this.#select(key, String(initial) === 'true' ? 'true' : 'false', [['true', 'verdadero'], ['false', 'falso']], (text) => save({ [field.name]: text, [field.typeName]: kind }));
    } else if (option?.pick) {
      control = this.#pick(key, { type: option.pick, options: option.options }, initial, (id) => save({ [field.name]: id, [field.typeName]: kind }));
    } else if (kind !== 'date' && option?.value === undefined) {
      const check = (input) => {
        let problem = '';
        if ((kind === 'num' || option?.number) && Number.isNaN(Number(input.value))) problem = 'No es un número';
        if (kind === 'json' || (kind === 'bin' && input.value)) {
          try { JSON.parse(input.value); } catch { problem = kind === 'json' ? 'No es JSON válido' : 'Un array de bytes o una cadena JSON'; }
        }
        input.setCustomValidity(problem);
        input.title = problem;
      };
      control = this.#text(key, typeof initial === 'object' ? JSON.stringify(initial) : initial, (text, input) => {
        check(input);
        save({ [field.name]: text, [field.typeName]: kind });
      });
      check(control);
    }
    if (control) control.ariaLabel = field.label;
    const box = h('div', { className: 'tipado' }, types, control);
    types.ariaLabel = `${field.label}: tipo`;
    return box;
  }

  /** El control de un campo; `save(cambios, rehacer)` recibe solo lo que cambia. */
  #field(...args) {
    const [{ credential, kind }] = args;
    const item = { element: this.#control(...args), again: () => this.#control(...args) };
    if (item.element && (credential || kind === 'secret')) this.waiting.push(item);
    return item.element;
  }

  #control(field, values, prefix, store, parent, node) {
    if (!isVisible(field, values, (id) => this.model.get(id))) return null;
    // `values` es de todos los controles del nodo (o de la fila): se mantiene
    // al día para que uno no parta de lo que había al pintar el formulario.
    const save = (patch, rebuild) => { Object.assign(values, patch); store(patch, rebuild); };
    const key = `${prefix}.${field.name}`;
    const value = values[field.name];
    // Otros campos pueden depender de este: al cambiarlo hay que rehacerlos.
    const controls = flat(parent.fields).some((other) => field.name in (other.when ?? {}));
    switch (field.kind) {
      case 'text': {
        const props = { placeholder: field.placeholder, required: field.required };
        if (field.credential) {
          const stored = this.#stored(node)[field.name] ?? '';
          const current = this.model.get(node.id).credentials?.[field.name] ?? stored;
          return this.#labelled(field.label, this.#text(key, current, (text) => this.#credential(node, field.name, text === stored ? undefined : text), props), field.help);
        }
        const input = this.#text(key, value ?? '', (text) => { check?.(text); save({ [field.name]: text }); }, props);
        const check = field.json && ((text) => {
          input.title = text && !isJson(text) ? 'No es JSON válido' : '';
          input.setCustomValidity(input.title);
        });
        check?.(input.value);
        const control = field.prefix ? h('div', { className: 'prefijo' }, h('span', {}, field.prefix), input) : input;
        const box = this.#labelled(field.label, control, field.help);
        if (field.suggest) {
          const list = h('datalist', { id: `campo-${++lastId}` }, field.suggest.map((option) => h('option', { value: option })));
          input.setAttribute('list', list.id);
          box.append(list);
        }
        return box;
      }
      case 'number': {
        const input = this.#text(key, value ?? '', (text, el) => {
          if (el.validity.badInput) return;
          save({ [field.name]: field.text || text === '' ? text : Number(text) });
        }, { type: 'number', min: field.min, max: field.max, step: field.step ?? 'any', placeholder: field.placeholder, required: field.required });
        return this.#labelled(field.label, input, field.help);
      }
      case 'bool':
        // Los paneles tienen además `always`, que aquí es lo mismo que sí.
        return this.#check(key, field.label, value === true || value === 'true' || value === 'always', (checked) => save({ [field.name]: checked }, controls), field.help);
      case 'wait': return this.#wait(key, field, values, save);
      case 'select':
        return this.#labelled(field.label, this.#select(key, field.same?.[value] ?? String(value ?? ''), field.options, (text) => {
          const [, , found] = field.options.find(([option]) => option === text) ?? [];
          const count = (to) => (to?.list ? (this.model.get(node.id)[to.list]?.length ?? 0) + to.extra : to);
          const more = Object.fromEntries(Object.entries(found ?? {}).map(([name, to]) => [name, count(to)]));
          const patch = { [field.name]: text, ...(field.mirror ? { [field.mirror]: text } : {}), ...more };
          if (!controls) save(patch);
          else save(normalize({ ...(prefix === 'n' ? {} : values), ...patch }, prefix === 'n' ? [] : parent.fields), true);
        }), field.help);
      case 'code':
        return this.#labelled(field.label, this.#code(key, value ?? '', field.rows, (text) => save({ [field.name]: text })), field.help);
      case 'typed':
        return this.#labelled(field.label, this.#typed(key, field, values, save), field.help);
      case 'color': return this.#labelled(field.label, this.#color(key, value ?? '', (color) => save({ [field.name]: color })), field.help);
      case 'colors': return this.#colors(key, field, Array.isArray(value) ? value : [value ?? ''], save);
      case 'icon': return this.#labelled(field.label, this.#select(key, String(value ?? '').replace(/^mdi-/, ''), [['', 'Ninguno'], ...ICONS], (icon) => save({ [field.name]: icon })), field.help);
      case 'object': {
        const inner = { ...value };
        return h('div', { className: 'objeto' }, h('span', { className: 'titulo' }, field.label), field.fields.map((part) =>
          this.#field(part, inner, key, (patch, rebuild) => save({ [field.name]: { ...values[field.name], ...patch } }, rebuild), field, node)));
      }
      case 'section': {
        const id = `${node.id}/${field.label}`;
        return h('details', { className: 'seccion', open: this.open.has(id), ontoggle: (event) => this.open[event.target.open ? 'add' : 'delete'](id) },
          h('summary', {}, field.label), field.fields.map((inner) => this.#field(inner, values, prefix, store, parent, node)));
      }
      case 'secret': return this.#secret(key, field, node);
      case 'either': return this.#either(field, values, prefix, save, node);
      case 'node': return this.#reference(key, field, value ?? '', save, node);
      case 'pick': {
        // La pestaña de un grupo, si su página tiene.
        if (field.of && this.model.get(values[field.of])?.layout !== 'tabs') return null;
        return this.#labelled(field.label, this.#pick(key, field, value ?? '', (id) => save({ [field.name]: id }), values[field.of]), field.help);
      }
      case 'list': return this.#list(field, node);
      case 'map': return this.#map(key, field, value ?? {}, save, node);
      case 'links': return this.#links(key, field, node, save);
      case 'nodes': return this.#scope(field, node, save);
      case 'props': return this.#props(field, node, save);
      case 'schedule': return this.#schedule(field, node, save);
      default: return null;
    }
  }

  /** Qué credenciales tiene guardadas ferrored de un nodo; se pregunta una vez. */
  #stored(node) {
    const { stored } = this;
    if (!stored.has(node.id)) {
      const shown = [];
      const collect = (fields) => fields.forEach((field) => {
        if (field.credential) shown.push(field.name);
        for (const option of field.kind === 'either' ? field.options : []) collect(option.fields);
      });
      collect(this.catalog.get(node.type)?.fields ?? []);
      stored.set(node.id, null);
      this.fetchCredentials(node, shown).then((found) => {
        stored.set(node.id, found);
        if (this.stored !== stored || this.shown !== node.id) return;
        // Solo lo que dependía de la respuesta: puede que ya se esté escribiendo en otro campo.
        for (const item of this.waiting) {
          if (item.check) { item.check(); continue; }
          const next = item.again();
          const focused = item.element.contains(document.activeElement);
          item.element.replaceWith(next);
          item.element = next;
          if (focused) next.querySelector('input, textarea')?.focus();
        }
      }).catch(() => { /* se queda sin saber */ });
    }
    return stored.get(node.id) ?? {};
  }

  /** Cambia una credencial; con `undefined` se queda la que hay guardada. */
  #credential(node, name, value) {
    const { [name]: _, ...others } = this.model.get(node.id).credentials ?? {};
    const next = value === undefined ? others : { ...others, [name]: value };
    this.#save(node.id, { credentials: Object.keys(next).length ? next : undefined });
  }

  /** Una contraseña o un certificado: se ve si está puesto, pero no cuál es. */
  #secret(key, field, node) {
    const has = Boolean(this.#stored(node)[`has_${field.name}`]);
    const typed = () => this.model.get(node.id).credentials?.[field.name];
    const note = h('small', { className: 'guardado' });
    const describe = () => {
      const value = typed();
      note.textContent = value === '' ? 'Se borrará al desplegar.' : value !== undefined ? 'Se guardará al desplegar.' : has ? 'Guardado en ferrored. Escribe para cambiarlo.'
        : this.stored.get(node.id) ? 'Sin poner.' : 'Comprobando si hay algo guardado…';
    };
    // Vaciar lo escrito no borra lo guardado: para eso está el botón.
    const oninput = () => { this.#credential(node, field.name, input.value || undefined); describe(); };
    const input = field.rows
      ? h('textarea', { rows: field.rows, spellcheck: false, autocomplete: 'off', placeholder: has ? '' : '-----BEGIN…', oninput })
      : h('input', { type: 'password', autocomplete: 'new-password', placeholder: has ? '••••••••' : '', oninput });
    input.value = typed() ?? '';
    input.dataset.key = key;
    describe();
    const change = (value) => { this.#credential(node, field.name, value); this.render(); };
    const button = has && h('button', { type: 'button', className: 'anadir', onclick: () => change(typed() === '' ? undefined : '') }, typed() === '' ? 'No borrar' : 'Borrar lo guardado');
    const box = this.#labelled(field.label, input, field.help);
    box.append(h('div', { className: 'secreto' }, note, button || null));
    return box;
  }

  /** Varias formas de decir lo mismo: se elige una y se vacían las demás. */
  #either(field, values, prefix, save, node) {
    const id = `${node.id}/${field.label}`;
    const plain = (option) => option.fields.filter((inner) => inner.kind !== 'secret' && !inner.credential).map((inner) => inner.name);
    const used = field.options.findIndex(({ set, ...option }) => (set
      ? Object.entries(set).some(([name, on]) => on === true && String(values[name]) === 'true') : plain(option).some((name) => values[name])));
    const mode = field.options[0].set ? Math.max(0, used) : this.modes.get(id) ?? Math.max(0, used);
    const select = this.#select(`${prefix}.${field.label}`, String(mode), field.options.map(({ label }, i) => [String(i), label]), (chosen) => {
      this.modes.set(id, Number(chosen));
      const others = field.options.filter((_, i) => i !== Number(chosen)).flatMap(plain).filter((name) => values[name]);
      save({ ...Object.fromEntries(others.map((name) => [name, ''])), ...field.options[chosen].set }, true);
    });
    return h('div', {}, this.#labelled(field.label, select, field.help),
      field.options[mode].fields.map((inner) => this.#field(inner, values, prefix, save, field.options[mode], node)));
  }

  /** Un color: la muestra para elegirlo y el texto, que puede quedar vacío. */
  #color(key, value, save) {
    const hex = (text) => (/^#[\da-f]{6}$/i.test(text) ? text : '#808080');
    const text = this.#text(key, value, (color) => { swatch.value = hex(color); save(color); }, { placeholder: 'el de serie' });
    const swatch = h('input', { type: 'color', value: hex(value), ariaLabel: 'Elegir el color', oninput: () => { text.value = swatch.value; save(swatch.value); } });
    swatch.classList.toggle('sin', !value);
    text.addEventListener('input', () => swatch.classList.toggle('sin', !text.value));
    swatch.addEventListener('input', () => swatch.classList.remove('sin'));
    return h('div', { className: 'color' }, text, swatch);
  }

  /** Un array de colores, como los de las series de una gráfica. */
  #colors(key, field, colors, save) {
    let now = colors;
    return h('div', { className: 'campo' }, h('span', { className: 'titulo' }, field.label),
      h('div', { className: 'muestras' }, colors.map((color, i) => {
        const input = h('input', { type: 'color', value: color, ariaLabel: colors.length > 1 ? `${field.label}: ${i + 1}` : field.label,
          oninput: () => { now = now.with(i, input.value); save({ [field.name]: now }); } });
        input.dataset.key = `${key}.${i}`;
        return input;
      })));
  }

  /** Un nodo de configuración, que se puede abrir o crear desde aquí. */
  #reference(key, field, value, save, node) {
    const found = choices(this.model, field.type);
    const missing = value && !found.some(({ id }) => id === value);
    const options = [
      ...(field.optional || !value ? [['', field.optional ?? 'Elige uno']] : []),
      ...(missing ? [[value, 'Uno que ya no existe']] : []),
      ...found.map((other) => [other.id, isPanelConfig(other) ? title(this.model, other) : this.catalog.label(other, this.model)]),
    ];
    // Lo que cambia de sitio pasa a ser lo último de donde llega.
    const move = (id) => ({ [field.name]: id, ...('order' in node && !field.optional && this.model.get(id) ? { order: lastOrder(this.model, this.model.get(id)) } : {}) });
    const select = this.#select(key, value, options, (id) => save(move(id), true));
    if (!field.optional) select.required = true;
    // Entre las partes de un panel se vuelve al árbol, que es donde se ve todo.
    const origin = isPanelConfig(node) ? null : node.id;
    const create = () => {
      if (!isPanelConfig({ type: field.type })) {
        const config = this.catalog.createConfig(field.type, newId(), {});
        this.model.addFor(node.id, [config], { [field.name]: config.id });
        this.openPanels(config.id, origin);
        return;
      }
      const current = this.model.get(value);
      const parent = field.type === 'ui-group' ? this.model.get(current?.page) : null;
      const nodes = build(this.model, this.catalog, field.type, parent?.type === 'ui-page' ? parent : null);
      const { id } = nodes.at(-1);
      this.model.addFor(node.id, nodes, { [field.name]: id, ...('order' in node && !field.optional ? { order: 1 } : {}) });
      this.openPanels(id, origin);
      this.element.querySelector('[data-key="name"]')?.select();
    };
    return h('div', {}, this.#labelled(field.label, select, field.help), h('div', { className: 'acciones' },
      value && !missing ? h('button', { type: 'button', className: 'anadir', onclick: () => this.openPanels(value, origin) }, 'Editar') : null,
      h('button', { type: 'button', className: 'anadir', onclick: create }, '+ Nuevo')));
  }

  /** Una parte de un panel, por su id. Las pestañas de `page` no llevan la suya. */
  #pick(key, field, value, save, page = null) {
    if (field.type === 'tab') {
      const tabs = tabsOf(this.model, page).map((tab) => (page ? [tab.id, tab.name] : [`${tab.page.id}:${tab.id}`, `${title(this.model, tab.page)} › ${tab.name}`]));
      const none = page ? 'Ninguna' : 'Elige una';
      return this.#select(key, value, [
        ...(page || !value ? [['', none]] : []),
        ...(value && !tabs.some(([id]) => id === value) ? [[value, 'Una que ya no existe']] : []),
        ...tabs,
      ], save);
    }
    const found = choices(this.model, field.type);
    const fixed = field.options ?? [];
    const name = (node) => (isPanelConfig(node) ? title(this.model, node) : this.catalog.isConfig(node) ? this.catalog.label(node, this.model) : `${title(this.model, this.model.get(node.group))} › ${this.catalog.label(node, this.model)}`);
    return this.#select(key, value, [
      ...fixed,
      ...(fixed.some(([id]) => id === value) || found.some(({ id }) => id === value) ? [] : [[value, String(value).startsWith('${') ? `La variable ${value}` : value ? 'Uno que ya no existe' : 'Elige uno']]),
      ...found.map((node) => [node.id, name(node)]),
    ], save);
  }

  /**
   * Filas que se añaden, quitan y ordenan. `read()` da las que hay ahora, que
   * no son las pintadas si se ha escrito en ellas; `change(filas, orden)`.
   */
  #rows(label, read, row, change, create) {
    const items = read();
    const order = items.map((_, i) => i);
    const swap = (i, j) => {
      const next = [...read()];
      const nextOrder = [...order];
      [next[i], next[j]] = [next[j], next[i]];
      [nextOrder[i], nextOrder[j]] = [nextOrder[j], nextOrder[i]];
      change(next, nextOrder);
    };
    const button = (text, title, disabled, onclick) => h('button', { type: 'button', className: 'icono', title, ariaLabel: title, disabled, onclick }, text);
    return h('div', { className: 'campo' }, h('span', { className: 'titulo' }, label),
      h('ol', { className: 'filas' }, items.map((item, i) => h('li', {},
        h('div', { className: 'orden' },
          h('span', {}, String(i + 1)),
          button('↑', 'Subir', i === 0, () => swap(i, i - 1)),
          button('↓', 'Bajar', i === items.length - 1, () => swap(i, i + 1)),
          button('×', 'Quitar', false, () => change(read().filter((_, j) => j !== i), order.filter((j) => j !== i)))),
        h('div', { className: 'fila' }, row(item, i))))),
      h('button', { type: 'button', className: 'anadir', onclick: () => change([...read(), create()], [...order, null]) }, '+ Añadir'));
  }

  /** Un objeto con las claves que se quieran, en filas. Las que están a medias no se guardan. */
  #map(key, field, value, save, node) {
    const id = `${node.id}/${key}`;
    const object = (rows) => Object.fromEntries(rows.filter(([name]) => name));
    let rows = this.drafts.get(id);
    if (!rows || JSON.stringify(object(rows)) !== JSON.stringify(value)) rows = Object.entries(value);
    const write = (next, rebuild) => {
      rows = next;
      this.drafts.set(id, rows);
      save({ [field.name]: object(rows) }, rebuild);
    };
    return this.#rows(field.label, () => rows, (row, i) => [field.keyLabel, field.valueLabel].map((label, part) => {
      const text = typeof row[part] === 'string' ? row[part] : JSON.stringify(row[part]);
      const input = this.#text(`${key}.${i}.${part}`, text, (now) => write(rows.with(i, rows[i].with(part, now))), { placeholder: label });
      input.ariaLabel = label;
      return input;
    }), (next) => write(next, true), () => ['', '']);
  }

  #list(field, node) {
    const read = () => {
      const items = this.model.get(node.id)[field.name];
      return Array.isArray(items) ? items : [];
    };
    const ports = this.catalog.get(node.type)?.outputs;
    return this.#rows(field.label, read,
      (item, i) => {
        const values = { ...item };
        return field.fields.map((inner) => this.#field(inner, values, `${field.name}.${i}`, (patch, rebuild) => {
          this.#save(node.id, { [field.name]: this.model.get(node.id)[field.name].map((old, j) => (j === i ? { ...old, ...patch } : old)) }, rebuild);
        }, field, node));
      },
      (next, order) => {
        this.writing = true;
        // Con una salida por regla, los cables se mueven con la suya.
        const fixed = field.ports && isVisible(field.ports, this.model.get(node.id)) ? Array.from({ length: field.ports.extra }, (_, i) => read().length + i) : null;
        if (fixed) this.model.updatePorts(node.id, { [field.name]: next, outputs: next.length + fixed.length }, [...order, ...fixed]);
        else if (ports?.list === field.name) this.model.updatePorts(node.id, { [field.name]: next, [ports.field]: next.length }, order);
        else this.model.update(node.id, { [field.name]: next });
        this.writing = false;
        this.render();
      },
      () => {
        const names = new Set(read().map(({ name }) => name));
        let number = 1;
        while (names.has(`${field.numbered}${number}`)) number += 1;
        return { ...structuredClone(field.item), ...(field.ids ? { id: newId() } : {}), ...(field.numbered ? { name: `${field.numbered}${number}` } : {}) };
      });
  }

  /** Los nodos con los que se enlaza, de todas las pestañas; de un subflujo solo se sale con un `link call`. */
  #links(key, field, node, save) {
    const subflow = this.model.get(node.z)?.type === 'subflow';
    const inside = (id) => id === node.z || (this.model.get(id)?.type === 'tab' && (!subflow || field.single));
    const candidates = this.model.nodes.filter((other) => other.type === field.type && other.mode !== 'return' && inside(other.z));
    const linked = this.model.linksOf(node.id);
    const places = [...new Set(candidates.map((other) => other.z))].sort((a, b) => (b === node.z) - (a === node.z));
    const place = (id) => { const { label, name } = this.model.get(id); return `${label || name || 'Sin nombre'}${id === node.z ? ' (esta)' : ''}`; };
    const name = (other) => other.name || `${other.type} sin nombre`;
    if (field.single) {
      const options = places.flatMap((id) => candidates.filter((other) => other.z === id).map((other) => [other.id, `${place(id)}: ${name(other)}`]));
      const current = linked[0] ?? '';
      if (!options.some(([id]) => id === current)) options.unshift([current, current ? 'Uno que ya no existe' : 'Elige uno']);
      const select = this.#select(key, current, options, (id) => save({ links: id ? [id] : [] }, true));
      select.required = true;
      return this.#labelled(field.label, select, field.help);
    }
    if (!candidates.length) return h('div', { className: 'campo' }, h('span', { className: 'titulo' }, field.label), h('p', { className: 'ayuda' }, `Todavía no hay ningún ${field.type}.`));
    const groups = places.map((id) => h('div', { className: 'eleccion', role: 'group', ariaLabel: place(id) }, h('span', { className: 'titulo' }, place(id)),
      candidates.filter((other) => other.z === id).map((other) => this.#check(`${key}.${other.id}`, name(other), linked.includes(other.id), (checked) => {
        const now = this.model.linksOf(node.id);
        save({ links: checked ? [...now, other.id] : now.filter((end) => end !== other.id) });
      }))));
    const filter = candidates.length > 8 && h('input', { type: 'search', placeholder: 'Buscar', ariaLabel: `${field.label}: buscar`, oninput: () => {
      for (const label of groups.flatMap((group) => [...group.querySelectorAll('label')])) label.hidden = !label.textContent.toLowerCase().includes(filter.value.trim().toLowerCase());
    } });
    return h('div', { className: 'campo' }, h('span', { className: 'titulo' }, field.label), filter || null, groups);
  }

  #scope(field, node, save) {
    const scope = field.only ? [node.scope ?? []].flat() : node.scope;
    const mode = Array.isArray(scope) ? 'nodes' : scope === 'group' ? 'group' : 'all';
    const select = this.#select('n.scope', mode, [['all', this.model.get(node.z)?.type === 'subflow' ? 'Todo el subflujo' : 'Toda la pestaña'], ['group', 'Los de su mismo grupo'], ['nodes', 'Los nodos elegidos']],
      (next) => save({ [field.name]: { all: null, group: 'group', nodes: [] }[next] }, true));
    const candidates = this.model.inTab(node.z).filter((other) => !['catch', 'status', 'complete', 'comment', 'group', 'junction'].includes(other.type));
    return h('div', {}, field.only ? h('span', { className: 'titulo' }, field.label) : this.#labelled(field.label, select),
      mode === 'nodes' && !candidates.length ? h('p', { className: 'ayuda' }, 'Todavía no hay otros nodos aquí.') : null,
      mode === 'nodes' ? h('div', { className: 'eleccion' }, candidates.map((other) =>
        this.#check(`scope.${other.id}`, `${this.catalog.label(other, this.model)}${other.name ? ` (${other.type})` : ''}`, scope.includes(other.id), (checked) => {
          const now = [this.model.get(node.id).scope ?? []].flat();
          save({ [field.name]: checked ? [...now, other.id] : now.filter((id) => id !== other.id) });
        }))) : null);
  }

  /** Las propiedades de `inject`: `payload` y `topic` se guardan en campos propios. */
  #props(field, node, save) {
    const items = node.props ?? [{ p: 'payload' }, { p: 'topic', vt: 'str' }];
    const read = (item) => {
      if (item.p === 'payload') return { v: node.payload ?? '', vt: node.payloadType ?? (node.payload ? 'str' : 'date') };
      if (item.p === 'topic' && item.v === undefined) return { v: node.topic ?? '', vt: 'str' };
      return { v: item.v ?? '', vt: item.vt ?? 'str' };
    };
    const live = () => this.model.get(node.id).props ?? items;
    const write = (i, name, { v, vt }, rebuild) => {
      const item = { p: name };
      const patch = {};
      if (name === 'payload') Object.assign(patch, { payload: v, payloadType: vt });
      else if (name === 'topic' && vt === 'str') { patch.topic = v; item.vt = 'str'; } else Object.assign(item, { v, vt });
      save({ ...patch, props: live().map((old, j) => (j === i ? item : old)) }, rebuild);
    };
    return this.#rows(field.label, live, (item, i) => {
      const values = read(item);
      let name = item.p;
      const input = this.#text(`props.${i}`, name, (text) => { name = text; write(i, name, values); });
      input.ariaLabel = 'Nombre de la propiedad';
      return [
        h('div', { className: 'prefijo' }, h('span', {}, 'msg.'), input),
        this.#typed(`props.${i}.v`, { name: 'v', typeName: 'vt', label: 'Valor', types: field.types }, values, (patch, rebuild) => {
          Object.assign(values, patch);
          write(i, name, values, rebuild);
        }),
      ];
    }, (props) => save({ props }, true), () => ({ p: '', v: '', vt: 'str' }));
  }

  /** Lo que hace un `trigger` después de enviar: nada (0), esperar o repetir (negativo). */
  #wait(key, field, values, save) {
    const amount = Number(values[field.name]) || 0;
    const mode = amount > 0 ? 'wait' : amount < 0 ? 'loop' : 'block';
    const select = this.#select(`${key}.modo`, mode, [['wait', 'Espera'], ['loop', 'Lo repite cada'], ['block', 'No hace nada hasta que se anule']], (next) => {
      const time = Math.abs(amount) || 250;
      save({ [field.name]: String({ wait: time, loop: -time, block: 0 }[next]), ...(next === 'wait' ? {} : { outputs: 1 }), ...(next === 'block' ? { overrideDelay: 'false' } : {}) }, true);
    });
    const box = this.#labelled(field.label, select);
    if (mode !== 'block') {
      const input = this.#text(key, Math.abs(amount), (text) => { if (Number(text) > 0) save({ [field.name]: String(mode === 'loop' ? -Number(text) : Number(text)) }); }, { type: 'number', min: 0, step: 'any' });
      input.ariaLabel = 'Tiempo';
      const units = this.#select(`${key}.unidad`, values[field.units] || 'ms', [['ms', 'milisegundos'], ['s', 'segundos'], ['min', 'minutos'], ['hr', 'horas']], (unit) => save({ [field.units]: unit }));
      units.ariaLabel = 'Unidad';
      select.after(h('div', { className: 'tipado mitades' }, input, units));
    }
    return box;
  }

  #schedule(field, node, save) {
    const seconds = Number(node.repeat || 0);
    const cron = node[field.cron] ?? '';
    const mode = seconds > 0 ? 'every' : cron ? 'cron' : 'never';
    const select = this.#select('n.repeat', mode, [['never', 'No repetir'], ['every', 'Cada cierto tiempo'], ['cron', 'Con una expresión cron']],
      (next) => save({ repeat: next === 'every' ? '5' : '', [field.cron]: next === 'cron' ? '0 8 * * *' : '' }, true));
    let detail = null;
    if (mode === 'every') {
      let [unit] = UNITS.find(([size]) => seconds % size === 0) ?? [1];
      let amount = seconds / unit;
      const store = () => { if (amount > 0) save({ repeat: String(amount * unit) }); };
      const input = this.#text('n.cada', amount, (text) => { amount = Number(text); store(); }, { type: 'number', min: 0, step: 'any' });
      input.ariaLabel = 'Cada';
      const units = this.#select('n.unidad', String(unit), UNITS.map(([size, label]) => [String(size), label]).reverse(), (size) => { unit = Number(size); store(); });
      units.ariaLabel = 'Unidad';
      detail = h('div', { className: 'tipado mitades' }, input, units);
    } else if (mode === 'cron') {
      detail = this.#text('n.cron', cron, (text) => save({ [field.cron]: text }));
      detail.ariaLabel = 'Expresión cron';
    }
    const box = this.#labelled(field.label, select, mode === 'cron' ? 'Minuto, hora, día, mes y día de la semana. «0 8 * * 1-5»: a las 8, de lunes a viernes.' : null);
    if (detail) select.after(detail);
    return box;
  }

  /** La configuración del nodo como JSON, para lo que no tiene formulario. */
  #json(node) {
    const own = Object.fromEntries(Object.entries(node).filter(([name]) => !STRUCTURE.includes(name) && name !== 'name' && name !== 'd'));
    const problem = h('small', { className: 'problema', role: 'alert' });
    const editor = this.#code('json', JSON.stringify(own, null, 2), 16, (text) => {
      let parsed;
      try { parsed = JSON.parse(text); } catch { problem.textContent = 'No es JSON válido: no se guarda hasta corregirlo.'; return; }
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) { problem.textContent = 'Tiene que ser un objeto.'; return; }
      problem.textContent = '';
      const now = this.model.get(node.id);
      const kept = Object.fromEntries(Object.entries(now).filter(([name]) => STRUCTURE.includes(name) || name === 'name' || name === 'd'));
      this.writing = true;
      this.model.replace(node.id, { ...parsed, ...kept }, `${node.id}/json`);
      this.writing = false;
    });
    return h('div', {}, this.#labelled('Configuración', editor, 'Los mismos campos que en flows.json.'), problem);
  }
}
