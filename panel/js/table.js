// `ui-table`. ferrored manda las filas con su número; aquí se ordenan, se buscan
// y se reparten en páginas. Lo que trae cada celda se pinta como texto, también
// en las columnas de tipo HTML.

import { control } from './controls.js';
import { h, s } from './dom.js';
import { icon } from './icons.js';
import { style } from './style.js';

/** Las columnas que se sacan de las filas, como mucho. */
const MAX_COLUMNS = 50;

/** Une las filas nuevas a las que había: `[número, fila]`, en su orden. */
export function mergeRows(old, { all, first, rows, replaced }) {
  if (all || !old) return { rows, replaced };
  const places = new Map(old.rows.map(([number], i) => [number, i]));
  const merged = [...old.rows];
  for (const row of rows) {
    if (places.has(row[0])) merged[places.get(row[0])] = row;
    else merged.push(row);
  }
  const start = merged.findIndex(([number]) => number === first);
  return { rows: start < 0 ? [] : merged.slice(start), replaced };
}

/** Lo que hay en una fila; `key` puede llevar puntos. */
const read = (row, key) => key.split('.').reduce((value, part) => value?.[part] ?? null, row);

/** Un valor como texto. */
const plain = (value) => (value === null || value === undefined ? '' : typeof value === 'object' ? JSON.stringify(value) : String(value));

const FORMATS = { datetime: 'toLocaleString', date: 'toLocaleDateString', time: 'toLocaleTimeString' };

/** Una fecha: un texto, milisegundos o, si es pequeño, segundos desde 1970. */
export function readDate(value, type) {
  const number = typeof value === 'string' && /^-?\d{10,}$/.test(value.trim()) ? Number(value) : value;
  if (typeof number !== 'number' && typeof number !== 'string') return plain(value);
  if (number === '') return '';
  const date = new Date(typeof number === 'number' && number < 1e11 ? number * 1000 : number);
  return Number.isNaN(date.getTime()) ? plain(value) : date[FORMATS[type]]();
}

/** La dirección si se puede enlazar: un `javascript:` no. */
export function safeUrl(value, protocols) {
  try {
    const url = new URL(value, location.href);
    return protocols.includes(url.protocol) ? url.href : null;
  } catch { return null; }
}

/** Una gráfica pequeña sin ejes. */
function sparkline(value, bars) {
  const points = Array.isArray(value) ? value.map(Number).filter(Number.isFinite).slice(-200) : [];
  if (!points.length) return null;
  // Las barras salen de cero; una línea ocupa todo el alto.
  const low = Math.min(...points, ...(bars ? [0] : []));
  const high = Math.max(...points, ...(bars ? [0] : []));
  const y = (v) => (high === low ? 15 : 28 - ((v - low) / (high - low)) * 26);
  const wide = 100 / (bars ? points.length : Math.max(points.length - 1, 1));
  const drawing = bars
    ? points.map((v, i) => s('rect', { x: i * wide + wide * 0.1, y: Math.min(y(v), y(0)), width: wide * 0.8, height: Math.max(Math.abs(y(v) - y(0)), 0.5) }))
    : [s('polyline', { points: points.map((v, i) => `${i * wide},${y(v)}`).join(' ') })];
  return s('svg', { class: `chispa ${bars ? 'barras' : ''}`, viewBox: '0 0 100 30', preserveAspectRatio: 'none', role: 'img', 'aria-label': points.join(', ') }, ...drawing);
}

const DRAW = {
  link(value) {
    const href = value && safeUrl(value, ['http:', 'https:', 'mailto:', 'tel:']);
    return href ? h('a', { href, rel: 'noopener noreferrer' }, plain(value)) : plain(value);
  },
  color(value) {
    const spot = h('i', { className: 'muestra', title: plain(value), role: 'img', ariaLabel: plain(value) });
    return style(spot, 'background-color', plain(value)) ? spot : plain(value);
  },
  tickcross(value) {
    const mark = icon(value ? 'check' : 'close');
    return h('span', { className: value ? 'visto' : 'aspa', role: 'img', ariaLabel: value ? 'Sí' : 'No' }, mark);
  },
  progress(value) {
    const number = Math.min(Math.max(Number(value) || 0, 0), 100);
    const bar = h('div', { className: 'avance', role: 'progressbar', ariaValueMin: '0', ariaValueMax: '100', ariaValueNow: String(number), ariaLabel: `${number} %` }, h('i'));
    bar.firstChild.style.width = `${number}%`;
    return bar;
  },
  'sparkline-trend': (value) => sparkline(value, false),
  'sparkline-bar': (value) => sparkline(value, true),
  image(value) {
    const src = value && safeUrl(value, ['http:', 'https:', 'data:']);
    return src ? h('img', { src, alt: '', loading: 'lazy', referrerPolicy: 'no-referrer' }) : null;
  },
  datetime: (value) => readDate(value, 'datetime'),
  date: (value) => readDate(value, 'date'),
  time: (value) => readDate(value, 'time'),
};

/** Los de un conjunto que cumplen algo. */
const keep = (set, test) => new Set([...set].filter(test));

/** Números antes que textos, y lo que falta, al final. */
function compare(a, b) {
  if (typeof a === 'number' && typeof b === 'number') return a - b;
  return plain(a).localeCompare(plain(b), undefined, { numeric: true, sensitivity: 'base' });
}

export function table(props, context) {
  const click = props.selection === 'click';
  const boxes = props.selection === 'checkbox';
  const title = props.label || context.name;
  const search = props.search ? h('input', { type: 'search', className: 'buscar', placeholder: 'Buscar', ariaLabel: `Buscar en ${title}` }) : null;
  const all = h('input', { type: 'checkbox', ariaLabel: 'Elegir todas' });
  const head = h('tr');
  const body = h('tbody');
  const empty = h('p', { className: 'nada' });
  const grid = h('table', {}, h('thead', {}, head), body);
  const frame = h('div', { className: 'marco', tabIndex: 0, role: 'region', ariaLabel: title }, grid, empty);
  const count = h('span', { role: 'status' });
  const back = h('button', { type: 'button', ariaLabel: 'Página anterior' }, '‹');
  const forward = h('button', { type: 'button', ariaLabel: 'Página siguiente' }, '›');
  const pager = props.pageSize ? h('div', { className: 'paginador' }, back, count, forward) : null;
  const element = h('div', { className: 'tabla' }, props.label ? h('h3', {}, props.label) : null, search, frame, pager);
  if (context.height) {
    // Con un alto elegido, lo que no cabe se desliza dentro.
    element.style.setProperty('--filas', context.height);
    element.classList.add('fija');
  }

  let state = { rows: undefined };
  let columns = [];
  /** La columna por la que se ordena, y si es al revés. */
  let sort = null;
  let page = 0;
  let usable = false;
  /** Las filas elegidas, por su número: lo confirmado y lo que se ve. */
  let confirmed = new Set();
  let chosen = new Set();
  let running = 0;
  let replaced;
  /** Las filas ya pintadas, por su número. */
  const drawn = new Map();

  const headers = () => props.columns ?? [...new Set((state.rows ?? []).flatMap(([, row]) => Object.keys(row)))]
    .slice(0, MAX_COLUMNS).map((key) => ({ key, title: key, type: '', align: '', width: '' }));

  const value = (column, row) => (column.fixed ? column.key : read(row, column.key));

  /** Las filas que se ven: las que cumplen la búsqueda, en su orden. */
  function visible() {
    let rows = state.rows ?? [];
    const text = search?.value.trim().toLowerCase();
    if (text) {
      const own = columns.filter((column) => !column.fixed && column.type !== 'row');
      rows = rows.filter(([, row]) => own.some((column) => plain(value(column, row)).toLowerCase().includes(text)
        || (FORMATS[column.type] && readDate(value(column, row), column.type).toLowerCase().includes(text))));
    }
    if (!sort) return rows;
    const { column, down } = sort;
    const blank = (row) => (value(column, row) ?? '') === '';
    return [...rows].sort(([, a], [, b]) => blank(a) - blank(b) || (down ? -1 : 1) * compare(value(column, a), value(column, b)));
  }

  /** Manda lo elegido; si no sale, se vuelve a lo confirmado. */
  async function choose(next, args) {
    chosen = next;
    draw();
    running += 1;
    const ok = await own.send(args);
    running -= 1;
    if (ok) confirmed = next;
    if (!running) chosen = new Set(confirmed);
    prune();
    draw();
  }
  const chooseMany = (next) => choose(next, { action: 'multi_select', rows: [...next] });
  function pressRow(number) {
    if (!usable) return;
    // Pulsar la elegida la suelta, pero también sale.
    choose(new Set(chosen.has(number) ? [] : [number]), { action: 'row_click', row: number });
  }

  function drawRow(number, row) {
    const cells = columns.map((column) => {
      const own = value(column, row);
      const content = column.type === 'button'
        ? h('button', { type: 'button', className: 'boton', disabled: !usable, onclick: (event) => {
          event.stopPropagation();
          send({ action: 'button_click', row: number, column: column.key });
        } }, plain(own) || column.title || column.key)
        : (DRAW[column.type] ?? plain)(own);
      const inner = h('div', { className: 'celda' }, content);
      if (['center', 'end'].includes(column.align)) inner.classList.add(column.align);
      return h('td', { className: column.type === 'html' ? 'partido' : '' },
        column.title ? h('span', { className: 'nombre' }, column.title) : null, inner);
    });
    const line = h('tr', {}, boxes ? h('td', { className: 'elegir' }, h('input', { type: 'checkbox', disabled: !usable, onchange: (event) => {
      const next = new Set(chosen);
      if (event.target.checked) next.add(number); else next.delete(number);
      chooseMany(next);
    } })) : null, cells);
    if (click) {
      line.addEventListener('click', (event) => { if (!event.target.closest('a, button')) pressRow(number); });
      line.addEventListener('keydown', (event) => {
        if (event.target !== line || !['Enter', ' '].includes(event.key)) return;
        event.preventDefault();
        pressRow(number);
      });
    }
    return line;
  }

  function drawHead() {
    head.replaceChildren(...(boxes ? [h('th', { className: 'elegir' }, all)] : []), ...columns.map((column) => {
      const active = sort?.column.key === column.key && sort?.column.type === column.type;
      const cell = h('th', { scope: 'col', ariaSort: active ? (sort.down ? 'descending' : 'ascending') : 'none' },
        column.type === 'button' || column.type === 'row' || column.fixed ? h('span', {}, column.title)
          : h('button', { type: 'button', onclick: () => {
            sort = !active ? { column, down: false } : sort.down ? null : { column, down: true };
            const at = [...head.querySelectorAll('button')].indexOf(document.activeElement);
            drawHead();
            head.querySelectorAll('button')[at]?.focus();
            draw();
          } }, column.title));
      style(cell, 'width', /^\d+(\.\d+)?$/.test(column.width) ? `${column.width}px` : column.width);
      if (['center', 'end'].includes(column.align)) cell.classList.add(column.align);
      return cell;
    }));
  }

  function draw() {
    const rows = visible();
    const pages = props.pageSize ? Math.max(1, Math.ceil(rows.length / props.pageSize)) : 1;
    page = Math.min(page, pages - 1);
    const from = page * props.pageSize;
    const shown = props.pageSize ? rows.slice(from, from + props.pageSize) : rows;
    const lines = shown.map(([number, row], i) => {
      let own = drawn.get(number);
      if (own?.row !== row) {
        const line = drawRow(number, row);
        // Una fila que cambia mientras tiene el foco no lo pierde.
        const places = own ? [own.line, ...own.line.querySelectorAll('button, input, a')] : [];
        const at = places.indexOf(document.activeElement);
        own?.line.replaceWith(line);
        own = { row, line };
        drawn.set(number, own);
        if (at >= 0) own.focus = at;
      }
      const { line } = own;
      const selected = chosen.has(number);
      line.classList.toggle('elegida', selected);
      if (boxes || click) line.setAttribute('aria-selected', String(selected));
      if (click) line.tabIndex = usable ? 0 : -1;
      if (boxes) {
        const box = line.querySelector('.elegir input');
        box.checked = selected;
        box.setAttribute('aria-label', `Elegir la fila ${from + i + 1}`);
      }
      columns.forEach((column, c) => {
        if (column.type === 'row') line.cells[c + (boxes ? 1 : 0)].lastChild.textContent = from + i + 1;
      });
      return line;
    });
    const wanted = new Set(lines);
    for (const line of [...body.children]) if (!wanted.has(line)) line.remove();
    lines.forEach((line, i) => { if (body.children[i] !== line) body.insertBefore(line, body.children[i] ?? null); });
    for (const [number, own] of drawn) {
      if (!wanted.has(own.line)) drawn.delete(number);
      else if (own.focus !== undefined) {
        [own.line, ...own.line.querySelectorAll('button, input, a')][own.focus]?.focus({ preventScroll: true });
        delete own.focus;
      }
    }
    if (boxes) {
      const marked = rows.filter(([number]) => chosen.has(number)).length;
      all.checked = rows.length > 0 && marked === rows.length;
      all.indeterminate = marked > 0 && marked < rows.length;
    }
    empty.hidden = rows.length > 0;
    empty.classList.toggle('sin-dato', !state.rows);
    empty.textContent = !state.rows ? 'sin datos todavía' : state.rows.length ? 'Ninguna fila coincide.' : 'Sin filas.';
    grid.hidden = !state.rows?.length;
    if (pager) {
      pager.hidden = !rows.length;
      count.textContent = `${from + 1}–${from + shown.length} de ${rows.length}`;
      back.disabled = page === 0;
      forward.disabled = page >= pages - 1;
    }
  }

  /** Olvida las elegidas que ya no están. */
  function prune() {
    const here = new Set((state.rows ?? []).map(([number]) => number));
    confirmed = keep(confirmed, (number) => here.has(number));
    chosen = keep(chosen, (number) => here.has(number));
  }

  const own = control(element, context, {
    render(next) {
      const rows = next.rows?.rows;
      if (rows === state.rows && head.children.length) return;
      if (replaced !== undefined && next.rows && next.rows.replaced !== replaced && props.deselect) {
        confirmed = new Set();
        chosen = new Set();
      }
      replaced = next.rows?.replaced;
      state = { rows };
      prune();
      const keys = JSON.stringify(columns);
      columns = headers();
      if (JSON.stringify(columns) !== keys) {
        body.replaceChildren();
        drawn.clear();
        if (sort && !columns.some(({ key }) => key === sort.column.key)) sort = null;
        drawHead();
      }
      draw();
    },
    enable(on) {
      if (on === usable) return;
      usable = on;
      all.disabled = !on;
      element.classList.toggle('pulsar', on && click);
      for (const part of body.querySelectorAll('button, input')) part.disabled = !on;
      draw();
    },
  });
  all.disabled = true;
  const send = own.send;

  all.addEventListener('change', () => {
    const rows = visible().map(([number]) => number);
    chooseMany(all.checked ? new Set([...chosen, ...rows]) : keep(chosen, (number) => !rows.includes(number)));
  });
  search?.addEventListener('input', () => { page = 0; draw(); });
  back.addEventListener('click', () => { page -= 1; draw(); });
  forward.addEventListener('click', () => { page += 1; draw(); });

  const observer = props.narrow === null ? null
    : new ResizeObserver(([entry]) => element.classList.toggle('fichas', entry.contentRect.width <= props.narrow));
  observer?.observe(element);

  return Object.assign(own, {
    destroy() { observer?.disconnect(); },
    draft: () => ({ search: search?.value ?? '', sort, page, confirmed, replaced }),
    restore(draft) {
      if (search) search.value = draft.search;
      sort = columns.some(({ key }) => key === draft.sort?.column.key) ? draft.sort : null;
      page = draft.page;
      if (draft.replaced === replaced || !props.deselect) {
        confirmed = draft.confirmed;
        chosen = new Set(confirmed);
        prune();
      }
      drawHead();
      draw();
    },
  });
}
