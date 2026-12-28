// El indicador: un número en una escala con tramos de color.

import { h, s } from './dom.js';
import { icon } from './icons.js';
import { textOn } from './style.js';

const COLOR = '#0d74ce';
const RADIUS = 100;

/** Un arco de `from` a `to` (0 a 1) de un indicador que abarca `sweep` grados. */
function arc(radius, sweep, from, to) {
  const point = (at) => {
    const angle = ((at * sweep - sweep / 2 - 90) * Math.PI) / 180;
    return `${(radius * Math.cos(angle)).toFixed(2)} ${(radius * Math.sin(angle)).toFixed(2)}`;
  };
  return `M${point(from)}A${radius} ${radius} 0 ${(to - from) * sweep > 180 ? 1 : 0} 1 ${point(to)}`;
}

function dial(props, sweep, at, segments) {
  const { thickness, gap, keyThickness, rounded } = props;
  const inner = RADIUS - keyThickness - gap - thickness / 2;
  const bottom = sweep > 180 ? RADIUS * 0.72 : 0;
  const cap = rounded ? 'round' : 'butt';
  const track = s('path', { d: arc(inner, sweep, 0, 1), class: 'pista', 'stroke-width': thickness, 'stroke-linecap': cap });
  const bar = s('path', { class: 'arco', 'stroke-width': thickness, 'stroke-linecap': cap });
  const needle = props.needle ? s('g', { class: 'aguja' },
    s('path', { d: `M-4 0L0 ${-(inner - thickness / 2 - 4)}L4 0Z` }), s('circle', { r: 7 })) : null;
  const text = props.needle || sweep <= 180 ? bottom + (props.needle ? 34 : -6) : 14;
  const value = s('text', { class: 'cifra', y: text });
  const low = bottom + 15 + (rounded && sweep <= 180 ? thickness / 2 : 0);
  const height = Math.max(bottom, text, low) + 12;
  const keys = keyThickness > 0 ? segments.map(({ from, to, color }) => {
    const path = s('path', { d: arc(RADIUS - keyThickness / 2, sweep, from, to), 'stroke-width': keyThickness, class: 'arco' });
    path.style.stroke = color;
    return path;
  }) : [];
  const edge = inner * Math.sin((sweep / 2) * Math.PI / 180);
  const element = s('svg', { viewBox: `${-RADIUS - 4} ${-RADIUS - 4} ${2 * RADIUS + 8} ${height + RADIUS + 4}`, 'aria-hidden': 'true' },
    track, bar, keys, needle, value,
    s('text', { class: 'limite', x: -edge, y: low }, props.min),
    s('text', { class: 'limite', x: edge, y: low }, props.max));
  return {
    element,
    show(text, number) {
      value.textContent = text;
      const known = number !== undefined;
      bar.toggleAttribute('hidden', !known || at(number) === 0);
      needle?.toggleAttribute('hidden', !known);
      if (!known) return;
      bar.setAttribute('d', arc(inner, sweep, 0, at(number)));
      bar.style.stroke = segments.findLast(({ from }) => at(number) >= from)?.color ?? COLOR;
      if (needle) needle.style.transform = `rotate(${at(number) * sweep - sweep / 2}deg)`;
    },
  };
}

/** Los que se llenan: batería (a lo ancho) y depósito (hacia arriba). */
function vessel(kind, at, segments) {
  const level = h('div', { className: 'nivel' });
  const value = h('strong', { className: 'cifra' });
  return {
    element: h('div', { className: `recipiente ${kind}` }, h('div', { className: 'vaso' }, level), value),
    show(text, number) {
      value.textContent = text;
      const known = number !== undefined;
      level.style.setProperty('--level', `${known ? at(number) * 100 : 0}%`);
      if (known) level.style.backgroundColor = segments.findLast(({ from }) => at(number) >= from)?.color ?? COLOR;
    },
  };
}

function tile(at, segments) {
  const element = h('strong', { className: 'cifra ficha' });
  return {
    element,
    show(text, number) {
      element.textContent = text;
      const color = number === undefined ? '' : segments.findLast(({ from }) => at(number) >= from)?.color ?? COLOR;
      element.style.backgroundColor = color;
      element.style.color = color && textOn(color);
    },
  };
}

export function gauge(props, context) {
  const { min, max } = props;
  const at = (value) => Math.min(Math.max((value - min) / (max - min), 0), 1);
  const segments = props.segments.map(({ from, color }, i, all) => ({
    from: at(from), to: all[i + 1] ? at(all[i + 1].from) : 1, color: CSS.supports('color', color) ? color : COLOR,
  }));
  const face = {
    'gauge-34': () => dial(props, 270, at, segments),
    'gauge-tile': () => tile(at, segments),
    'gauge-battery': () => vessel('bateria', at, segments),
    'gauge-tank': () => vessel('deposito', at, segments),
  }[props.kind]?.() ?? dial(props, 180, at, segments);
  const units = h('span', {});
  // El nombre del tramo dice lo mismo que su color, para quien no lo distinga.
  const segment = h('strong', {});
  const element = h('div', { className: 'indicador', role: 'meter', ariaLabel: props.label || context.name, ariaValueMin: min, ariaValueMax: max },
    props.label || props.icon ? h('div', { className: 'titulo' }, icon(props.icon), props.label) : null,
    face.element, h('div', { className: 'pie' }, units, segment));
  return {
    element,
    rows: 3,
    update({ value }) {
      const known = value !== undefined;
      // Sin la cola de decimales de los cálculos en coma flotante.
      const text = known ? `${props.prefix}${Number(value.toFixed(3))}${props.suffix}` : '–';
      face.show(text, value);
      units.textContent = known ? props.units : 'sin datos todavía';
      units.classList.toggle('sin-dato', !known);
      segment.textContent = (known && props.segments.findLast(({ from }) => value >= from)?.text) || '';
      element.ariaValueNow = known ? value : null;
      element.ariaValueText = known ? `${text} ${props.units}` : 'sin datos todavía';
    },
  };
}
