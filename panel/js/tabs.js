// Las pestañas de una página: solo se ven los grupos de la elegida.

import { h } from './dom.js';
import { nextId } from './controls.js';

/**
 * `tabs` son `{ id, name, groups }`, con lo que hay que enseñar en cada una ya
 * pintado en `panel`. Desde `start(onSelect)`, `onSelect({ id, index })` avisa de
 * cuál se ve.
 */
export function tabbed(tabs) {
  let onSelect = () => {};
  const list = h('div', { className: 'pestanas', role: 'tablist', ariaLabel: 'Pestañas' });
  let shown = [];
  let selected = null;

  for (const tab of tabs) {
    tab.button = h('button', { type: 'button', role: 'tab', id: nextId(), onclick: () => select(tab) }, tab.name);
    tab.panel.id = nextId();
    tab.panel.setAttribute('role', 'tabpanel');
    tab.panel.setAttribute('aria-labelledby', tab.button.id);
    tab.button.setAttribute('aria-controls', tab.panel.id);
  }
  list.addEventListener('keydown', (event) => {
    const at = shown.indexOf(selected);
    const next = { ArrowRight: (at + 1) % shown.length, ArrowLeft: (at - 1 + shown.length) % shown.length, Home: 0, End: shown.length - 1 }[event.key];
    if (next === undefined) return;
    event.preventDefault();
    select(shown[next]);
    selected.button.focus();
  });

  function select(tab) {
    const changed = tab !== selected;
    selected = tab ?? null;
    for (const other of tabs) {
      const on = other === selected;
      other.panel.hidden = !on;
      other.button.setAttribute('aria-selected', String(on));
      other.button.tabIndex = on ? 0 : -1;
    }
    if (!changed || !selected) return;
    // Si las pestañas no caben, que se vea la elegida.
    const { offsetLeft: left, offsetWidth: width } = selected.button;
    if (left < list.scrollLeft || left + width > list.scrollLeft + list.clientWidth) list.scrollLeft = left - 16;
    onSelect({ id: selected.id, index: shown.indexOf(selected) });
  }

  return {
    list,
    selected: () => selected?.id,
    start(listener) {
      onSelect = listener;
      if (selected) onSelect({ id: selected.id, index: shown.indexOf(selected) });
    },
    choose(id) { const tab = shown.find((other) => other.id === id); if (tab) select(tab); },
    /** Pone las que se ven; si la elegida ya no está, pasa a la primera. */
    show(visible) {
      shown = visible;
      list.hidden = !shown.length;
      const focused = list.contains(document.activeElement);
      if (shown.length !== list.children.length || shown.some((tab, i) => list.children[i] !== tab.button)) {
        list.replaceChildren(...shown.map(({ button }) => button));
      }
      select(shown.includes(selected) ? selected : shown[0]);
      if (focused) selected?.button.focus();
    },
  };
}
