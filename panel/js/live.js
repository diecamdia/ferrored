// Un widget que puede cambiar de aspecto con `msg.ui_update`: se vuelve a crear
// con lo nuevo, sin perder lo que alguien tiene entre manos.

import { createWidget } from './widgets.js';

/** Lo que se espera a que se suelte un mando para cambiarlo. */
const RETRY = 100;
const FOCUSABLE = 'button, input, select, textarea, [tabindex]';

/**
 * El widget de `spec`, con lo mismo que los demás y `mount(caja)`, que lo pone
 * en su sitio. Si el estado trae `props`, son las suyas de ahora.
 */
export function live(spec, context) {
  let widget = createWidget(spec, context);
  let shown = JSON.stringify(spec.props);
  let state = {};
  let online = false;
  let box;
  let timer;

  function rebuild() {
    clearTimeout(timer);
    const props = state.props ?? spec.props;
    const wanted = JSON.stringify(props);
    if (wanted === shown) return;
    // A media orden, arrastrando o con una lista abierta, se espera.
    if (widget.busy?.()) { timer = setTimeout(rebuild, RETRY); return; }
    shown = wanted;
    const old = widget;
    const draft = old.draft?.();
    const failure = old.failure?.();
    const focused = document.activeElement;
    const at = box.contains(focused) ? [...box.querySelectorAll(FOCUSABLE)].indexOf(focused) : -1;
    const caret = at >= 0 ? [focused.selectionStart, focused.selectionEnd] : null;
    old.destroy?.();
    widget = createWidget({ ...spec, props }, context);
    box.replaceChildren(widget.element);
    widget.update(state);
    widget.online?.(online);
    if (draft) widget.restore?.(draft);
    if (failure) widget.fail(failure);
    if (at < 0) return;
    const next = box.querySelectorAll(FOCUSABLE)[at];
    next?.focus();
    // Los campos de número o de fecha no dicen dónde está el cursor.
    if (Number.isInteger(caret[0]) && next?.selectionStart !== null) next?.setSelectionRange?.(...caret);
  }

  return {
    get rows() { return widget.rows; },
    mount(place) { box = place; box.replaceChildren(widget.element); },
    update(next) {
      state = next;
      rebuild();
      widget.update(next);
    },
    online(now) { online = now; widget.online?.(now); },
    draft: () => widget.draft?.(),
    writing: () => Boolean(widget.writing?.()),
    restore(draft) { widget.restore?.(draft); },
    destroy() { clearTimeout(timer); widget.destroy?.(); },
  };
}
