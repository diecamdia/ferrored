// Los que se escriben: `ui-text-input` y `ui-number-input`. Lo que está a medio
// escribir no se toca aunque llegue otro valor o se corte la conexión: se
// marca como «sin enviar» hasta que ferrored lo confirma o se deja con Escape.

import { control, nextId } from './controls.js';
import { h } from './dom.js';
import { icon } from './icons.js';

export const isEmail = (text) => /^[^\s@]+@[^\s@]+$/.test(text);

/**
 * Lo común. `read()` da `{ value }` o `{ problem }` con lo escrito en `field`, y
 * `write(valor)` enseña el confirmado.
 */
function entry(props, context, field, { read, write, extra = [], lockOffline = false }) {
  const label = h('label', { className: 'etiqueta', htmlFor: field.id = nextId() }, props.label);
  if (!props.label) field.setAttribute('aria-label', context.name);
  field.title = props.tooltip ?? '';
  const mark = icon(props.icon);
  const clear = props.clearable ? h('button', { type: 'button', className: 'quitar', title: 'Borrar', ariaLabel: 'Borrar' }, icon('close')) : null;
  const box = h('div', { className: 'caja' },
    props.iconOutside || props.iconRight ? null : mark, field, clear, ...extra, !props.iconOutside && props.iconRight ? mark : null);
  const line = props.iconOutside && mark
    ? h('div', { className: 'con-icono' }, props.iconRight ? null : mark, box, props.iconRight ? mark : null) : box;
  const hint = h('small', { className: 'sin-enviar', id: nextId(), role: 'status' });
  const problem = h('small', { className: 'problema', id: nextId(), role: 'alert', hidden: true });
  field.setAttribute('aria-describedby', `${hint.id} ${problem.id}`);
  const element = h('div', { className: 'entrada escribir' }, props.label ? label : null, line, problem, hint);

  let known;
  let dirty = false;
  let connected = false;
  let gone = false;
  let timer = null;
  /** Lo que va de camino, para no mandarlo otra vez al salir del campo. */
  let flying = null;
  /** Se ha borrado con el aspa: como en Dashboard 2, sale un nulo. */
  let cleared = false;

  const complain = (text) => {
    problem.textContent = text;
    problem.hidden = !text;
    field.setAttribute('aria-invalid', String(Boolean(text)));
  };
  const show = () => {
    write(known);
    field.placeholder = known === undefined ? 'sin datos todavía' : '';
    if (clear) clear.hidden = !dirty && (known ?? '') === '';
  };
  const settle = () => { hint.textContent = dirty ? 'Sin enviar' : ''; };
  const own = control(element, context, {
    render(state) {
      known = state.value;
      if (!dirty) show();
    },
    enable(on, allowed) {
      connected = on;
      // Sin conexión no se deja escribir, pero el cursor se queda donde está.
      field.disabled = lockOffline ? !on : !allowed;
      field.readOnly = !on;
      for (const button of [clear, ...extra.flatMap((part) => [...part.querySelectorAll('button')])]) if (button) button.disabled = !on;
      if (!on) stop();
    },
  });

  const stop = () => { clearTimeout(timer); timer = null; };
  const submit = async () => {
    stop();
    if (gone || !connected) return;
    const now = cleared ? { value: null } : read();
    complain(now.problem ?? '');
    if (now.problem) return;
    const text = field.value;
    flying = text;
    const ok = await own.send({ value: now.value, secret: field.type === 'password' });
    if (flying === text) flying = null;
    // Si mientras tanto se ha seguido escribiendo, lo nuevo sigue sin enviar.
    if (ok && field.value === text) { dirty = false; show(); }
    settle();
  };
  const edited = () => {
    dirty = true;
    cleared = false;
    if (clear) clear.hidden = false;
    complain('');
    settle();
    stop();
    if (typeof props.delay === 'number') timer = setTimeout(submit, props.delay);
  };

  field.addEventListener('input', edited);
  field.addEventListener('keydown', (event) => {
    if (event.key === 'Enter' && field.tagName !== 'TEXTAREA' && !event.isComposing) {
      if (props.onEnter) submit();
    } else if (event.key === 'Escape' && dirty) {
      event.stopPropagation();
      stop();
      dirty = false;
      complain('');
      own.forget();
      show();
      settle();
    }
  });
  // Salir del campo, no pasar a sus propios botones. Si no se ha escrito nada
  // no hay nada que mandar: pasar con el tabulador no da ninguna orden.
  box.addEventListener('focusout', (event) => {
    if (box.contains(event.relatedTarget) || !props.onBlur || !dirty || flying === field.value) return;
    submit();
  });
  clear?.addEventListener('click', () => {
    field.value = '';
    field.focus();
    edited();
    cleared = true;
    if (props.onClear) submit();
  });

  const { busy } = own;
  return Object.assign(own, {
    edited,
    writing: () => dirty,
    busy: () => Boolean(timer) || busy(),
    destroy() { gone = true; stop(); },
    draft: () => (dirty ? { text: field.value, type: field.type, focused: field === document.activeElement } : null),
    restore(draft) {
      // Una contraseña a medias no puede acabar a la vista.
      if (draft.type === 'password' && field.type !== 'password') return;
      field.value = draft.text;
      dirty = true;
      if (clear) clear.hidden = false;
      settle();
      if (draft.focused) field.focus();
    },
  });
}

export function textInput(props, context) {
  const { mode } = props;
  const lines = mode === 'textarea';
  const field = lines ? h('textarea', { rows: props.rows }) : h('input', { type: mode });
  if (['text', 'textarea', 'password', 'email'].includes(mode)) field.maxLength = props.maxLength;
  field.autocomplete = mode === 'password' ? 'new-password' : 'off';
  return entry(props, context, field, {
    lockOffline: mode === 'color',
    read() {
      if (field.validity.badInput) return { problem: 'Está incompleto o mal escrito.' };
      if (mode === 'email' && field.value && !isEmail(field.value)) return { problem: 'No es una dirección de correo.' };
      return { value: field.value };
    },
    write(value) { field.value = value ?? ''; },
  });
}

export function numberInput(props, context) {
  const { min, max, step } = props;
  const field = h('input', { type: 'number', step: 'any', inputMode: 'decimal', autocomplete: 'off' });
  if (min !== null) field.min = min;
  if (max !== null) field.max = max;
  const decimals = Math.max(...[step, min ?? 0].map((n) => (String(n).split('.')[1] ?? '').length));
  const move = (by) => {
    const from = Number.isNaN(field.valueAsNumber) ? null : field.valueAsNumber;
    let next = from === null ? min ?? 0 : Number((from + by * step).toFixed(Math.max(decimals, (String(from).split('.')[1] ?? '').length)));
    if (min !== null) next = Math.max(next, min);
    if (max !== null) next = Math.min(next, max);
    if (next === from) return;
    field.value = next;
    own.edited();
  };
  const spin = (text, label, by) => {
    const button = h('button', { type: 'button', ariaLabel: label, title: label, onclick: () => {
      // Safari no enfoca un botón al pulsarlo, y al salir de aquí se manda.
      button.focus();
      move(by);
    } }, text);
    return button;
  };
  const spinner = h('div', { className: `pasos${props.stacked ? ' apilados' : ''}` }, spin('−', 'Menos', -1), spin('+', 'Más', 1));
  field.addEventListener('keydown', (event) => {
    if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
    event.preventDefault();
    if (!field.readOnly) move(event.key === 'ArrowUp' ? 1 : -1);
  });
  const range = [min !== null && `desde ${min}`, max !== null && `hasta ${max}`].filter(Boolean).join(' ');
  const own = entry({ ...props, onClear: true }, context, field, {
    extra: [spinner],
    read() {
      if (field.validity.badInput) return { problem: 'No es un número.' };
      if (field.value === '') return { value: null };
      const value = field.valueAsNumber;
      if ((min !== null && value < min) || (max !== null && value > max)) return { problem: `Tiene que ser un número ${range}.` };
      return { value };
    },
    write(value) { field.value = value ?? ''; },
  });
  return own;
}
