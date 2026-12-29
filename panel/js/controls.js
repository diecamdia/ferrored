// Los mandos. Ninguno se queda en la posición que le ha puesto el dedo: enseña
// lo que ferrored confirma, y si una orden no sale, lo dice y vuelve atrás.

import { h } from './dom.js';
import { icon } from './icons.js';
import { style, textOn } from './style.js';

let ids = 0;

/** Un id para unir un mando con su etiqueta. */
export const nextId = () => `mando-${++ids}`;

/**
 * Lo común: cuándo se puede usar un mando, las órdenes en marcha y el aviso si
 * una falla. `render(estado)` pinta lo último confirmado y
 * `enable(si, permiso, habilitado)` lo bloquea o desbloquea; `permiso` no cuenta
 * si hay conexión, y `habilitado`, tampoco si el usuario solo puede mirar.
 */
export function control(element, { operate, order, id }, { render, enable }) {
  const notice = h('p', { className: 'fallo', role: 'alert', hidden: true });
  const wrapper = h('div', { className: 'mando' }, element, notice);
  let state = {};
  let connected = false;
  let running = 0;

  const refresh = () => {
    const allowed = operate && state.enabled !== false;
    enable(connected && allowed, allowed, state.enabled !== false);
  };
  const settle = () => { if (!running) render(state); };

  return {
    element: wrapper,
    update(next) { state = next; settle(); refresh(); },
    online(now) { connected = now; refresh(); },
    /** Si hay una orden en marcha: mientras tanto el mando no se cambia. */
    busy: () => running > 0,
    /** Lo que dice el aviso de la última orden, si falló. */
    failure: () => (notice.hidden ? '' : notice.textContent),
    fail(text) { notice.textContent = text; notice.hidden = false; },
    /** Quita el aviso de la última orden que falló. */
    forget() { notice.hidden = true; },
    /** Manda una orden y espera a saber cómo ha ido. */
    async send(args) {
      running += 1;
      notice.hidden = true;
      wrapper.classList.add('enviando');
      const result = await order(id, args);
      running -= 1;
      if (!running) wrapper.classList.remove('enviando');
      if (!result.ok) {
        notice.textContent = result.error;
        notice.hidden = false;
        result.late?.then(() => { if (notice.textContent === result.error) notice.hidden = true; });
      }
      settle();
      return result.ok;
    },
  };
}

export function button(props, context) {
  const mark = icon(props.icon);
  if (mark) style(mark, 'color', props.iconColor);
  const element = h('button', { type: 'button', className: `boton icono-${props.iconPosition || 'left'}`, title: props.tooltip },
    mark, props.label ? h('span', {}, props.label) : null);
  if (!props.label) element.setAttribute('aria-label', props.tooltip || context.name);
  if (style(element, 'background-color', props.buttonColor)) element.style.color = textOn(props.buttonColor);
  style(element, 'color', props.textColor);
  const own = control(element, context, {
    render() {},
    // Quien solo mira también puede ir a otra página o abrir una ventana.
    enable(on, allowed, enabled) { element.disabled = !(on || (props.action && !context.operate && enabled)); },
  });
  const send = (event, type = event.type) => {
    const { left, top, right, bottom } = element.getBoundingClientRect();
    return own.send({ type, clientX: event.clientX, clientY: event.clientY, bbox: { left, top, right, bottom } });
  };
  if (props.events.includes('click')) {
    element.addEventListener('click', async (event) => {
      if (context.operate && !(await send(event))) return;
      if (props.action) context.act(props.action);
    });
  }
  let pressed = false;
  const { busy } = own;
  own.busy = () => pressed || busy();
  if (props.events.includes('pointerdown') || props.events.includes('pointerup')) {
    const release = (event) => {
      if (!pressed) return;
      pressed = false;
      if (props.events.includes('pointerup')) send(event, 'pointerup');
    };
    element.addEventListener('pointerdown', (event) => {
      if (element.disabled || event.button !== 0) return;
      pressed = true;
      // Soltar fuera del botón también es soltar.
      element.setPointerCapture(event.pointerId);
      if (props.events.includes('pointerdown')) send(event);
    });
    element.addEventListener('pointerup', release);
    element.addEventListener('pointercancel', release);
  }
  return own;
}

const LAYOUTS = ['row-left', 'row-center', 'row-right', 'row-spread', 'col-center'];

export function toggle(props, context) {
  const label = h('span', { className: 'etiqueta', id: nextId() }, props.label);
  const icons = { on: icon(props.onicon), off: icon(props.officon) };
  const unknown = h('span', { className: 'sin-dato' }, 'sin datos todavía');
  const lever = h('button', { type: 'button', className: 'interruptor', role: 'switch' });
  if (props.label) lever.setAttribute('aria-labelledby', label.id);
  else lever.setAttribute('aria-label', context.name);
  style(lever, '--on', props.oncolor);
  style(lever, '--off', props.offcolor);
  const layout = LAYOUTS.includes(props.layout) ? props.layout : 'row-spread';
  const element = h('div', { className: `fila ${layout}` }, props.label ? label : null, unknown, icons.off, icons.on, lever);
  let shown;
  const show = (on) => {
    shown = on;
    lever.setAttribute('aria-checked', on === undefined ? 'mixed' : String(on));
    unknown.hidden = on !== undefined;
    if (icons.on) icons.on.toggleAttribute('hidden', on !== true);
    if (icons.off) icons.off.toggleAttribute('hidden', on === true);
  };
  const own = control(element, context, {
    render(state) { show(state.value); },
    enable(on) { lever.disabled = !on; },
  });
  const press = () => {
    if (lever.disabled) return;
    const on = shown !== true;
    show(on);
    own.send({ on });
  };
  const area = { label, line: element }[props.clickableArea] ?? lever;
  area.classList.add('pulsable');
  area.addEventListener('click', press);
  if (area === label) lever.addEventListener('click', press);
  return own;
}

export function slider(props, context) {
  const { min, max, step } = props;
  const label = h('label', { className: 'etiqueta', htmlFor: nextId() }, props.label);
  const rail = h('input', { type: 'range', id: label.htmlFor, title: props.tooltip });
  Object.assign(rail, { min, max, step });
  if (!props.label) rail.setAttribute('aria-label', context.name);
  style(rail, '--fill', props.color);
  style(rail, '--track', props.colorTrack);
  style(rail, '--thumb', props.colorThumb || props.color);
  const reading = h('output', { className: 'valor' });
  const field = props.showTextField ? h('input', { type: 'number', className: 'campo', ariaLabel: `${props.label || context.name}, valor` }) : null;
  if (field) Object.assign(field, { min, max, step });
  const steps = (max - min) / step;
  const ticks = props.showTicks && steps <= 50
    ? h('div', { className: 'marcas', ariaHidden: 'true' }, Array.from({ length: Math.floor(steps) + 1 }, () => h('i'))) : null;
  const element = h('div', { className: 'deslizador' }, props.label ? label : null,
    icon(props.iconPrepend), h('div', { className: 'carril' }, rail, ticks), icon(props.iconAppend), field ?? reading);

  let dragging = false;
  let known;
  const show = (value) => {
    const unknown = typeof value !== 'number';
    element.classList.toggle('desconocido', unknown);
    if (!unknown) rail.value = value;
    rail.style.setProperty('--at', unknown ? '0%' : `${(100 * (Math.min(Math.max(value, min), max) - min)) / (max - min)}%`);
    reading.classList.toggle('sin-dato', unknown);
    reading.textContent = unknown ? 'sin datos todavía' : props.showValue ? value : '';
    if (field && document.activeElement !== field) field.value = unknown ? '' : value;
  };
  const own = control(element, context, {
    render(state) {
      known = state.value;
      if (!dragging) show(known);
    },
    enable(on) { rail.disabled = !on; if (field) field.disabled = !on; },
  });

  // Al arrastrar sale una orden detrás de otra, siempre con el último valor:
  // si van despacio, se saltan los intermedios.
  let busy = false;
  let next = null;
  let last = null;
  const send = async (value) => {
    next = value;
    if (busy) return;
    busy = true;
    while (next !== null) {
      const now = next;
      next = null;
      if (now === last && now === known) continue;
      last = now;
      if (!(await own.send({ value: now }))) next = null;
    }
    busy = false;
  };
  // El sitio del valor no cambia mientras se arrastra: si el carril se
  // ensanchara, el dedo pasaría a señalar otro número.
  reading.style.minWidth = `${Math.max(...[min, max, min + step].map((n) => String(n).length)) + 1}ch`;
  const width = reading.style.minWidth;
  rail.addEventListener('pointerdown', () => { reading.style.minWidth = `${reading.offsetWidth}px`; });
  for (const end of ['pointerup', 'pointercancel']) rail.addEventListener(end, () => { reading.style.minWidth = width; });
  rail.addEventListener('input', () => {
    dragging = true;
    show(rail.valueAsNumber);
    if (props.continuous) send(rail.valueAsNumber);
  });
  rail.addEventListener('change', () => {
    dragging = false;
    send(rail.valueAsNumber);
  });
  field?.addEventListener('change', () => {
    if (field.value === '' || !field.checkValidity()) { field.reportValidity(); return; }
    show(field.valueAsNumber);
    send(field.valueAsNumber);
  });
  field?.addEventListener('blur', () => { if (!busy) show(known); });
  return Object.assign(own, { busy: () => dragging || busy
    || (field !== null && document.activeElement === field && field.value !== String(known ?? '')) });
}
