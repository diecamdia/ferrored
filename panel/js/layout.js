// Pinta una página del panel: el tema, los grupos y sus widgets en la rejilla.

import { h } from './dom.js';
import { textOn } from './style.js';
import { createWidget } from './widgets.js';

const root = document.documentElement;

export function applyTheme(theme) {
  for (const name of ['surface', 'primary', 'page', 'group']) {
    const color = CSS.supports('color', theme[name]) ? theme[name] : null;
    if (!color) { root.style.removeProperty(`--${name}`); root.style.removeProperty(`--on-${name}`); continue; }
    root.style.setProperty(`--${name}`, color);
    root.style.setProperty(`--on-${name}`, textOn(color));
  }
  const set = (name, property, value) => {
    if (CSS.supports(property, value)) root.style.setProperty(name, value);
    else root.style.removeProperty(name);
  };
  set('--outline', 'color', theme.outline);
  set('--page-padding', 'padding', theme.pagePadding);
  set('--group-gap', 'gap', theme.groupGap);
  set('--group-radius', 'border-radius', theme.groupRadius);
  set('--widget-gap', 'gap', theme.widgetGap);
  root.classList.toggle('compacto', theme.density === 'compact');
  root.classList.toggle('comodo', theme.density === 'comfortable');
}

/** Las columnas de la página con este ancho. */
function columnsFor(page, width) {
  let columns = page.breakpoints[0][1];
  for (const [px, cols] of page.breakpoints) if (width >= px) columns = cols;
  return columns;
}

/**
 * Pinta `page` en `container`. Devuelve sus widgets por id, y `resize()` para
 * cuando cambia el ancho.
 */
export function renderPage(page, container, context) {
  const widgets = new Map();
  const placed = [];
  const groups = page.groups.map((group) => {
    const disabled = page.disabled || group.disabled;
    const items = group.widgets.map((spec) => {
      const widget = createWidget(spec, { ...context, disabled });
      widgets.set(spec.id, widget);
      const box = h('div', { className: 'widget' }, widget.element);
      const { update } = widget;
      widget.update = (state) => {
        // `msg.visible` y `msg.enabled` valen para todos.
        box.hidden = state.visible === false;
        box.classList.toggle('apagado', disabled || state.enabled === false);
        update(state);
      };
      widget.update({});
      placed.push({ box, group, spec, rows: spec.height || widget.rows || 1 });
      return box;
    });
    const element = h('section', { className: 'grupo' },
      group.title && group.name ? h('h2', {}, group.name) : null,
      h('div', { className: 'widgets' }, items));
    element.style.setProperty('--units', group.width);
    return { element, group };
  });
  const kind = { flex: 'suelta', notebook: 'rejilla cuaderno' }[page.layout] ?? 'rejilla';
  container.replaceChildren(page.groups.length
    ? h('div', { className: kind }, groups.map(({ element }) => element))
    : h('p', { className: 'vacio' }, 'Esta página no tiene ningún grupo.'));

  let current;
  function resize() {
    const columns = columnsFor(page, container.clientWidth);
    if (columns === current) return;
    current = columns;
    container.style.setProperty('--columns', columns);
    const span = (group) => Math.min(group.width, page.layout === 'flex' ? group.width : columns);
    for (const { element, group } of groups) {
      element.style.gridColumn = `span ${span(group)}`;
      element.style.setProperty('--span', span(group));
    }
    for (const { box, group, spec, rows } of placed) {
      box.style.gridColumn = `span ${Math.min(spec.width || group.width, span(group))}`;
      box.style.gridRow = `span ${rows}`;
    }
  }
  resize();
  return { widgets, resize };
}
