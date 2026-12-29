// Los que eligen entre unas opciones: la lista (`ui-dropdown`), las opciones a
// la vista (`ui-radio-group`) y el grupo de botones (`ui-button-group`). Lo que
// se manda es el valor de la opción; ferrored comprueba que existe.

import { control, nextId } from './controls.js';
import { h } from './dom.js';
import { icon } from './icons.js';
import { style, textOn } from './style.js';

/** Con más opciones que estas, la lista tiene un cuadro para buscar. */
const SEARCH_FROM = 8;

const key = (value) => JSON.stringify(value);
/** Para comparar lo que se busca: sin mayúsculas ni acentos. */
const fold = (text) => text.normalize('NFD').replace(/\p{Mn}/gu, '').toLowerCase();
const unknownNote = () => h('span', { className: 'sin-dato' }, 'sin datos todavía');

/**
 * Una lista que se abre al pulsarla, para elegir una opción o varias.
 *
 * - `onPick(valores)`: ha cambiado lo elegido.
 * - `onClose(cancelado)`: se ha cerrado; `cancelado`, con Escape.
 *
 * `set(valores)` cambia lo elegido, con `undefined` si no se sabe.
 */
export function picker({ options, multiple, chips, clearable, search, tooltip, labelId, name }, { onPick, onClose = () => {} }) {
  const listId = nextId();
  const valueId = nextId();
  const value = h('span', { className: 'elegido', id: valueId });
  const opener = h('button', { type: 'button', className: 'abre', title: tooltip, 'aria-haspopup': 'listbox', 'aria-expanded': 'false' }, value);
  if (labelId) opener.setAttribute('aria-labelledby', `${labelId} ${valueId}`);
  else opener.setAttribute('aria-label', name);
  const clear = clearable ? h('button', { type: 'button', className: 'quitar', title: 'Quitar lo elegido', ariaLabel: 'Quitar lo elegido' }, icon('close')) : null;
  const find = search && options.length > SEARCH_FROM
    ? h('input', { type: 'search', className: 'buscar', placeholder: 'Buscar', ariaLabel: 'Buscar', autocomplete: 'off', role: 'combobox', 'aria-expanded': 'true', 'aria-controls': listId }) : null;
  const items = options.map((option) => h('li', { id: nextId(), role: 'option' }, h('span', { className: 'marca' }, icon('check')), h('span', {}, option.label)));
  const empty = h('p', { className: 'nada', hidden: options.length > 0 }, 'No hay opciones.');
  const list = h('ul', { id: listId, role: 'listbox', tabIndex: -1, 'aria-multiselectable': multiple ? 'true' : null }, items);
  if (labelId) list.setAttribute('aria-labelledby', labelId);
  else list.setAttribute('aria-label', name);
  const panel = h('div', { className: 'desplegable', hidden: true }, find, list, empty);
  const element = h('div', { className: 'lista' }, h('div', { className: 'caja' }, opener, clear), panel);
  const focusable = find ?? list;

  let chosen;
  let active = -1;
  const has = (option) => Boolean(chosen?.some((v) => key(v) === key(option.value)));

  const paint = () => {
    const labels = (chosen ?? []).map((v) => options.find((option) => key(option.value) === key(v))?.label ?? String(v));
    value.classList.toggle('sin-dato', !labels.length);
    if (!labels.length) value.textContent = chosen ? 'Nada elegido' : 'sin datos todavía';
    else if (chips) value.replaceChildren(...labels.map((label) => h('span', { className: 'ficha-elegida' }, label)));
    else value.textContent = labels.join(', ');
    items.forEach((item, i) => item.setAttribute('aria-selected', String(has(options[i]))));
    if (clear) clear.hidden = !labels.length;
  };
  const point = (index) => {
    items[active]?.classList.remove('activa');
    active = index;
    items[active]?.classList.add('activa');
    items[active]?.scrollIntoView({ block: 'nearest' });
    if (items[active]) focusable.setAttribute('aria-activedescendant', items[active].id);
    else focusable.removeAttribute('aria-activedescendant');
  };
  const visible = () => items.map((_, i) => i).filter((i) => !items[i].hidden);

  const outside = (event) => { if (!element.contains(event.target)) close(); };
  function open() {
    if (!panel.hidden) return;
    panel.hidden = false;
    opener.setAttribute('aria-expanded', 'true');
    if (find) find.value = '';
    for (const item of items) item.hidden = false;
    empty.hidden = options.length > 0;
    focusable.focus();
    point(Math.max(0, options.findIndex(has)));
    panel.scrollIntoView({ block: 'nearest' });
    document.addEventListener('pointerdown', outside, true);
  }
  function close({ cancelled = false, refocus = false } = {}) {
    if (panel.hidden) return;
    panel.hidden = true;
    opener.setAttribute('aria-expanded', 'false');
    document.removeEventListener('pointerdown', outside, true);
    if (refocus) opener.focus();
    onClose(cancelled);
  }
  const pick = (index) => {
    const option = options[index];
    if (!option) return;
    if (multiple) {
      chosen = has(option) ? chosen.filter((v) => key(v) !== key(option.value)) : [...(chosen ?? []), option.value];
      paint();
      point(index);
      onPick(chosen);
      return;
    }
    const other = !has(option);
    chosen = [option.value];
    paint();
    if (other) onPick(chosen);
    close({ refocus: true });
  };

  opener.addEventListener('click', () => (panel.hidden ? open() : close()));
  opener.addEventListener('keydown', (event) => {
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
    event.preventDefault();
    open();
  });
  clear?.addEventListener('click', () => { chosen = []; paint(); opener.focus(); onPick(chosen, true); });
  items.forEach((item, i) => item.addEventListener('click', () => pick(i)));
  find?.addEventListener('input', () => {
    const wanted = fold(find.value.trim());
    items.forEach((item, i) => { item.hidden = !fold(options[i].label).includes(wanted); });
    empty.hidden = visible().length > 0;
    point(visible()[0] ?? -1);
  });
  // Al salir con el tabulador también se cierra.
  element.addEventListener('focusout', (event) => {
    if (event.relatedTarget && !element.contains(event.relatedTarget)) close();
  });
  panel.addEventListener('keydown', (event) => {
    const shown = visible();
    const at = shown.indexOf(active);
    const last = shown.length - 1;
    const moves = { ArrowDown: Math.min(at + 1, last), ArrowUp: Math.max(at - 1, 0) };
    if (!find) Object.assign(moves, { Home: 0, End: last });
    if (event.key === 'Escape') {
      event.stopPropagation();
      event.preventDefault();
      close({ cancelled: true, refocus: true });
    } else if (event.key in moves) {
      event.preventDefault();
      if (shown.length) point(shown[moves[event.key]]);
    } else if (event.key === 'Enter' || (event.key === ' ' && !find)) {
      event.preventDefault();
      pick(active);
    } else if (!find && event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey) {
      // Una letra lleva a la siguiente opción que empieza por ella.
      const next = [...shown.slice(at + 1), ...shown.slice(0, at + 1)].find((i) => fold(options[i].label).startsWith(fold(event.key)));
      if (next !== undefined) point(next);
    }
  });

  paint();
  return {
    element,
    set(values) { chosen = values; paint(); },
    get isOpen() { return !panel.hidden; },
    enable(on) {
      opener.disabled = !on;
      if (clear) clear.disabled = !on;
      if (!on) close({ cancelled: true });
    },
    destroy() { document.removeEventListener('pointerdown', outside, true); },
  };
}

export function dropdown(props, context) {
  const label = h('span', { className: 'etiqueta', id: nextId() }, props.label);
  const { multiple, onClose } = props;
  /** Lo elegido que espera a que se cierre la lista (`onClose`). */
  let draft = null;
  let known;
  const list = picker({ ...props, labelId: props.label && label.id, name: context.name }, {
    onPick(values, now) {
      if (onClose && !now) draft = values;
      else send(values);
    },
    onClose(cancelled) {
      const values = draft;
      draft = null;
      if (cancelled) show();
      else if (values && key(values) !== key(known)) send(values);
    },
  });
  const element = h('div', { className: 'entrada' }, props.label ? label : null, list.element);
  const show = () => list.set(known);
  const own = control(element, context, {
    render(state) {
      if (state.value === undefined) known = undefined;
      else if (state.value === null) known = [];
      else known = multiple ? state.value : [state.value];
      if (!draft) show();
    },
    enable(on) { list.enable(on); },
  });
  const send = (values) => own.send({ value: multiple ? values : values[0] ?? null });
  const { busy } = own;
  return Object.assign(own, { destroy: list.destroy, busy: () => list.isOpen || busy() });
}

export function radioGroup(props, context) {
  const group = nextId();
  const unknown = unknownNote();
  const inputs = props.options.map((option) => h('input', { type: 'radio', name: group, onchange: () => own.send({ value: option.value }) }));
  const list = h('div', { className: 'opciones' }, inputs.map((input, i) => h('label', {}, input, h('span', {}, props.options[i].label))));
  list.style.setProperty('--opciones', props.columns);
  const element = h('fieldset', { className: 'entrada' }, props.label ? h('legend', { className: 'etiqueta' }, props.label) : null, unknown, list);
  if (!props.label) element.setAttribute('aria-label', context.name);
  const own = control(element, context, {
    render(state) {
      unknown.hidden = state.value !== undefined;
      inputs.forEach((input, i) => { input.checked = state.value !== undefined && key(props.options[i].value) === key(state.value); });
    },
    enable(on) { for (const input of inputs) input.disabled = !on; },
  });
  return own;
}

export function buttonGroup(props, context) {
  const label = h('span', { className: 'etiqueta', id: nextId() }, props.label);
  const unknown = unknownNote();
  let shown;
  const buttons = props.options.map((option) => {
    const mark = icon(option.icon);
    const text = option.bare && mark ? null : h('span', {}, option.label);
    const button = h('button', { type: 'button', 'aria-pressed': 'false', onclick: () => press(option) }, mark, text);
    if (!text) button.setAttribute('aria-label', option.label);
    if (props.ownColors && style(button, '--on', option.color)) button.style.setProperty('--on-text', textOn(option.color));
    return button;
  });
  const group = h('div', { className: `grupo-botones${props.rounded ? ' redondo' : ''}`, role: 'group' }, buttons);
  if (props.label) group.setAttribute('aria-labelledby', label.id);
  else group.setAttribute('aria-label', context.name);
  const element = h('div', { className: 'fila row-spread' }, props.label ? label : null, unknown, group);
  const show = (value) => {
    shown = value;
    unknown.hidden = value !== undefined;
    buttons.forEach((button, i) => button.setAttribute('aria-pressed', String(value !== undefined && key(props.options[i].value) === key(value))));
  };
  const own = control(element, context, {
    render(state) { show(state.value); },
    enable(on) { for (const button of buttons) button.disabled = !on; },
  });
  const press = ({ value }) => {
    // Como en Dashboard 2, pulsar el que ya está no manda nada.
    if (shown !== undefined && key(shown) === key(value)) return;
    show(value);
    own.send({ value });
  };
  return own;
}
