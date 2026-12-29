// El menú: las páginas del panel y sus enlaces a otros sitios.

import { h } from './dom.js';

/** `go(página)` la enseña sin volver a cargar. */
export function bar({ button, list, go }) {
  const close = () => {
    list.hidden = true;
    button.setAttribute('aria-expanded', 'false');
  };
  const entry = (name, href, { current = false, disabled = false, blank = false, onclick }) => h('a', {
    href: disabled ? null : href,
    role: disabled ? 'link' : null,
    'aria-current': current ? 'page' : null,
    'aria-disabled': disabled ? 'true' : null,
    target: blank ? '_blank' : null,
    rel: blank ? 'noopener' : null,
    onclick,
  }, name);

  button.addEventListener('click', () => {
    list.hidden = !list.hidden;
    button.setAttribute('aria-expanded', String(!list.hidden));
  });
  list.addEventListener('keydown', (event) => {
    if (event.key !== 'Escape') return;
    close();
    button.focus();
  });

  return {
    hide() { close(); button.hidden = true; },
    paint(panel, page, stateOf) {
      const items = panel.pages.map((p) => {
        const state = stateOf(p.id);
        if (!(state.visible ?? p.visible)) return null;
        const disabled = !(state.enabled ?? !p.disabled);
        return entry(p.name, p.path || '/', {
          current: p === page,
          disabled,
          onclick(event) {
            if (event.ctrlKey || event.metaKey || event.shiftKey) return;
            event.preventDefault();
            close();
            if (!disabled) go(p);
          },
        });
      });
      const links = panel.links.filter((link) => link.visible);
      // De atrás adelante, para que los de delante no muevan su sitio.
      for (const link of links.toReversed()) {
        items.splice(link.at, 0, entry(link.name, link.path, { disabled: link.disabled || !link.path, blank: link.blank, onclick: close }));
      }
      const shown = items.filter(Boolean);
      button.hidden = shown.length < 2;
      if (button.hidden) close();
      // Al repintarlo abierto, el teclado sigue donde estaba.
      const at = [...list.children].indexOf(document.activeElement);
      list.replaceChildren(...shown);
      if (at >= 0) list.children[at]?.focus();
    },
  };
}
