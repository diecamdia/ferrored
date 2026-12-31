// Ayudas para crear elementos. Todo el texto entra como texto, nunca como
// HTML: lo que viene de un flujo o de un mensaje no se puede ejecutar.

const SVG = 'http://www.w3.org/2000/svg';

function fill(element, props, children) {
  for (const [key, value] of Object.entries(props ?? {})) {
    if (value === undefined || value === null || value === false) continue;
    if (key.startsWith('on')) element.addEventListener(key.slice(2), value);
    else if (key in element && !(element instanceof SVGElement)) element[key] = value;
    else element.setAttribute(key, value === true ? '' : value);
  }
  element.append(...children.flat().filter((child) => child !== null && child !== undefined));
  return element;
}

/** Un elemento HTML: `h('button', {onclick: f}, 'Texto')`. */
export function h(tag, props, ...children) {
  return fill(document.createElement(tag), props, children);
}

/** Un elemento SVG. */
export function s(tag, props, ...children) {
  return fill(document.createElementNS(SVG, tag), props, children);
}

/** Un icono: `path` es su trazo en un cuadro de 20 × 20. */
export function icon(path) {
  return s('svg', { class: 'dibujo', viewBox: '0 0 20 20', 'aria-hidden': 'true' }, s('path', { d: path }));
}

let toastTimer;

/** Un aviso breve abajo; con `actions` ([texto, función]) se queda hasta cerrarlo. */
export function toast(text, { error = false, actions = [] } = {}) {
  const box = document.querySelector('#aviso');
  const close = () => { box.hidden = true; };
  clearTimeout(toastTimer);
  box.className = error ? 'error' : '';
  box.replaceChildren(
    h('span', {}, text),
    ...actions.map(([label, run]) => h('button', { type: 'button', onclick: () => { close(); run(); } }, label)),
    h('button', { type: 'button', className: 'icono', ariaLabel: 'Cerrar el aviso', onclick: close }, '×'),
  );
  box.hidden = false;
  if (!error && !actions.length) toastTimer = setTimeout(close, 4000);
}

/** Pregunta con varias respuestas; devuelve el valor de la elegida, o `null`. */
export function ask(title, text, options) {
  return new Promise((resolve) => {
    const dialog = h('dialog', { onclose: () => { dialog.remove(); resolve(dialog.returnValue || null); } },
      h('h2', {}, title),
      h('p', {}, text),
      h('div', { className: 'botones' }, options.map(([value, label]) =>
        h('button', { type: 'button', onclick: () => dialog.close(value) }, label))));
    document.body.append(dialog);
    dialog.showModal();
  });
}
