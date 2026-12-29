// `ui-form`: varios campos que se mandan juntos. Lo escrito vive en la página
// hasta que se envía; lo que rellena el flujo no pisa lo que alguien ha tocado.

import { picker } from './choices.js';
import { control, nextId } from './controls.js';
import { h } from './dom.js';
import { isEmail } from './inputs.js';

const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

/**
 * Un campo: `{ element, focus(), get(), set(valor), wrong() }`. `wrong()` dice
 * qué le pasa a lo escrito, aparte de estar vacío.
 */
function create(spec, id, maxLength, touched) {
  const { type } = spec;
  if (type === 'checkbox' || type === 'switch') {
    const input = h('input', { type: 'checkbox', id, onchange: touched });
    if (type === 'switch') input.setAttribute('role', 'switch');
    return { element: input, focus: () => input.focus(), get: () => input.checked, set: (value) => { input.checked = value === true; } };
  }
  if (type === 'multiselect') {
    let chosen = [];
    const list = picker({ options: spec.options, multiple: true, chips: true, search: true, labelId: `${id}-etiqueta` },
      { onPick(values) { chosen = values; touched(); } });
    return {
      element: list.element,
      focus: () => list.element.querySelector('button').focus(),
      get: () => chosen,
      set(value) { chosen = value ?? []; list.set(chosen); },
      enable: list.enable,
      busy: () => list.isOpen,
      destroy: list.destroy,
    };
  }
  if (type === 'dropdown') {
    const select = h('select', { id, onchange: touched }, h('option', { value: '' }, 'Elige…'), spec.options.map((option, i) => h('option', { value: i }, option.label)));
    return {
      element: select,
      focus: () => select.focus(),
      get: () => (select.value === '' ? null : spec.options[select.value].value),
      set(value) { const i = spec.options.findIndex((option) => same(option.value, value)); select.value = i < 0 ? '' : i; },
    };
  }
  const input = type === 'multiline' ? h('textarea', { rows: spec.rows }) : h('input', { type: type || 'text' });
  input.id = id;
  input.autocomplete = type === 'password' ? 'new-password' : 'off';
  if (type === 'number') { input.step = 'any'; input.inputMode = 'decimal'; }
  else if (!['date', 'time'].includes(type)) input.maxLength = maxLength;
  input.addEventListener('input', touched);
  return {
    element: input,
    focus: () => input.focus(),
    get: () => (type !== 'number' ? input.value : input.value === '' ? null : input.valueAsNumber),
    set: (value) => { input.value = value ?? ''; },
    wrong() {
      if (input.validity.badInput) return type === 'number' ? 'No es un número.' : 'Está incompleto o mal escrito.';
      return type === 'email' && input.value && !isEmail(input.value) ? 'No es una dirección de correo.' : '';
    },
  };
}

export function form(props, context) {
  const rows = props.fields.map((spec) => {
    const id = nextId();
    const problem = h('small', { className: 'problema', id: `${id}-problema`, hidden: true });
    const row = { spec, touched: false, applied: null };
    const say = (text) => {
      problem.textContent = text;
      problem.hidden = !text;
      const target = field.element.matches('input, select, textarea') ? field.element : field.element.querySelector('button');
      target.setAttribute('aria-invalid', String(Boolean(text)));
    };
    const field = create(spec, id, props.maxLength, () => { row.touched = true; say(''); done.textContent = ''; });
    const own = field.element.matches('input, select, textarea');
    if (own) field.element.setAttribute('aria-describedby', problem.id);
    if (own && spec.required) field.element.setAttribute('aria-required', 'true');
    const text = [spec.label, spec.required ? h('span', { className: 'obligatorio', title: 'Obligatorio', ariaHidden: 'true' }, ' *') : null];
    const label = h(own ? 'label' : 'span', { className: 'etiqueta', id: `${id}-etiqueta` }, text);
    if (own) label.htmlFor = id;
    const check = spec.type === 'checkbox' || spec.type === 'switch';
    row.element = h('div', { className: check ? 'campo-form casilla' : 'campo-form' }, ...(check ? [field.element, label] : [label, field.element]), problem);
    return Object.assign(row, { field, say });
  });
  const send = h('button', { type: 'submit', className: 'boton' }, props.submit || 'Enviar');
  const cancel = props.cancel ? h('button', { type: 'button', className: 'boton secundario', onclick: () => { clean(); own.forget(); } }, props.cancel) : null;
  const done = h('small', { className: 'enviado', role: 'status' });
  const fields = h('fieldset', { className: `campos${props.split ? ' partidos' : ''}` }, rows.map(({ element }) => element));
  fields.setAttribute('aria-label', props.label || context.name);
  const element = h('form', { className: 'formulario', noValidate: true, onsubmit: (event) => { event.preventDefault(); submit(); } },
    props.label ? h('p', { className: 'titulo-form' }, props.label) : null, fields, h('div', { className: 'botones' }, send, cancel, done));

  let ready = false;
  let busy = false;
  const buttons = () => { send.disabled = !ready || busy; };
  const own = control(element, context, {
    render(state) {
      for (const row of rows) {
        const [mark, value] = state.value?.[row.spec.key] ?? [null];
        if (mark === null || mark === row.applied) continue;
        row.applied = mark;
        if (row.touched) continue;
        row.field.set(value);
        row.say('');
      }
    },
    // Sin conexión se puede seguir escribiendo: lo que no se puede es enviar.
    enable(on, allowed) {
      ready = on;
      fields.disabled = !allowed;
      if (cancel) cancel.disabled = !allowed;
      for (const { field } of rows) field.enable?.(allowed);
      buttons();
    },
  });

  /** Deja todos los campos vacíos. */
  function clean() {
    for (const row of rows) {
      row.touched = false;
      row.field.set(null);
      row.say('');
    }
    done.textContent = '';
  }
  async function submit() {
    if (!ready || busy) return;
    let first = null;
    const values = {};
    for (const { spec, field, say } of rows) {
      const value = field.get();
      const empty = value === null || value === '' || (Array.isArray(value) && !value.length);
      const problem = field.wrong?.() || (spec.required && empty ? 'Hay que rellenarlo.' : '');
      say(problem);
      if (problem) first ??= field;
      values[spec.key] = value;
    }
    if (first) { first.focus(); return; }
    busy = true;
    buttons();
    const secret = rows.filter(({ spec }) => spec.type === 'password').map(({ spec }) => spec.key);
    const ok = await own.send({ values, secret });
    busy = false;
    buttons();
    if (!ok) return;
    // Lo que se haya cambiado mientras se enviaba se queda.
    for (const row of rows) {
      if (!same(row.field.get(), values[row.spec.key])) continue;
      row.touched = false;
      if (props.reset) row.field.set(null);
    }
    done.textContent = `Enviado a las ${new Date().toLocaleTimeString('es')}`;
  }

  clean();
  const { busy: sending } = own;
  return Object.assign(own, {
    writing: () => rows.some((row) => row.touched),
    busy: () => rows.some(({ field }) => field.busy?.()) || sending(),
    destroy() { for (const { field } of rows) field.destroy?.(); },
    draft() {
      const used = rows.filter((row) => row.touched || row.applied !== null);
      return used.length ? used.map(({ spec, field, touched, applied }) => ({ key: spec.key, type: spec.type, value: field.get(), touched, applied })) : null;
    },
    restore(written) {
      for (const { key, type, value, touched, applied } of written) {
        const row = rows.find(({ spec }) => spec.key === key);
        // Lo escrito para otra clase de campo ya no sirve.
        if (!row || row.spec.type !== type) continue;
        // Si mientras tanto ha llegado algo nuevo para él, vale eso.
        if (!touched && applied !== row.applied) continue;
        row.touched = touched;
        row.field.set(value);
      }
    },
  });
}
