// Los grupos que se abren en una ventana, encima de la página. Los abren un
// botón o el flujo, y lo que está abierto es cosa de cada pantalla.

import { h } from './dom.js';

/** `layer` es donde van; mientras hay alguna, `behind` no se puede usar. */
export function windows(layer, behind) {
  /** Las que hay que enseñar, por id y de abajo arriba, y si son `modal`. */
  const wanted = new Map();
  /** Las de la página, por id. */
  let present = new Map();
  /** Dónde estaba el teclado al abrir cada una. */
  const origins = new Map();

  function paint() {
    let top = null;
    for (const [id, own] of present) own.veil.hidden = !wanted.has(id);
    for (const id of wanted.keys()) {
      if (!present.has(id)) continue;
      top = present.get(id);
      layer.append(top.veil);
    }
    for (const own of present.values()) own.veil.inert = own !== top;
    for (const element of behind) element.inert = top !== null;
    return top;
  }

  function close(id) {
    if (!wanted.delete(id) || !present.has(id)) return;
    const top = paint();
    const origin = origins.get(id);
    origins.delete(id);
    // El teclado vuelve a donde estaba.
    if (origin?.isConnected && !origin.closest('[inert], [hidden]')) origin.focus();
    else top?.element.focus();
  }

  return {
    /** Abre una ventana, o la pone encima. Si es de otra página, se abre al ir. */
    open(id, modal = false) {
      const had = wanted.has(id);
      wanted.delete(id);
      wanted.set(id, modal);
      if (!present.has(id)) return;
      if (!had) origins.set(id, document.activeElement);
      paint();
      if (!present.get(id).element.contains(document.activeElement)) present.get(id).element.focus();
    },
    close,
    /** Las de la página que se acaba de pintar: `[{ id, name, title, units, content }]`. */
    mount(groups) {
      const focused = layer.contains(document.activeElement);
      present = new Map(groups.map(({ id, name, title, units, content }) => {
        const element = h('section', { className: 'grupo ventana', role: 'dialog', ariaLabel: name || 'Ventana', tabIndex: -1 },
          h('header', {}, h('h2', {}, title ? name : ''),
            h('button', { type: 'button', className: 'cerrar', ariaLabel: 'Cerrar', onclick: () => close(id) }, '×')),
          content);
        element.setAttribute('aria-modal', 'true');
        element.style.setProperty('--units', units);
        const veil = h('div', { className: 'velo', hidden: true }, element);
        // Arrastrar desde dentro, al elegir un texto, no es pulsar fuera.
        let outside = false;
        veil.addEventListener('pointerdown', (event) => { outside = event.target === veil; });
        veil.addEventListener('click', (event) => { if (outside && event.target === veil && !wanted.get(id)) close(id); });
        veil.addEventListener('keydown', (event) => {
          if (event.key !== 'Escape' || event.defaultPrevented) return;
          close(id);
        });
        return [id, { element, veil }];
      }));
      layer.replaceChildren(...[...present.values()].map(({ veil }) => veil));
      const top = paint();
      if (top && (focused || document.activeElement === document.body)) top.element.focus();
    },
    /** Se deja la página: las abiertas se cierran. */
    leave() {
      for (const id of present.keys()) wanted.delete(id);
      origins.clear();
      present = new Map();
      layer.replaceChildren();
      paint();
    },
  };
}
