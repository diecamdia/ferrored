// Los avisos (`ui-notification`): salen por encima de cualquier página. Cada
// pantalla que cierra uno manda cómo lo ha cerrado; a quien solo puede mirar se
// le cierran sin mandar nada.

import { control, nextId } from './controls.js';
import { h } from './dom.js';
import { isEmail } from './inputs.js';
import { style } from './style.js';

const editable = (element) => element?.matches?.('input, select, textarea') ?? false;

/** Un aviso abierto. `gone()` se llama al quitarlo de la pantalla. */
function open(spec, { operate, order, gone }) {
  const { props } = spec;
  const text = h('p', { className: 'texto-aviso', id: nextId() });
  const field = props.input ? h('input', { type: props.input, id: nextId(), maxLength: props.maxLength, autocomplete: 'off' }) : null;
  const problem = h('small', { className: 'problema', id: nextId(), role: 'alert', hidden: true });
  if (field) {
    field.setAttribute('aria-describedby', `${text.id} ${problem.id}`);
    if (props.input === 'number') field.step = 'any';
    if (!props.inputLabel) field.setAttribute('aria-label', spec.name);
  }
  const box = field ? h('div', { className: 'campo-form' },
    props.inputLabel ? h('label', { className: 'etiqueta', htmlFor: field.id }, props.inputLabel) : null, field, problem) : null;
  const dismiss = props.dismiss !== null ? h('button', { type: 'button', className: 'boton secundario' }, props.dismiss) : null;
  const confirm = props.confirm !== null ? h('button', { type: 'button', className: 'boton' }, props.confirm) : null;
  // Para quien solo puede mirar: quita el aviso de su pantalla.
  const hide = dismiss || confirm || field ? h('button', { type: 'button', className: 'boton secundario', hidden: true }, props.dismiss ?? 'Cerrar') : null;
  const left = props.seconds > 0 && props.countdown ? h('div', { className: 'cuenta', ariaHidden: 'true' }, h('i')) : null;
  const content = h('div', {}, left, text, box, hide ? h('div', { className: 'botones' }, dismiss, confirm, hide) : null);

  let mark;
  let connected = false;
  let allowed = false;
  /** El mensaje que se está contestando. */
  let answering;
  let closed = false;
  let timer;
  const own = control(content, { operate, order, id: spec.id }, {
    render() {},
    enable(on, may) {
      connected = on;
      allowed = may;
      for (const part of [dismiss, confirm, field]) if (part) part.disabled = !on;
      for (const part of [dismiss, confirm, box]) if (part) part.hidden = !may;
      if (hide) hide.hidden = may;
    },
  });
  const element = h('section', { className: 'aviso', role: 'region', ariaLabel: spec.name, tabIndex: -1 }, own.element);
  style(element, 'border-left-color', props.color);
  if (left) style(left, '--avance', props.barColor || props.color);

  const remove = () => {
    if (closed) return;
    closed = true;
    clearTimeout(timer);
    element.remove();
    gone();
  };
  /**
   * Lo cierra quien lo tiene delante: sigue ahí hasta que ferrored lo confirma,
   * y también si mientras tanto ha llegado otro mensaje, que nadie ha visto.
   */
  async function answer(close, value) {
    if (answering === mark || closed || !connected) return;
    const answered = mark;
    answering = answered;
    const ok = await own.send({ close, mark, value, secret: props.input === 'password' });
    if (answering === answered) answering = undefined;
    if (ok && mark === answered) remove();
  }
  function accept() {
    if (!field) { answer('confirm_clicked'); return; }
    // Lo que el navegador no entiende (un número a medias) sale vacío.
    const wrong = field.validity.badInput || (props.input === 'email' && field.value && !isEmail(field.value));
    problem.textContent = wrong ? (props.input === 'email' ? 'No es una dirección de correo.' : 'No es válido.') : '';
    problem.hidden = !wrong;
    field.setAttribute('aria-invalid', String(Boolean(wrong)));
    if (wrong) return;
    const number = props.input === 'number';
    answer('confirm_clicked', number ? (field.value === '' ? null : field.valueAsNumber) : field.value);
  }
  /** Se cierra solo: nadie lo ha pulsado, así que no espera a nada. */
  function vanish(close) {
    if (closed) return;
    if (connected && allowed && answering !== mark) order(spec.id, { close, mark });
    remove();
  }

  dismiss?.addEventListener('click', () => answer('dismiss_clicked'));
  confirm?.addEventListener('click', accept);
  hide?.addEventListener('click', remove);
  field?.addEventListener('input', () => { problem.hidden = true; field.removeAttribute('aria-invalid'); });
  field?.addEventListener('keydown', (event) => {
    if (event.key === 'Enter' && !event.isComposing) { event.preventDefault(); accept(); }
  });
  element.addEventListener('keydown', (event) => {
    if (event.key !== 'Escape') return;
    event.stopPropagation();
    if (allowed ? dismiss : hide) (allowed ? () => answer('dismiss_clicked') : remove)();
  });

  return {
    element, vanish, remove,
    props: JSON.stringify(props),
    draft: () => field?.value,
    restore(text) { if (field && text) field.value = text; },
    update: own.update,
    online: own.online,
    show(event) {
      ({ mark } = event);
      text.textContent = event.text;
      text.hidden = !event.text;
    },
    start() {
      if (props.seconds > 0) {
        // El navegador no admite plazos de más de 24 días.
        timer = setTimeout(() => vanish('timeout'), Math.min(props.seconds * 1000, 2 ** 31 - 1));
        const bar = left?.firstChild;
        bar?.animate([{ width: '100%' }, { width: '0%' }], { duration: props.seconds * 1000, fill: 'forwards' });
      }
      // Con un campo se pone el cursor en él, si nadie está escribiendo en otro.
      if (field && allowed && !editable(document.activeElement)) field.focus();
    },
  };
}

/** Todos los avisos de un panel. `order(widget, datos)` manda una orden. */
export function notices({ order }) {
  let specs = new Map();
  let operate = false;
  let connected = false;
  let values = {};
  const shown = new Map();
  /** El último que se ha visto de cada nodo, para no repetirlo al reconectar. */
  const seen = new Map();
  let first = true;
  /** El suceso de cada aviso abierto. */
  const last = new Map();
  const places = new Map();

  function place(position) {
    if (!places.has(position)) {
      const area = h('div', { className: `avisos ${position}`, role: 'log', ariaLive: 'assertive', ariaLabel: 'Avisos' });
      document.body.append(area);
      places.set(position, area);
    }
    return places.get(position);
  }

  function happen(event) {
    if (!specs.has(event.widget) || seen.get(event.widget) === event.mark) return;
    seen.set(event.widget, event.mark);
    const current = shown.get(event.widget);
    if (!event.open) { current?.vanish('input_msg'); return; }
    // Si ya está abierto, solo cambia lo que dice.
    if (current?.props === JSON.stringify(propsOf(event))) { current.show(event); last.set(event.widget, event); return; }
    raise(event);
  }

  /** Cómo se pinta: lo que traiga para esta pantalla, lo de `msg.ui_update` o lo suyo. */
  const propsOf = ({ widget, props }) => props ?? values[widget]?.props ?? specs.get(widget).props;

  /** Enseña un aviso; si ya estaba con otro aspecto, lo cambia. */
  function raise(event) {
    const id = event.widget;
    const current = shown.get(id);
    const draft = current?.draft();
    current?.remove();
    const props = propsOf(event);
    const notice = open({ ...specs.get(id), props }, { operate, order, gone: () => shown.delete(id) });
    shown.set(id, notice);
    last.set(id, event);
    notice.update(values[id] ?? {});
    notice.online(connected);
    notice.show(event);
    place(props.position).append(notice.element);
    notice.start();
    notice.restore(draft);
  }

  function refresh(id) {
    const notice = shown.get(id);
    if (notice && notice.props !== JSON.stringify(propsOf(last.get(id)))) raise(last.get(id));
    else notice?.update(values[id] ?? {});
  }

  /** El navegador no ha dejado abrir otra página: queda el enlace. */
  function blocked(url) {
    const close = () => element.remove();
    const element = h('section', { className: 'aviso', role: 'region', ariaLabel: 'Página nueva' },
      h('p', { className: 'texto-aviso' }, 'El navegador no ha dejado abrir una página: ', h('a', { href: url, target: '_blank', rel: 'noopener', onclick: close }, url)),
      h('div', { className: 'botones' }, h('button', { type: 'button', className: 'boton secundario', onclick: close }, 'Cerrar')));
    place('top right').append(element);
  }

  return {
    blocked,
    /** El panel ha cambiado o se ha vuelto a conectar. */
    setup(panel, state) {
      const changed = operate !== state.operate;
      ({ operate, values } = state);
      const next = new Map(panel.notices.map((spec) => [spec.id, spec]));
      for (const [id, notice] of shown) if (changed || !next.has(id)) notice.remove();
      specs = next;
      connected = true;
      for (const [id, notice] of [...shown]) { notice.online(true); refresh(id); }
      // Al abrir la página no salen los avisos de antes; al reconectar, sí los
      // que se hayan perdido.
      if (first) for (const event of state.events) seen.set(event.widget, event.mark);
      else state.events.forEach(happen);
      first = false;
    },
    happen,
    update(news) { for (const id of Object.keys(news)) refresh(id); },
    online(now) {
      connected = now;
      for (const notice of shown.values()) notice.online(now);
    },
    clear() {
      for (const notice of shown.values()) notice.remove();
      first = true;
    },
  };
}
