// El panel de depuración: lo que mandan los nodos `debug` y los errores de los
// demás. Los objetos se pueden desplegar.

import { h } from './dom.js';

const LIMIT = 500;
/** El `level` de los eventos que son errores. */
const ERROR = 20;
/** Donde el navegador recuerda si el panel está oculto. */
const HIDDEN = 'ferrored-depuracion-oculta';

/** El valor de un evento `debug`, según lo codifica ferrored (`encode.rs`). */
export function decode({ msg, format = '' }) {
  if (format === 'Object' || format.startsWith('array') || format === 'error') {
    try { return JSON.parse(msg); } catch { return msg; }
  }
  if (format === 'number') return Number(msg);
  if (format === 'boolean') return msg === 'true';
  if (format === 'null') return null;
  if (format === 'undefined') return undefined;
  return msg;
}

/** Los arrays y buffers recortados llegan envueltos: `{__enc__, type, data, length}`. */
function unwrap(value) {
  return value && value.__enc__ ? { items: value.data ?? [], length: value.length, buffer: value.type === 'Buffer' } : null;
}

/** En una línea, para la cabecera. */
export function summary(value, depth = 0) {
  if (value === undefined) return 'undefined';
  if (value === null || typeof value !== 'object') return typeof value === 'string' && depth ? JSON.stringify(value) : String(value);
  const cut = unwrap(value);
  if (cut?.buffer) return `buffer[${cut.length}]`;
  const items = cut?.items ?? value;
  if (Array.isArray(items)) {
    if (depth > 1) return `array[${cut?.length ?? items.length}]`;
    return `[${items.slice(0, 8).map((item) => summary(item, depth + 1)).join(', ')}${items.length > 8 ? ', …' : ''}]`;
  }
  const entries = Object.entries(value);
  if (depth > 1) return '{…}';
  return `{${entries.slice(0, 6).map(([key, item]) => `${key}: ${summary(item, depth + 1)}`).join(', ')}${entries.length > 6 ? ', …' : ''}}`;
}

/** Un valor desplegable: los hijos se crean al abrirlo. */
function tree(value) {
  if (value === null || typeof value !== 'object') {
    return h('span', { className: `valor ${value === null ? 'null' : typeof value}` }, summary(value));
  }
  const details = h('details', {}, h('summary', { className: 'valor' }, summary(value)));
  details.addEventListener('toggle', () => {
    const cut = unwrap(value);
    const entries = Object.entries(cut?.items ?? value);
    details.append(h('ul', {}, entries.map(([key, item]) => h('li', {}, h('span', { className: 'clave' }, key), tree(item))),
      cut && cut.length > cut.items.length ? h('li', {}, `… y ${cut.length - cut.items.length} más`) : null));
  }, { once: true });
  return details;
}

export class DebugPanel {
  /**
   * `toggle` es el botón que lo oculta y lo enseña. `reveal(id)` lleva al nodo;
   * `shown(camino)` dice si es de la pestaña o del subflujo abierto; `label(id)` es su nombre.
   */
  constructor(element, toggle, { reveal, shown, label }) {
    this.element = element;
    this.toggle = toggle;
    this.actions = { reveal, shown, label };
    this.waiting = [];
    this.list = h('ol', { className: 'mensajes', tabIndex: 0, ariaLabel: 'Mensajes de depuración' });
    this.filter = h('select', { ariaLabel: 'Qué mensajes enseñar', onchange: () => this.applyFilter() },
      h('option', { value: 'all' }, 'Todas las pestañas'), h('option', { value: 'tab' }, 'Solo lo que está abierto'));
    element.replaceChildren(
      h('header', {}, h('h2', {}, 'Depuración'), this.filter, h('button', { type: 'button', onclick: () => this.clear() }, 'Limpiar')),
      this.list,
    );
    this.clear();
    toggle.addEventListener('click', () => {
      this.show(element.hidden);
      try {
        if (element.hidden) localStorage.setItem(HIDDEN, '1');
        else localStorage.removeItem(HIDDEN);
      } catch { /* sin permiso: vale hasta que se recargue la página */ }
    });
    let hidden = false;
    try { hidden = localStorage.getItem(HIDDEN) !== null; } catch { /* se queda a la vista */ }
    this.show(!hidden);
  }

  /** Enseña u oculta el panel. Oculto, los mensajes se siguen guardando. */
  show(visible) {
    const { element, list, toggle } = this;
    if (!visible) {
      // Oculto, el navegador olvida por dónde iba.
      this.reading = this.#following() ? null : list.scrollTop;
      if (element.contains(document.activeElement)) toggle.focus();
    }
    element.hidden = !visible;
    if (visible) list.scrollTop = this.reading ?? list.scrollHeight;
    this.missed = { messages: 0, errors: 0 };
    toggle.ariaExpanded = String(visible);
    this.#announce();
  }

  /** Dice en el botón lo que ha llegado con el panel oculto. */
  #announce() {
    const { messages, errors } = this.missed;
    const count = (number) => (number > 99 ? '99+' : String(number));
    const news = [`${messages} ${messages === 1 ? 'mensaje nuevo' : 'mensajes nuevos'}`, errors ? `${errors} con error` : ''];
    this.toggle.title = messages ? news.filter(Boolean).join(', ') : this.element.hidden ? 'Enseñar la depuración' : 'Ocultar la depuración';
    this.toggle.ariaLabel = messages ? `Depuración: ${this.toggle.title}` : 'Depuración';
    this.toggle.replaceChildren(...['Depuración',
      messages && h('span', { className: 'nuevos' }, count(messages)),
      errors && h('span', { className: 'nuevos error' }, `⚠ ${count(errors)}`)].filter(Boolean));
  }

  #following() {
    const { list } = this;
    return list.scrollHeight - list.scrollTop - list.clientHeight < 30;
  }

  clear() {
    this.waiting = [];
    this.list.replaceChildren(h('li', { className: 'nada' }, 'Aquí salen los mensajes de los nodos debug y los errores.'));
  }

  /** Apunta un evento; se pintan juntos, una vez por fotograma. */
  add(event) {
    if (!this.waiting.length) requestAnimationFrame(() => this.#flush());
    this.waiting.push({ event, at: new Date() });
    if (this.element.hidden) {
      this.missed.messages += 1;
      if (event.level === ERROR) this.missed.errors += 1;
    }
    if (this.waiting.length > LIMIT) this.waiting.shift();
  }

  #flush() {
    if (!this.waiting.length) return;
    const { list } = this;
    const following = this.#following();
    list.querySelector('.nada')?.remove();
    list.append(...this.waiting.map(({ event, at }) => this.#row(event, at)));
    this.waiting = [];
    while (list.childElementCount > LIMIT) list.firstElementChild.remove();
    // Si se está leyendo más arriba, no se mueve.
    if (following) list.scrollTop = list.scrollHeight;
    if (this.missed.messages) this.#announce();
  }

  #row(event, at) {
    const error = event.level === ERROR;
    // `path` es pestaña/instancia/…: lo de dentro de un subflujo no está dibujado,
    // así que se señala la instancia.
    const path = event.path ?? event.z ?? '';
    const [, instance] = path.split('/');
    const name = instance
      ? `${this.actions.label(instance) ?? instance} › ${event.name || event._alias}`
      : this.actions.label(event.id) ?? event.name ?? event.id;
    const row = h('li', { className: error ? 'error' : '', hidden: this.filter.value === 'tab' && !this.actions.shown(path) },
      h('time', {}, at.toLocaleTimeString('es', { hour12: false })),
      h('button', { type: 'button', title: 'Ver el nodo', onclick: () => this.actions.reveal(instance ?? event.id) }, name),
      h('span', { className: 'propiedad' }, error ? 'error' : event.property ? `msg.${event.property}` : 'msg'),
      h('div', {}, tree(decode(event))));
    row.dataset.path = path;
    return row;
  }

  applyFilter() {
    for (const row of this.list.children) row.hidden = this.filter.value === 'tab' && row.dataset.path !== undefined && !this.actions.shown(row.dataset.path);
  }
}
