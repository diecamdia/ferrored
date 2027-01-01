// `ui-template`: lo que sale de una template, que ferrored manda como un árbol
// de etiquetas, atributos y textos ya calculados (src/nodes/panel/template/). Se
// crea de uno en uno, sin interpretar HTML, y va en su propio árbol de sombra: sus
// estilos no salen de ahí, ni los de la página entran.

import { h } from './dom.js';

// Las mismas que en markup.rs: si algo se colara en ferrored, aquí no pasaría.
const TAGS = new Set('a abbr address article aside b bdi bdo blockquote br caption cite code col colgroup dd del details dfn div dl dt em figcaption figure footer h1 h2 h3 h4 h5 h6 header hr i img ins kbd li main mark meter nav ol p pre progress q rp rt ruby s samp section small span strong sub summary sup table tbody td tfoot th thead time tr u ul var wbr'.split(' '));
const LINK = /^(?:(?:https?|mailto|tel):|(?![a-z][a-z\d+.-]*:))/i;

/** Lo de siempre en los navegadores, sin márgenes, como en Dashboard 2. */
const BASE = new CSSStyleSheet();
BASE.replaceSync(`
  *, ::before, ::after { box-sizing: border-box; margin: 0; padding: 0; }
  :host { display: block; overflow-wrap: anywhere; }
  ul, ol { padding-left: 1.6em; }
  img { max-width: 100%; vertical-align: middle; }
  a { color: inherit; }
  [hidden] { display: none !important; }
`);

/** Las fotos que se siguen enseñando. */
export function keepImages(before, tree) {
  const kept = new Map();
  const visit = (nodes) => nodes.forEach((node) => {
    if (before?.has(node.image)) kept.set(node.image, before.get(node.image));
    visit(node.in ?? []);
  });
  visit(tree);
  return kept;
}

function allowed(name, value) {
  if (name === 'src') return /^data:image\//i.test(value);
  if (name === 'href') return LINK.test(value);
  return /^[a-z-]+$/.test(name) && !/^(?:on|style$|srcdoc$|id$)/.test(name);
}

/** Lo último que se ha puesto en cada elemento. */
const made = new WeakMap();

/** Pone la foto de una `img` cuando llega; hasta entonces sigue la de antes. */
function photo(element, number, images) {
  const state = made.get(element);
  if (state.photo === number) return;
  state.waiting = [...(state.waiting ?? []).filter((other) => other !== number), number];
  // Con una red lenta puede llegar una anterior: mejor esa que ninguna.
  const at = state.waiting.findLastIndex((wanted) => images.has(wanted));
  if (at < 0) return;
  state.photo = state.waiting[at];
  state.waiting = state.waiting.slice(at + 1);
  const data = images.get(state.photo);
  if (allowed('src', data)) element.src = data;
}

function adjust(element, node, images) {
  const before = made.get(element) ?? {};
  // Solo lo que cambia: un <details> que alguien ha abierto sigue abierto.
  for (const [name, value] of Object.entries(node.set ?? {})) {
    if (before.set?.[name] !== value && allowed(name, value)) element.setAttribute(name, value);
  }
  for (const name of Object.keys(before.set ?? {})) if (node.set?.[name] === undefined) element.removeAttribute(name);
  for (const [name, value] of Object.entries(node.style ?? {})) if (before.style?.[name] !== value) element.style.setProperty(name, value);
  for (const name of Object.keys(before.style ?? {})) if (node.style?.[name] === undefined) element.style.removeProperty(name);
  made.set(element, { ...before, set: node.set, style: node.style });
  if (node.set?.target) element.rel = 'noopener noreferrer';
  if (node.image) photo(element, node.image, images);
  else if (before.photo) { if (!node.set?.src) element.removeAttribute('src'); made.get(element).photo = undefined; }
  fill(element, node.in ?? [], images);
}

/** Deja en `parent` lo que dice el árbol, aprovechando lo que ya hay. */
function fill(parent, nodes, images) {
  nodes.forEach((node, at) => {
    const old = parent.childNodes[at];
    if (typeof node === 'string') {
      if (old?.nodeType === Node.TEXT_NODE) { if (old.data !== node) old.data = node; } else if (old) old.replaceWith(node);
      else parent.append(node);
      return;
    }
    const same = old?.nodeType === Node.ELEMENT_NODE && old.localName === node.tag;
    const element = same ? old : document.createElement(TAGS.has(node.tag) ? node.tag : 'span');
    adjust(element, node, images);
    if (same) return;
    if (old) old.replaceWith(element);
    else parent.append(element);
  });
  while (parent.childNodes.length > nodes.length) parent.lastChild.remove();
}

export function template(props) {
  const host = h('div');
  const root = host.attachShadow({ mode: 'open' });
  const own = new CSSStyleSheet();
  own.replaceSync(props.css);
  root.adoptedStyleSheets = [BASE, own];
  return {
    // Con otra caja por fuera: sus estilos no pueden sacarla de su sitio.
    element: h('div', { className: 'plantilla' }, host),
    update({ tree, images }) {
      if (tree) fill(root, tree, images);
    },
  };
}
