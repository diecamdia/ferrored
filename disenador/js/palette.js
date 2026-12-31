// La paleta y el buscador para añadir nodos desde el propio lienzo.

import { h, icon } from './dom.js';
import { CATEGORIES } from './catalog.js';

const plain = (text) => text.toLowerCase().normalize('NFD').replace(/\p{M}/gu, '');

/** Los nodos cuyo tipo o ayuda contiene el texto; primero, los que empiezan por él. */
export function search(catalog, text) {
  const wanted = plain(text.trim());
  return [...catalog.descriptions.values()]
    .filter((node) => !node.config)
    .filter((node) => plain(node.type).includes(wanted) || (wanted.length > 2 && plain(node.help).includes(wanted)))
    .sort((a, b) => plain(b.type).startsWith(wanted) - plain(a.type).startsWith(wanted));
}

export class Palette {
  /** `drop(tipo, evento)` al soltar en el lienzo y `add(tipo)` al pulsar. */
  constructor(element, catalog, canvas, { drop, add }) {
    this.catalog = catalog;
    this.canvas = canvas;
    this.actions = { drop, add };
    this.list = h('div', { className: 'lista' });
    this.input = h('input', { type: 'search', placeholder: 'Buscar nodo', ariaLabel: 'Buscar nodo', oninput: () => this.render() });
    element.replaceChildren(this.input, this.list);
    this.render();
  }

  render() {
    const found = search(this.catalog, this.input.value);
    const groups = Object.entries(CATEGORIES).map(([category, title]) => {
      const nodes = found.filter((node) => node.category === category);
      return nodes.length ? [h('h2', {}, title), ...nodes.map((node) => this.#item(node))] : [];
    });
    this.list.replaceChildren(...groups.flat());
    if (!found.length) this.list.append(h('p', { className: 'nada' }, 'Ningún nodo coincide.'));
  }

  #item(node) {
    const button = h('button', { type: 'button', className: `ficha f-${node.category}`, title: node.help }, icon(node.icon), node.type);
    // Con teclado (detail 0) no hay arrastre: el clic lo pone en el centro.
    button.addEventListener('click', (event) => { if (event.detail === 0) this.actions.add(node.type); });
    button.addEventListener('pointerdown', (event) => this.#drag(event, node, button));
    return button;
  }

  #drag(event, node, button) {
    if (event.button !== 0 || this.canvas.model.readOnly) return;
    button.setPointerCapture(event.pointerId);
    const sample = this.catalog.create(node.type, '', null, 0, 0);
    let ghost = null;
    const stop = new AbortController();
    const options = { signal: stop.signal };
    button.addEventListener('pointermove', (next) => {
      if (!ghost && Math.hypot(next.clientX - event.clientX, next.clientY - event.clientY) < 4) return;
      ghost ??= document.body.appendChild(h('div', { className: `ficha fantasma f-${node.category}` }, icon(node.icon), node.type));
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
export function quickAdd(event, catalog, filter, pick) {
  let found = [];
  let current = 0;
  const list = h('ul', { role: 'listbox' });
  const input = h('input', { type: 'text', placeholder: 'Añadir nodo', ariaLabel: 'Añadir nodo' });
  const dialog = h('dialog', { className: 'rapido', onclose: () => dialog.remove() }, input, list);
  const choose = (node) => { dialog.close(); if (node) pick(node.type); };
  const render = () => {
    list.replaceChildren(...found.map((node, i) => h('li', {
      role: 'option', ariaSelected: String(i === current), className: `ficha f-${node.category}`, onclick: () => choose(node),
    }, icon(node.icon), node.type)));
    list.children[current]?.scrollIntoView({ block: 'nearest' });
  };
  const update = () => { found = search(catalog, input.value).filter(filter); current = 0; render(); };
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
