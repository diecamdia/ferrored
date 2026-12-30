// Las tartas y las rosquillas: un trozo por cada valor de X y, si hay varias
// series, un anillo por cada una.

import { number } from './chart.js';
import { h, s } from './dom.js';
import { style } from './style.js';

/** El radio del agujero de una rosquilla, para uno de 100. */
const HOLE = 40;
/** Un trozo más pequeño no lleva su nombre al lado: se pisaría con otros. */
const SMALLEST = 0.03;

const point = (radius, at) => {
  const angle = (at - 0.25) * 2 * Math.PI;
  return [radius * Math.cos(angle), radius * Math.sin(angle)];
};
const xy = (radius, at) => point(radius, at).map((n) => n.toFixed(2)).join(' ');

/** Un trozo de anillo; `from` y `to`, de 0 a 1, en el sentido del reloj desde arriba. */
function slice(inner, outer, from, to) {
  // Un arco no puede dar la vuelta entera: va en dos mitades.
  const middle = (from + to) / 2;
  const there = `M${xy(outer, from)}A${outer} ${outer} 0 0 1 ${xy(outer, middle)}A${outer} ${outer} 0 0 1 ${xy(outer, to)}`;
  if (!inner) return to - from >= 1 ? `${there}Z` : `${there}L0 0Z`;
  return `${there}${to - from >= 1 ? 'M' : 'L'}${xy(inner, to)}A${inner} ${inner} 0 0 0 ${xy(inner, middle)}A${inner} ${inner} 0 0 0 ${xy(inner, from)}Z`;
}

const percent = (part) => `${number(Math.round(part * 1000) / 10)} %`;

export function pie(props, context) {
  const name = props.label || context.name;
  const empty = h('p', { className: 'sin-dato' }, 'sin datos todavía');
  const title = props.label ? h('div', { className: 'titulo' }, props.label) : null;
  const element = h('div', { className: 'grafica tarta', role: 'group', ariaLabel: name }, title, empty);
  const palette = (Array.isArray(props.colors) ? props.colors : []).filter((color) => CSS.supports('color', color));
  if (!palette.length) palette.push('#0d74ce');
  const color = (index) => palette[index % palette.length];
  style(element, 'color', props.textColor);
  let shown;

  /** El dibujo. Un valor negativo no ocupa sitio. */
  function draw(rings, categories) {
    const hole = props.kind === 'doughnut' ? HOLE : 0;
    const width = (100 - hole) / rings.length;
    const paths = [];
    const marks = [];
    rings.forEach(({ label, values, total }, ring) => {
      const inner = hole + width * ring;
      const outer = inner + width;
      if (!total) { paths.push(s('path', { d: slice(inner, outer, 0, 1), class: 'nada', 'fill-rule': 'evenodd' })); return; }
      let from = 0;
      for (const [index, value] of values) {
        const part = Math.max(value, 0) / total;
        if (!part) continue;
        const path = s('path', { d: slice(inner, outer, from, from + part), 'fill-rule': 'evenodd' },
          s('title', {}, `${label ? `${label} · ` : ''}${categories[index]}: ${number(value)} (${percent(part)})`));
        path.style.fill = color(index);
        paths.push(path);
        // Sin leyenda, el nombre va al lado del anillo de fuera.
        if (!props.legend && ring === rings.length - 1 && part >= SMALLEST) {
          const at = from + part / 2;
          const [x, y] = point(112, at);
          const side = x < 0 ? -1 : 1;
          marks.push(s('path', { d: `M${xy(101, at)}L${x.toFixed(2)} ${y.toFixed(2)}h${side * 5}`, class: 'guia' }),
            s('text', { x: x + side * 9, y, 'text-anchor': side < 0 ? 'end' : 'start' }, `${categories[index]} ${percent(part)}`));
        }
        from += part;
      }
    });
    const [wide, high] = props.legend ? [102, 102] : [215, 122];
    return s('svg', { viewBox: `${-wide} ${-high} ${2 * wide} ${2 * high}`, role: 'img', 'aria-label': describe(rings, categories) }, paths, marks);
  }

  /** Lo mismo, para quien no lo ve. */
  const describe = (rings, categories) => rings.map(({ label, values }) =>
    `${label ? `${label}: ` : ''}${values.map(([index, value]) => `${categories[index]} ${number(value)}`).join(', ')}`).join('. ');

  function legend(rings, categories) {
    const several = rings.length > 1;
    const used = [...new Set(rings.flatMap(({ values }) => values.map(([index]) => index)))].sort((a, b) => a - b);
    const cell = ({ values, total }, index) => {
      const value = new Map(values).get(index);
      const part = total && value !== undefined ? Math.max(value, 0) / total : null;
      return several ? [h('td', {}, number(value))] : [h('td', {}, number(value)), h('td', {}, part === null ? '' : percent(part))];
    };
    const mark = (index) => {
      const box = h('i', {});
      box.style.background = color(index);
      return box;
    };
    return h('table', {},
      several ? h('thead', {}, h('tr', {}, h('td', {}), rings.map(({ label }) => h('th', { scope: 'col' }, label)))) : null,
      h('tbody', {}, used.map((index) => h('tr', {}, h('th', { scope: 'row' }, mark(index), categories[index]), rings.flatMap((ring) => cell(ring, index))))));
  }

  return {
    element,
    rows: 8,
    update(state) {
      const { series = new Map(), categories = [] } = state.chart ?? {};
      const rings = [...series].map(([label, { x, y }]) => {
        const values = x.map((index, i) => [index, y[i]]).sort(([a], [b]) => a - b);
        return { label, values, total: values.reduce((sum, [, value]) => sum + Math.max(value, 0), 0) };
      });
      const now = JSON.stringify([rings, categories]);
      if (now === shown) return;
      shown = now;
      empty.hidden = rings.length > 0;
      element.replaceChildren(...[title, empty, ...(rings.length ? [draw(rings, categories), props.legend ? legend(rings, categories) : null] : [])].filter(Boolean));
    },
  };
}
