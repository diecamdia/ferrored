// `ui-progress`: una barra de 0 a 100.

import { h } from './dom.js';
import { style } from './style.js';

export function progress(props, { name }) {
  const bar = h('div', { className: 'avance', role: 'progressbar', ariaLabel: props.label || name, ariaValueMin: '0', ariaValueMax: '100' }, h('i'));
  style(bar, '--avance', props.color);
  const reading = h('p', { className: 'leyenda' });
  return {
    element: h('div', { className: 'progreso' }, reading, bar),
    update({ value }) {
      const known = typeof value === 'number';
      bar.firstChild.style.width = `${known ? value : 0}%`;
      bar.toggleAttribute('data-vacia', !known);
      if (known) bar.setAttribute('aria-valuenow', value);
      else bar.removeAttribute('aria-valuenow');
      // Como en Dashboard 2, sin etiqueta no sale el número.
      reading.hidden = known && !props.label;
      const percent = `${Math.ceil(value)} %`;
      reading.replaceChildren(...(known ? [h('span', { className: 'etiqueta' }, props.label), h('b', {}, percent)]
        : [props.label ? h('span', { className: 'etiqueta' }, props.label) : '', h('span', { className: 'sin-dato' }, 'sin datos todavía')]));
    },
  };
}
