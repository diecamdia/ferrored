// Las gráficas, con uPlot (en `vendor/`). ferrored manda todos los puntos al
// conectar y, después, solo los nuevos.

/* global uPlot */
import { h } from './dom.js';
import { style, textOn, translucent } from './style.js';

/** Suma lo que llega a los puntos que ya había. */
export function mergePoints(old, { reset, cut, categories, series }, limit) {
  const all = reset || !old ? { series: new Map() } : old;
  all.categories = categories;
  for (const [name, [x, y]] of Object.entries(series)) {
    const own = all.series.get(name) ?? { x: [], y: [] };
    for (let i = 0; i < x.length; i++) { own.x.push(x[i]); own.y.push(y[i]); }
    all.series.set(name, own);
  }
  for (const own of all.series.values()) {
    let drop = 0;
    if (cut !== null) while (drop < own.x.length && own.x[drop] <= cut) drop++;
    if (limit) drop = Math.max(drop, own.x.length - limit);
    if (drop > 0) { own.x.splice(0, drop); own.y.splice(0, drop); }
  }
  return all;
}

/** Pinta lo que haga falta sin ocupar más de 10 ms de cada fotograma: con
 * muchas gráficas rápidas, unas esperan a las otras y la página sigue viva. */
const dirty = new Set();
let painting = false;
function paint(now = performance.now()) {
  painting = false;
  for (const draw of dirty) {
    dirty.delete(draw);
    draw();
    if (performance.now() - now > 10) break;
  }
  if (dirty.size) schedule();
}
function schedule(draw) {
  if (draw) dirty.add(draw);
  if (painting) return;
  painting = true;
  requestAnimationFrame(() => paint());
}

/** Los puntos de una serie por orden de X y, si se repite una X, el último. */
function sorted({ x, y }) {
  let ordered = true;
  for (let i = 1; i < x.length && ordered; i++) ordered = x[i] > x[i - 1];
  if (ordered) return { x, y };
  const last = new Map();
  for (let i = 0; i < x.length; i++) last.set(x[i], y[i]);
  const keys = [...last.keys()].sort((a, b) => a - b);
  return { x: keys, y: keys.map((key) => last.get(key)) };
}

/** Todas las series sobre las mismas X, con huecos donde una no tiene punto. */
function align(list) {
  const own = list.map(sorted);
  if (own.length === 1) return [own[0].x, own[0].y];
  const xs = Float64Array.from(own.flatMap(({ x }) => x)).sort().filter((x, i, all) => x !== all[i - 1]);
  return [xs, ...own.map(({ x, y }) => {
    let at = 0;
    return Array.from(xs, (value) => (x[at] === value ? y[at++] : null));
  })];
}

/** Rellena los huecos entre dos puntos en línea recta, para poder apilar. */
function fill(xs, ys) {
  const full = ys.map((y) => y ?? 0);
  let before = -1;
  for (let i = 0; i < ys.length; i++) {
    if (ys[i] === null) continue;
    if (before >= 0) {
      for (let j = before + 1; j < i; j++) {
        full[j] = ys[before] + ((ys[i] - ys[before]) * (xs[j] - xs[before])) / (xs[i] - xs[before]);
      }
    }
    before = i;
  }
  return full;
}

const two = (n) => String(n).padStart(2, '0');
const day = (date) => `${date.getDate()}/${date.getMonth() + 1}`;
const clock = (date, step) => `${two(date.getHours())}:${two(date.getMinutes())}${step < 60000 ? `:${two(date.getSeconds())}` : ''}`;

/** Las marcas del eje de tiempo; el día, en la primera y cuando cambia. */
function times(chart, marks, axis, space, step) {
  let last = '';
  return marks.map((mark) => {
    const date = new Date(mark);
    if (step >= 86400000) return day(date);
    const today = day(date);
    const text = today === last ? clock(date, step) : `${clock(date, step)}\n${today}`;
    last = today;
    return text;
  });
}

/** Las separaciones del eje Y cuando solo hay números enteros. */
const WHOLE = Array.from({ length: 15 }, (_, i) => [1, 2, 5].map((n) => n * 10 ** i)).flat();

export const number = (value) => (value === null || value === undefined ? '–' : String(Number(value.toPrecision(6))));

export function chart(props, context) {
  if (props.unsupported) {
    return {
      element: h('div', { className: 'aviso-widget' }, `«${context.name}»: ferrored no pinta gráficas de tipo ${props.unsupported}.`),
      update() {},
    };
  }
  const counts = props.kind === 'histogram';
  const bars = props.kind === 'bar' || counts;
  const plot = h('div', { className: 'lienzo' });
  const empty = h('p', { className: 'sin-dato' }, 'sin datos todavía');
  const element = h('div', { className: 'grafica', role: 'group', ariaLabel: props.label || context.name },
    props.label ? h('div', { className: 'titulo' }, props.label) : null, plot, empty);
  const palette = (Array.isArray(props.colors) ? props.colors : []).filter((color) => CSS.supports('color', color));
  if (!palette.length) palette.push('#0d74ce');

  let data = null;
  let view = null;
  let drawn = '';
  /** Lo que se ha dibujado: `raw` sin apilar, para la leyenda. */
  let raw = [];
  let slots = 1;

  /** Los datos como los quiere uPlot. */
  function table() {
    const list = [...data.series.values()];
    if (props.axis !== 'category') {
      const [xs, ...ys] = align(list);
      raw = ys;
      slots = 1;
      if (!props.stacked) return [xs, ...ys];
      let below = xs.map ? Array.from(xs, () => 0) : [];
      return [xs, ...ys.map((y) => (below = fill(xs, y).map((value, i) => value + below[i])))];
    }
    const names = data.categories;
    const by = list.map(({ x, y }) => {
      const row = names.map(() => (counts ? 0 : null));
      x.forEach((at, i) => { row[at] = y[i]; });
      return row;
    });
    raw = by;
    // Barras juntas: cada serie tiene su hueco dentro de la categoría.
    slots = bars && !props.stacked ? list.length : 1;
    if (slots > 1) {
      const xs = names.flatMap((_, i) => list.map((__, j) => i * (slots + 1) + j));
      return [xs, ...by.map((row, j) => xs.map((_, k) => (k % slots === j ? row[Math.floor(k / slots)] : null)))];
    }
    const xs = names.map((_, i) => i);
    if (!props.stacked) return [xs, ...by];
    let below = xs.map(() => 0);
    return [xs, ...by.map((row) => (below = row.map((value, i) => (value ?? 0) + below[i])))];
  }

  /** El punto de una serie más cercano al cursor. */
  function nearest(chart, series, index) {
    if (series === 0) return index;
    if (slots > 1) return Math.floor(index / slots);
    // En otra categoría hay otra cosa: el valor de al lado engañaría.
    if (props.axis === 'category') return index;
    const row = raw[series - 1];
    if (!row || row[index] !== null) return index;
    for (let away = 1; away < row.length; away++) {
      if ((row[index - away] ?? null) !== null) return index - away;
      if ((row[index + away] ?? null) !== null) return index + away;
    }
    return index;
  }

  function create(rows) {
    const ink = getComputedStyle(element).color;
    const text = CSS.supports('color', props.textColor ?? '') ? props.textColor : ink;
    const lines = CSS.supports('color', props.gridColor ?? '') ? props.gridColor : translucent(textOn(textOn(ink) === '#ffffff' ? '#ffffff' : '#000000'), 0.14);
    const category = props.axis === 'category';
    const names = [...data.series.keys()];
    const count = data.categories.length;
    const { linear, stepped, spline, bars: columns } = uPlot.paths;
    const paths = bars ? columns({ size: [0.86, 80], radius: props.stacked ? 0 : 0.08 })
      : props.kind === 'scatter' ? () => null
        : props.interpolation === 'step' ? stepped({ align: 1 })
          : ['', 'linear'].includes(props.interpolation) ? linear() : spline();
    const zero = bars || props.kind === 'area';
    const axis = { stroke: text, grid: { stroke: lines, width: 1 }, ticks: { stroke: lines, width: 1 }, font: '12px system-ui, sans-serif', labelFont: '12px system-ui, sans-serif' };
    view = new uPlot({
      ...room(),
      ms: 1,
      cursor: { drag: { x: false, y: false }, dataIdx: nearest, points: { show: !bars && slots === 1 && !props.stacked } },
      legend: { show: props.legend },
      scales: {
        x: {
          time: props.axis === 'time',
          range: (chart, from, to) => {
            if (category) return slots > 1 ? [-1, count * (slots + 1) - 1] : [-0.6, count - 0.4];
            const pad = bars ? (to - from || 2) / Math.max(chart.data[0].length, 2) / 1.6 : from === to ? 1 : 0;
            return [props.xmin ?? from - pad, props.xmax ?? to + pad];
          },
        },
        y: {
          range: (chart, low, high) => {
            if (low === null) return [props.ymin ?? 0, props.ymax ?? 1];
            const [from, to] = uPlot.rangeNum(zero ? Math.min(low, 0) : low, zero ? Math.max(high, 0) : high, 0.1, true);
            const range = [props.ymin ?? (zero && low >= 0 ? 0 : from), props.ymax ?? to];
            return range[0] < range[1] ? range : [range[0], range[0] + 1];
          },
        },
      },
      axes: [
        {
          ...axis,
          ...(props.xLabel ? { label: props.xLabel } : {}),
          ...(category ? {
            splits: (chart) => {
              const every = Math.ceil((count * 70) / chart.bbox.width * devicePixelRatio) || 1;
              return data.categories.map((_, i) => (slots > 1 ? i * (slots + 1) + (slots - 1) / 2 : i)).filter((_, i) => i % every === 0);
            },
            values: (chart, marks) => marks.map((mark) => data.categories[Math.floor(slots > 1 ? mark / (slots + 1) : mark)]),
          } : props.axis === 'time' ? { values: times } : {}),
        },
        { ...axis, ...(props.yLabel ? { label: props.yLabel } : {}), size: 56, values: (chart, marks) => marks.map(number), ...(counts ? { incrs: WHOLE } : {}) },
      ],
      bands: props.stacked ? names.slice(1).map((_, i) => ({ series: [i + 2, i + 1] })) : [],
      series: [
        {
          label: props.xLabel || (props.axis === 'time' ? 'Hora' : 'X'),
          value: (chart, x, series, index) => {
            if (index === null || index === undefined) return '–';
            if (category) return data.categories[Math.floor(index / slots)] ?? '–';
            return props.axis === 'time' ? `${day(new Date(x))} ${clock(new Date(x), 0)}` : number(x);
          },
        },
        ...names.map((name, i) => {
          const color = palette[i % palette.length];
          return {
            label: name || props.label || context.name,
            stroke: color,
            width: bars ? 0 : 2,
            fill: bars ? color : props.kind === 'area' ? translucent(color, 0.35) : undefined,
            paths,
            spanGaps: true,
            points: {
              size: props.pointRadius * 2,
              fill: color,
              // En una línea solo se ven si hay sitio; en una nube, siempre.
              ...(props.kind === 'scatter' ? { show: true } : bars || !props.points ? { show: false } : {}),
            },
            value: (chart, value, series, index) => number(raw[series - 1]?.[index]),
          };
        }),
      ],
    }, rows, plot);
    room();
  }

  /** El hueco que queda para el dibujo, sin la leyenda. */
  function room() {
    const legend = view?.root.querySelector('.u-legend')?.offsetHeight ?? 0;
    return { width: Math.max(plot.clientWidth, 60), height: Math.max(plot.clientHeight - legend, 60) };
  }

  function draw() {
    if (!element.isConnected) return;
    const some = data !== null && data.series.size > 0;
    empty.hidden = some;
    plot.hidden = !some;
    if (!some) { view?.destroy(); view = null; drawn = ''; return; }
    if (!plot.clientWidth) return;
    const rows = table();
    // Otras series u otras categorías: hay que montarla de nuevo.
    const shape = JSON.stringify([[...data.series.keys()], data.categories]);
    if (view && shape === drawn) view.setData(rows);
    else {
      view?.destroy();
      view = null;
      create(rows);
      drawn = shape;
      view.setSize(room());
    }
  }

  new ResizeObserver(() => { if (view) view.setSize(room()); else schedule(draw); }).observe(plot);
  style(element, 'color', props.textColor);
  return {
    element,
    rows: 8,
    destroy() { view?.destroy(); view = null; dirty.delete(draw); },
    update(state) {
      data = state.chart ?? null;
      schedule(draw);
    },
  };
}
