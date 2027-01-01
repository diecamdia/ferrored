// Los widgets. Cada uno es `(props, contexto) => { element, update(estado),
// online(hayConexion) }`, donde el estado es lo último que ferrored sabe de él.
// `online` solo la tienen los mandos, y `draft()` y `restore(borrador)`, los que
// guardan algo a medio escribir. Lo que viene de un flujo se pinta siempre como
// texto, nunca como HTML (ver también template.js).

import { chart } from './chart.js';
import { buttonGroup, dropdown, radioGroup } from './choices.js';
import { button, slider, toggle } from './controls.js';
import { h } from './dom.js';
import { form } from './form.js';
import { gauge } from './gauge.js';
import { led } from './led.js';
import { numberInput, textInput } from './inputs.js';
import { pie } from './pie.js';
import { progress } from './progress.js';
import { style } from './style.js';
import { table } from './table.js';
import { template } from './template.js';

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

const WIDGETS = {
  'ui-text': text,
  'ui-button': button,
  'ui-switch': toggle,
  'ui-slider': slider,
  'ui-dropdown': dropdown,
  'ui-radio-group': radioGroup,
  'ui-button-group': buttonGroup,
  'ui-text-input': textInput,
  'ui-number-input': numberInput,
  'ui-form': form,
  'ui-gauge': gauge,
  'ui-led': led,
  'ui-chart': (props, context) => (['pie', 'doughnut'].includes(props.kind) ? pie : chart)(props, context),
  'ui-table': table,
  'ui-progress': progress,
  'ui-template': template,
  'ui-spacer': spacer,
};

export function createWidget(spec, context) {
  const create = spec.props && WIDGETS[spec.type];
  const widget = create ? create(spec.props, { ...context, id: spec.id, name: spec.name, height: spec.height }) : missing(spec);
  return widget;
}
