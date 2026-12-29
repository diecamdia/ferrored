// Pinta una página del panel: el tema, los grupos y sus widgets en la rejilla.

import { h } from './dom.js';
import { textOn } from './style.js';
import { live } from './live.js';
import { tabbed } from './tabs.js';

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
 * Pinta `page` en `container`. `stateOf(id)` es lo último que se sabe de un
 * widget, de un grupo o de la página. `tab` es la pestaña que se veía y
 * `onTab({ id, index })` dice cuál se ve. Devuelve sus widgets por id,
 * `refresh(id)` para cuando cambia uno, `resize()` para cuando cambia el ancho y
 * los grupos que van en una ventana.
 */
export function renderPage(page, container, { stateOf, tab, onTab, ...context }) {
  const isOn = (spec) => stateOf(spec.id).enabled ?? !spec.disabled;
  const widgets = new Map();
  const placed = [];
  const groups = page.groups.map((group) => {
    const items = group.widgets.map((spec) => {
      const widget = live(spec, context);
      widgets.set(spec.id, widget);
      const box = h('div', { className: 'widget' });
      widget.mount(box);
      const { update } = widget;
      widget.refresh = () => {
        const state = stateOf(spec.id);
        const enabled = state.enabled !== false && isOn(group) && isOn(page);
        // `msg.visible` y `msg.enabled` valen para todos.
        box.hidden = state.visible === false;
        box.classList.toggle('apagado', !enabled);
        update({ ...state, enabled });
      };
      placed.push({ box, group, spec, rows: spec.height || widget.rows || 1 });
      return box;
    });
    const inside = h('div', { className: 'widgets' }, items);
    const element = group.window ? inside : h('section', { className: 'grupo' },
      group.title && group.name ? h('h2', {}, group.name) : null, inside);
    element.style.setProperty('--units', group.width);
    const refresh = () => {
      if (!group.window) element.hidden = !(stateOf(group.id).visible ?? group.visible);
      for (const spec of group.widgets) widgets.get(spec.id).refresh();
    };
    refresh();
    return { element, group, refresh };
  });
  const kind = { flex: 'suelta', notebook: 'rejilla cuaderno' }[page.layout] ?? 'rejilla';
  const box = (some) => h('div', { className: kind }, some.map(({ element }) => element));
  const placedIn = groups.filter(({ group }) => !group.window);
  let tabs = null;
  if (!placedIn.length) container.replaceChildren(h('p', { className: 'vacio' }, 'Esta página no tiene ningún grupo.'));
  else if (page.layout === 'tabs') tabs = renderTabs();
  else container.replaceChildren(box(placedIn));
  refreshTabs();
  if (tab) tabs?.choose(tab);
  tabs?.start(onTab);

  /** Los grupos de cada pestaña; los que no tienen, encima o cada uno en la suya. */
  function renderTabs() {
    const own = page.tabs.map(({ id, key, name }) => ({ id, key, name, groups: placedIn.filter(({ group }) => group.tab === key) }));
    const loose = placedIn.filter(({ group }) => !group.tab);
    const alone = page.above ? [] : loose.map((one) => ({ id: one.group.id, name: one.group.name, groups: [one] }));
    const all = [...own, ...alone].map((one) => ({ ...one, panel: box(one.groups) }));
    const made = tabbed(all);
    container.replaceChildren(...[page.above && loose.length ? h('div', { className: 'sobre' }, box(loose)) : null, made.list, ...all.map(({ panel }) => panel)].filter(Boolean));
    return { ...made, all };
  }
  function refreshTabs() {
    if (!tabs) return;
    tabs.show(tabs.all.filter(({ key, groups: inside, panel }) => {
      const count = inside.filter(({ element }) => !element.hidden).length;
      // Con un solo grupo, su nombre sobra: ya está el de la pestaña.
      panel.classList.toggle('sola', count === 1);
      return count > 0 && !(key && stateOf(key).visible === false);
    }));
  }
  const refresh = (id) => {
    if (id === page.id) for (const group of groups) group.refresh();
    else if (widgets.has(id)) { widgets.get(id).refresh(); return; } else groups.find(({ group }) => group.id === id)?.refresh();
    refreshTabs();
  };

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
  return {
    widgets, refresh, resize,
    get tab() { return tabs?.selected(); },
    windows: groups.filter(({ group }) => group.window).map(({ element, group }) => (
      { id: group.id, name: group.name, title: group.title, units: group.width, content: element })),
  };
}
