// La paleta y el buscador para añadir nodos desde el propio lienzo.

import { h, icon } from './dom.js';
import { CATEGORIES } from './catalog.js';

const plain = (text) => text.toLowerCase().normalize('NFD').replace(/\p{M}/gu, '');

/** Los nodos cuyo tipo o ayuda contiene el texto; primero, los que empiezan por él. */
export function search(catalog, text, model) {
  const wanted = plain(text.trim());
  const name = (node) => plain(node.label ?? node.type);
  return [...catalog.subflows(model), ...catalog.descriptions.values()]
    .filter((node) => !node.config)
    .filter((node) => name(node).includes(wanted) || (wanted.length > 2 && plain(node.help).includes(wanted)))
    .sort((a, b) => name(b).startsWith(wanted) - name(a).startsWith(wanted));
}

export class Palette {
  /**
   * `drop(tipo, evento)` al soltar en el lienzo y `add(tipo)` al pulsar.
   * `open(id)` abre un subflujo y `create()` hace uno nuevo.
   */
  constructor(element, catalog, canvas, { drop, add, open, create }) {
    this.catalog = catalog;
    this.canvas = canvas;
    this.actions = { drop, add, open, create };
    this.list = h('div', { className: 'lista' });
    this.input = h('input', { type: 'search', placeholder: 'Buscar nodo', ariaLabel: 'Buscar nodo', oninput: () => this.render() });
    element.replaceChildren(this.input, this.list);
    this.render();
  }

  /** Se pone al día si han cambiado los subflujos o dónde se pueden poner. */
  refresh() {
    if (this.before !== this.#state()) this.render();
  }

  #state() {
    const { model, tab } = this.canvas;
    return JSON.stringify([model.readOnly, this.catalog.subflows(model).map((node) => [node, model.loops(node.subflow, tab)])]);
  }

  render() {
    const { model } = this.canvas;
    this.before = this.#state();
    const focused = this.list.contains(document.activeElement) ? document.activeElement.dataset.key : null;
    const found = search(this.catalog, this.input.value, model);
    const groups = Object.entries(CATEGORIES).map(([category, title]) => {
      const nodes = found.filter((node) => node.category === category);
      return nodes.length ? [h('h2', {}, title), ...nodes.map((node) => this.#item(node))] : [];
    });
    const subflows = found.filter((node) => node.subflow).sort((a, b) => a.label.localeCompare(b.label, 'es'));
    const create = !this.input.value.trim() && !model.readOnly;
    this.list.replaceChildren(...[
      (subflows.length || create) && h('h2', {}, 'Subflujos'),
      ...subflows.map((node) => this.#subflow(node)),
      create && h('button', { type: 'button', className: 'nuevo', onclick: () => this.actions.create() }, '+ Subflujo nuevo'),
    ].filter(Boolean), ...groups.flat());
    if (focused) this.list.querySelector(`[data-key="${CSS.escape(focused)}"]`)?.focus();
    if (!found.length) this.list.append(h('p', { className: 'nada' }, 'Ningún nodo coincide.'));
  }

  /** Un subflujo lleva al lado el botón que lo abre. Donde no cabe, dice por qué. */
  #subflow(node) {
    const { model, tab } = this.canvas;
    const item = this.#item(node);
    const problem = model.loops(node.subflow, tab);
    if (problem) {
      item.ariaDisabled = 'true';
      item.title = `No se puede poner aquí: ${problem}.`;
    }
    const verb = model.readOnly ? 'Ver' : 'Editar';
    const edit = h('button', { type: 'button', className: 'icono', title: `${verb} el subflujo`, ariaLabel: `${verb} el subflujo ${node.label}`, onclick: () => this.actions.open(node.subflow) }, '✎');
    edit.dataset.key = `${node.type}/abrir`;
    return h('div', { className: 'con-boton' }, item, edit);
  }

  #item(node) {
    const button = h('button', { type: 'button', className: `ficha f-${node.category}`, title: node.help }, icon(node.icon), h('span', {}, node.label ?? node.type));
    button.dataset.key = node.type;
    // Con teclado (detail 0) no hay arrastre: el clic lo pone en el centro.
    button.addEventListener('click', (event) => { if (event.detail === 0) this.actions.add(node.type); });
    button.addEventListener('pointerdown', (event) => this.#drag(event, node, button));
    return button;
  }

  #drag(event, node, button) {
    if (event.button !== 0 || this.canvas.model.readOnly) return;
    button.setPointerCapture(event.pointerId);
    const sample = this.catalog.create(node.type, '', null, 0, 0, this.canvas.model);
    let ghost = null;
    const stop = new AbortController();
    const options = { signal: stop.signal };
    button.addEventListener('pointermove', (next) => {
      if (!ghost && Math.hypot(next.clientX - event.clientX, next.clientY - event.clientY) < 4) return;
      ghost ??= document.body.appendChild(h('div', { className: `ficha fantasma f-${node.category}` }, icon(node.icon), h('span', {}, node.label ?? node.type)));
      ghost.style.left = `${next.clientX}px`;
      ghost.style.top = `${next.clientY}px`;
      this.canvas.highlightAt(this.canvas.contains(next) ? next : null, sample);
    }, options);
    const end = (last, cancelled) => {
      stop.abort();
      ghost?.remove();
      this.canvas.highlightAt(null);
      if (cancelled) return;
      if (!ghost) this.actions.add(node.type);
      else if (this.canvas.contains(last)) this.actions.drop(node.type, last);
    };
    button.addEventListener('pointerup', (last) => end(last, false), options);
    button.addEventListener('pointercancel', (last) => end(last, true), options);
  }
}

/** El buscador que sale en el lienzo. `pick(tipo)`; `filter` limita los tipos. */
export function quickAdd(event, catalog, model, filter, pick) {
  let found = [];
  let current = 0;
  const list = h('ul', { role: 'listbox' });
  const input = h('input', { type: 'text', placeholder: 'Añadir nodo', ariaLabel: 'Añadir nodo' });
  const dialog = h('dialog', { className: 'rapido', onclose: () => dialog.remove() }, input, list);
  const choose = (node) => { dialog.close(); if (node) pick(node.type); };
  const render = () => {
    list.replaceChildren(...found.map((node, i) => h('li', {
      role: 'option', ariaSelected: String(i === current), className: `ficha f-${node.category}`, onclick: () => choose(node),
    }, icon(node.icon), h('span', {}, node.label ?? node.type))));
    list.children[current]?.scrollIntoView({ block: 'nearest' });
  };
  const update = () => { found = search(catalog, input.value, model).filter(filter); current = 0; render(); };
  input.addEventListener('input', update);
  input.addEventListener('keydown', (key) => {
    if (key.key === 'Enter') { key.preventDefault(); choose(found[current]); }
    if (key.key === 'ArrowDown' || key.key === 'ArrowUp') {
      key.preventDefault();
      current = Math.max(0, Math.min(found.length - 1, current + (key.key === 'ArrowDown' ? 1 : -1)));
      render();
    }
  });
  dialog.addEventListener('click', (click) => { if (click.target === dialog) dialog.close(); });
  document.body.append(dialog);
  dialog.style.left = `${Math.min(event.clientX, innerWidth - 220)}px`;
  dialog.style.top = `${Math.min(event.clientY, innerHeight - 320)}px`;
  update();
  dialog.showModal();
  input.focus();
}
