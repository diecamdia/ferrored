// Los widgets. Cada uno es `(props, contexto) => { element, update(estado) }`,
// donde el estado es lo último que ferrored sabe de él. Lo que viene de un
// flujo se pinta siempre como texto, nunca como HTML.

import { h } from './dom.js';

/** Pone un estilo si el valor es válido; si no, lo deja como estaba. */
function style(element, property, value) {
  if (value && CSS.supports(property, value)) element.style.setProperty(property, value);
}

const LAYOUTS = ['row-left', 'row-center', 'row-right', 'row-spread', 'col-center'];

function text(props) {
  const value = h('span', { className: 'valor' });
  const layout = LAYOUTS.includes(props.layout) ? props.layout : 'row-spread';
  const element = h('div', { className: `texto ${layout}${props.wrap ? ' partido' : ''}` },
    props.label ? h('span', { className: 'etiqueta' }, props.label) : null, value);
  style(element, 'color', props.color);
  style(element, 'font-size', props.fontSize ? `${props.fontSize}px` : '');
  style(element, 'font-family', props.font);
  return {
    element,
    update(state) {
      const known = state.value !== undefined;
      value.classList.toggle('sin-dato', !known);
      value.textContent = known ? state.value : 'sin datos todavía';
      value.title = known ? state.value : '';
    },
  };
}

function spacer() {
  return { element: h('div', {}), update() {} };
}

function missing(spec) {
  return {
    element: h('div', { className: 'aviso-widget' }, `«${spec.name}»: ferrored no tiene el nodo ${spec.type}.`),
    update() {},
  };
}

const WIDGETS = { 'ui-text': text };

export function createWidget(spec, context) {
  if (spec.type === 'ui-spacer') return spacer();
  const create = spec.props && WIDGETS[spec.type];
  const widget = create ? create(spec.props, { ...context, id: spec.id }) : missing(spec);
  widget.update({});
  return widget;
}
