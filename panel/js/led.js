// `ui-led`: una luz con un color para cada valor.

import { h } from './dom.js';
import { style } from './style.js';

const ALIGN = { center: 'center', right: 'flex-end' };

export function led(props, { name }) {
  const bulb = h('span', { className: `luz ${props.shape === 'square' ? 'cuadrada' : ''}`, role: 'img' });
  bulb.classList.toggle('borde', props.border);
  const label = h('span', { className: 'etiqueta' }, props.label);
  const reading = h('span', { className: 'sin-dato' }, 'sin datos todavía');
  const text = h('span', { className: 'rotulo' }, label, reading);
  text.style.justifyContent = ALIGN[props.alignment] ?? 'flex-start';
  const element = h('div', { className: `led ${props.placement === 'right' ? 'a-la-derecha' : ''}` }, text, bulb);
  return {
    element,
    update({ value, color }) {
      const known = value !== undefined;
      reading.hidden = known;
      text.hidden = known && !props.label;
      bulb.style.removeProperty('--luz');
      const lit = known && style(bulb, '--luz', color);
      bulb.classList.toggle('encendida', lit);
      bulb.classList.toggle('brilla', lit && props.glow);
      // El color solo no basta: el valor también se puede leer.
      const shown = typeof value === 'string' ? value : JSON.stringify(value);
      const state = known ? `${shown}${lit ? '' : ' (sin color)'}` : 'sin datos todavía';
      bulb.ariaLabel = `${props.label || name}: ${state}`;
      bulb.title = state;
    },
  };
}
