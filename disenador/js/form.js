// El panel de la derecha: el formulario del nodo elegido, que sale de su
// descripción, o el de la pestaña si no hay ninguno. Los cambios se aplican al
// escribir; deshacerlos es cosa del modelo.

import { h } from './dom.js';

const TYPES = {
  str: 'texto', num: 'número', bool: 'booleano', json: 'JSON', bin: 'bytes', date: 'fecha y hora',
  msg: 'msg.', flow: 'flow.', global: 'global.', env: 'entorno',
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
function settings({ x, y, wires, ...rest } = {}) {
  return JSON.stringify(rest);
}

function isVisible(field, values) {
  return Object.entries(field.when ?? {}).every(([name, allowed]) =>
    allowed.some((value) => value === (values[name] ?? null) || (value !== null && String(value) === String(values[name]))));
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
  constructor(element, model, catalog, canvas, { removeTab }) {
    this.element = element;
    this.model = model;
    this.catalog = catalog;
    this.canvas = canvas;
    this.removeTab = removeTab;
    this.shown = null;
    this.before = '';
    this.asJson = false;
  }

  /** El nodo del que se enseña el formulario: el elegido o, si no, la pestaña. */
  #target() {
    if (this.canvas.selected.size > 1) return null;
    const [id] = this.canvas.selected;
    return this.model.get(id ?? this.canvas.tab) ?? null;
  }

  /** Se pone al día si ha cambiado algo que no ha escrito él mismo. */
  refresh() {
    const node = this.#target();
    const id = node?.id ?? `varios:${this.canvas.selected.size}`;
    if (this.shown === id && (this.writing || this.before === settings(node ?? {}))) {
      this.before = settings(node ?? {});
      return;
    }
    if (this.shown !== id) this.asJson = false;
    this.shown = id;
    this.render();
  }

  render() {
    const node = this.#target();
    const focused = this.element.contains(document.activeElement) ? document.activeElement.dataset.key : null;
    this.before = settings(node ?? {});
    let content;
    if (!node) content = this.#several();
    else if (node.type === 'tab') content = this.#tab(node);
    else content = this.#node(node);
    this.element.replaceChildren(h('fieldset', { disabled: this.model.readOnly }, content));
    if (focused) this.element.querySelector(`[data-key="${CSS.escape(focused)}"]`)?.focus();
  }

  /** Guarda campos. `rebuild`, si el cambio enseña o esconde otros controles. */
  #save(id, patch, rebuild = false) {
    this.writing = true;
    try {
      this.model.update(id, patch, `${id}/${Object.keys(patch).join()}`);
    } finally {
      this.writing = false;
    }
    if (rebuild) this.render();
  }

  #several() {
    const count = this.canvas.selected.size;
    return [
      h('h2', {}, count ? `${count} nodos elegidos` : 'Sin flujos'),
      count ? h('p', { className: 'ayuda' }, 'Arrastra uno para moverlos todos. Supr los borra y Ctrl+C los copia.') : null,
      count ? this.#deleteButton('Borrar los elegidos', () => this.model.remove(this.canvas.selected)) : null,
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
      this.#labelled('Descripción', this.#code('info', tab.info ?? '', 6, (info) => this.#save(tab.id, { info }))),
      this.#deleteButton('Borrar la pestaña', () => this.removeTab(tab)),
    ];
  }

  #node(node) {
    const description = node.type === 'comment' ? COMMENT : this.catalog.get(node.type);
    const json = this.asJson || !description;
    const known = this.catalog.runs(node) || node.type.startsWith('subflow:');
    const values = { ...node };
    return [
      h('h2', {}, node.type === 'comment' ? 'comentario' : node.type),
      description ? h('p', { className: 'ayuda' }, description.help) : null,
      known ? null : h('p', { className: 'ayuda' }, 'ferrored no tiene este tipo de nodo: lo conserva, pero no lo ejecuta.'),
      this.#labelled('Nombre', this.#text('name', node.name ?? '', (name) => this.#save(node.id, { name }))),
      ...(json ? [this.#json(node)] : description.fields.map((field) => this.#field(field, values, 'n', (patch, rebuild) => this.#save(node.id, patch, rebuild), description, node))),
      this.#check('d', 'Desactivado', node.d === true, (d) => this.#save(node.id, { d })),
      h('div', { className: 'botones' },
        description ? h('button', { type: 'button', onclick: () => { this.asJson = !this.asJson; this.render(); } }, json ? 'Ver el formulario' : 'Editar como JSON') : null,
        this.#deleteButton('Borrar', () => this.model.remove([node.id]))),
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

  #check(key, label, checked, save) {
    const input = h('input', { type: 'checkbox', checked, onchange: () => save(input.checked) });
    input.dataset.key = key;
    return h('label', { className: 'marca' }, input, label);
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
  #typed(key, field, values, save) {
    const options = field.types.map(typeOf);
    const kind = values[field.typeName] ?? options[0].type;
    const option = options.find(({ type }) => type === kind);
    const initial = values[field.name] ?? '';
    const types = this.#select(`${key}.tipo`, kind, options.map(({ type, label }) => [type, label ?? TYPES[type]]), (type) => {
      const next = options.find((other) => other.type === type);
      const fixed = next?.value ?? (type === 'date' ? '' : undefined);
      const wasFixed = option?.value !== undefined || kind === 'date';
      let text = String(values[field.name] ?? '');
      if (fixed !== undefined) text = fixed;
      else if (type === 'bool') text = text === 'false' ? 'false' : 'true';
      else if (wasFixed || kind === 'bool') text = ['msg', 'flow', 'global'].includes(type) ? 'payload' : '';
      save({ [field.typeName]: type, [field.name]: text }, true);
    });
    let control = null;
    if (kind === 'bool') {
      control = this.#select(key, String(initial) === 'true' ? 'true' : 'false', [['true', 'verdadero'], ['false', 'falso']], (text) => save({ [field.name]: text, [field.typeName]: kind }));
    } else if (kind !== 'date' && option?.value === undefined) {
      const check = (input) => {
        let problem = '';
        if (kind === 'num' && Number.isNaN(Number(input.value))) problem = 'No es un número';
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
  #field(field, values, prefix, store, parent, node) {
    if (!isVisible(field, values)) return null;
    // `values` es de todos los controles del nodo (o de la fila): se mantiene
    // al día para que uno no parta de lo que había al pintar el formulario.
    const save = (patch, rebuild) => { Object.assign(values, patch); store(patch, rebuild); };
    const key = `${prefix}.${field.name}`;
    const value = values[field.name];
    // Otros campos pueden depender de este: al cambiarlo hay que rehacerlos.
    const controls = parent.fields.some((other) => field.name in (other.when ?? {}));
    switch (field.kind) {
      case 'text': {
        const input = this.#text(key, value ?? '', (text) => save({ [field.name]: text }), { placeholder: field.placeholder });
        const control = field.prefix ? h('div', { className: 'prefijo' }, h('span', {}, field.prefix), input) : input;
        return this.#labelled(field.label, control, field.help);
      }
      case 'number': {
        const input = this.#text(key, value ?? '', (text, el) => {
          if (el.validity.badInput) return;
          save({ [field.name]: field.text || text === '' ? text : Number(text) });
        }, { type: 'number', min: field.min, max: field.max, step: field.step ?? 'any' });
        return this.#labelled(field.label, input, field.help);
      }
      case 'bool':
        return this.#check(key, field.label, value === true || value === 'true', (checked) => save({ [field.name]: checked }, controls));
      case 'select':
        return this.#labelled(field.label, this.#select(key, String(value ?? ''), field.options, (text) => {
          const patch = { [field.name]: text, ...(field.mirror ? { [field.mirror]: text } : {}) };
          if (!controls) save(patch);
          else save(normalize({ ...(prefix === 'n' ? {} : values), ...patch }, prefix === 'n' ? [] : parent.fields), true);
        }), field.help);
      case 'code':
        return this.#labelled(field.label, this.#code(key, value ?? '', field.rows, (text) => save({ [field.name]: text })), field.help);
      case 'typed':
        return this.#labelled(field.label, this.#typed(key, field, values, save), field.help);
      case 'list': return this.#list(field, node);
      case 'nodes': return this.#scope(field, node, save);
      case 'props': return this.#props(field, node, save);
      case 'schedule': return this.#schedule(field, node, save);
      default: return null;
    }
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
        if (ports?.list === field.name) this.model.updatePorts(node.id, { [field.name]: next, [ports.field]: next.length }, order);
        else this.model.update(node.id, { [field.name]: next });
        this.writing = false;
        this.render();
      },
      () => structuredClone(field.item));
  }

  #scope(field, node, save) {
    const { scope } = node;
    const mode = Array.isArray(scope) ? 'nodes' : scope === 'group' ? 'group' : 'all';
    const select = this.#select('n.scope', mode, [['all', 'Toda la pestaña'], ['group', 'Los de su mismo grupo'], ['nodes', 'Los nodos elegidos']],
      (next) => save({ [field.name]: { all: null, group: 'group', nodes: [] }[next] }, true));
    const candidates = this.model.inTab(node.z).filter((other) => !['catch', 'status', 'complete', 'comment', 'group', 'junction'].includes(other.type));
    return h('div', {}, this.#labelled(field.label, select),
      mode === 'nodes' ? h('div', { className: 'eleccion' }, candidates.map((other) =>
        this.#check(`scope.${other.id}`, `${this.catalog.label(other, this.model)}${other.name ? ` (${other.type})` : ''}`, scope.includes(other.id), (checked) => {
          const now = this.model.get(node.id).scope;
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
