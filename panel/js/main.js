// La página de un panel: une la conexión, la navegación y los widgets.

import { mergePoints } from './chart.js';
import { connection, login, logout } from './connection.js';
import { h } from './dom.js';
import { applyTheme, renderPage } from './layout.js';
import { notices } from './notices.js';
import { mergeRows } from './table.js';

const $ = (id) => document.getElementById(id);
const container = $('pagina');
const nav = $('paginas');
const menu = $('menu');

/** El panel, como lo describe ferrored; `null` hasta que llega. */
let panel = null;
/** Lo último que se sabe de cada widget. */
let values = {};
/** Los puntos por serie de las gráficas que tienen un tope. */
let limits = new Map();
let page = null;
let view = null;
let operate = false;
let online = false;
/** Lo que había a medio escribir en los widgets que ya no están pintados. */
const drafts = new Map();
let author;

const link = connection({ onMessage, onLost, onLogin });
const alerts = notices({ order: link.order });

function onMessage(message) {
  if (message.layout) {
    const same = JSON.stringify(message.layout) === JSON.stringify(panel);
    const other = operate !== message.operate;
    // Lo que ha escrito alguien no es para quien entre después.
    if (author !== undefined && author !== message.user) drafts.clear();
    author = message.user;
    panel = message.layout;
    operate = message.operate;
    limits = new Map(panel.pages.flatMap((p) => p.groups.flatMap((g) => g.widgets))
      .filter((widget) => widget.props?.maxPoints).map((widget) => [widget.id, widget.props.maxPoints]));
    online = true;
    // Un corte breve no borra lo que se estaba viendo, salvo lo que ferrored
    // ya no sabe (se ha reiniciado).
    values = {};
    receive(message.values);
    $('usuario').textContent = message.user ? `${message.user}${operate ? '' : ' (solo lectura)'}` : '';
    $('salir').hidden = !message.user;
    $('conexion').hidden = true;
    document.body.classList.remove('sin-conexion');
    if (same && !other && view) {
      for (const [id, widget] of view.widgets) {
        widget.update(values[id] ?? {});
        widget.online?.(true);
      }
    } else show();
    alerts.setup(panel, { operate, values, events: message.events });
    return;
  }
  message.events?.forEach(alerts.happen);
  if (!message.values) return;
  receive(message.values);
  for (const id of Object.keys(message.values)) view?.widgets.get(id)?.update(values[id]);
  alerts.update(message.values);
}

/** Guarda lo que llega; de las gráficas y las tablas solo viene lo nuevo. */
function receive(news) {
  for (const [id, state] of Object.entries(news)) {
    if (state.chart) state.chart = mergePoints(values[id]?.chart, state.chart, limits.get(id));
    if (state.rows) state.rows = mergeRows(values[id]?.rows, state.rows);
    // Cómo se pinta, si ha cambiado, solo viene la primera vez.
    state.props ??= values[id]?.props;
    values[id] = state;
  }
}

function onLost() {
  block();
  if (container.querySelector('.acceso')) return;
  const notice = $('conexion');
  if (!notice.hidden) return;
  const time = new Date().toLocaleTimeString('es');
  notice.textContent = `Sin conexión con ferrored desde las ${time}. Lo que se ve es de antes.`;
  notice.hidden = false;
  document.body.classList.add('sin-conexion');
}

/** Bloquea los mandos: sin conexión no se puede mandar nada. */
function block() {
  online = false;
  alerts.online(false);
  for (const widget of view?.widgets.values() ?? []) widget.online?.(false);
}

const clean = (path) => decodeURIComponent(path).toLowerCase().replace(/\/+/g, '/').replace(/\/$/, '');

/** Quita los widgets de la pantalla y guarda lo que estaba a medio escribir. */
function leave() {
  for (const [id, widget] of view?.widgets ?? []) {
    const draft = widget.draft?.();
    if (draft) drafts.set(id, draft);
    widget.destroy?.();
  }
  view = null;
}

/** Pinta la página de la dirección actual o, si no es ninguna, la primera. */
function show() {
  page = panel.pages.find((p) => clean(p.path) === clean(location.pathname))
    ?? panel.pages.find((p) => p.visible && !p.disabled)
    ?? panel.pages[0];
  document.title = page ? `${page.name} · ${panel.name}` : panel.name;
  document.querySelector('header h1').textContent = page?.name || panel.name;
  const shown = panel.pages.filter((p) => p.visible);
  menu.hidden = shown.length < 2;
  nav.replaceChildren(...shown.map((p) => h('a', {
    href: p.path || '/',
    'aria-current': p === page ? 'page' : null,
    'aria-disabled': p.disabled ? 'true' : null,
    tabIndex: p.disabled ? -1 : 0,
    onclick: (event) => {
      if (event.ctrlKey || event.metaKey || event.shiftKey) return;
      event.preventDefault();
      closeMenu();
      if (p.disabled || p === page) return;
      history.pushState(null, '', p.path || '/');
      show();
      scrollTo(0, 0);
    },
  }, p.name)));
  leave();
  if (!page) {
    container.replaceChildren(h('p', { className: 'vacio' }, 'Este panel no tiene ninguna página.'));
    return;
  }
  applyTheme(page.theme);
  view = renderPage(page, container, { operate, order: link.order });
  for (const [id, widget] of view.widgets) {
    if (values[id]) widget.update(values[id]);
    widget.online?.(online);
    if (drafts.has(id)) widget.restore?.(drafts.get(id));
    drafts.delete(id);
  }
}

function closeMenu() {
  nav.hidden = true;
  menu.setAttribute('aria-expanded', 'false');
}

/** Pide usuario y contraseña en lugar del panel, y conecta al acertar. */
function onLogin() {
  leave();
  alerts.clear();
  panel = null;
  values = {};
  closeMenu();
  menu.hidden = true;
  $('usuario').textContent = '';
  $('salir').hidden = true;
  $('conexion').hidden = true;
  document.body.classList.remove('sin-conexion');
  const error = h('p', { className: 'error', role: 'alert', hidden: true });
  const username = h('input', { name: 'username', autocomplete: 'username', autocapitalize: 'none', required: true });
  const password = h('input', { name: 'password', type: 'password', autocomplete: 'current-password', required: true });
  const enter = h('button', { type: 'submit' }, 'Entrar');
  container.replaceChildren(h('form', {
    className: 'acceso',
    onsubmit: async (event) => {
      event.preventDefault();
      enter.disabled = true;
      error.hidden = true;
      try {
        await login(username.value, password.value);
        link.connect();
      } catch (failure) {
        error.textContent = failure instanceof TypeError ? 'No se puede llegar a ferrored.' : failure.message;
        error.hidden = false;
        enter.disabled = false;
        password.select();
      }
    },
  },
  h('h2', {}, 'Entra para ver el panel'),
  h('label', {}, 'Usuario', username),
  h('label', {}, 'Contraseña', password),
  error, enter));
  username.focus();
}

menu.addEventListener('click', () => {
  nav.hidden = !nav.hidden;
  menu.setAttribute('aria-expanded', String(!nav.hidden));
});
// Al revocar la sesión, ferrored corta y se vuelve a pedir la contraseña.
$('salir').addEventListener('click', () => { author = null; logout().catch(() => {}); });
addEventListener('popstate', () => { if (panel) show(); });
new ResizeObserver(() => view?.resize()).observe(container);

link.connect();
