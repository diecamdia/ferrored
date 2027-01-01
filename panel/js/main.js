// La página de un panel: une la conexión, la navegación y los widgets.

import { mergePoints } from './chart.js';
import { connection, login, logout } from './connection.js';
import { h } from './dom.js';
import { applyTheme, renderPage } from './layout.js';
import { bar } from './nav.js';
import { notices } from './notices.js';
import { mergeRows } from './table.js';
import { keepImages } from './template.js';
import { windows } from './windows.js';

const $ = (id) => document.getElementById(id);
const container = $('pagina');
const nav = bar({ button: $('menu'), list: $('paginas'), go });
const dialogs = windows($('ventanas'), [document.querySelector('header'), $('paginas'), container]);

/** El panel, como lo describe ferrored; `null` hasta que llega. */
let panel = null;
/** Lo último que se sabe de cada widget. */
let values = {};
/** Lo que un `ui-control` ha cambiado solo para esta pantalla. */
let mine = {};
/** Los puntos por serie de las gráficas que tienen un tope. */
let limits = new Map();
let page = null;
let view = null;
let operate = false;
let online = false;
/** Lo que había a medio escribir en los widgets que ya no están pintados. */
const drafts = new Map();
let author;

/** Los trozos de la foto que está llegando. */
let parts = [];

const link = connection({ onMessage, onLost, onLogin });
const alerts = notices({ order: link.order });
/** Lo que se sabe de un widget, un grupo o una página. */
const stateOf = (id) => (mine[id] ? { ...values[id], ...mine[id] } : values[id] ?? {});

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
    mine = {};
    parts = [];
    receive(message.values);
    $('usuario').textContent = message.user ? `${message.user}${operate ? '' : ' (solo lectura)'}` : '';
    $('salir').hidden = !message.user;
    $('conexion').hidden = true;
    document.body.classList.remove('sin-conexion');
    if (same && !other && view) {
      view.refresh(page.id);
      for (const widget of view.widgets.values()) widget.online(true);
      paintMenu();
      look({ back: true });
    } else show({ back: true });
    alerts.setup(panel, { operate, values, events: message.events });
    return;
  }
  if (message.image) { receiveImage(message); return; }
  if (message.mine) {
    const before = mine;
    mine = message.mine;
    refresh(new Set([...Object.keys(before), ...Object.keys(mine)]));
  }
  if (message.values) {
    receive(message.values);
    refresh(Object.keys(message.values));
    alerts.update(message.values);
  }
  message.events?.forEach((event) => (event.text === undefined ? steer(event) : alerts.happen(event)));
}

function refresh(ids) {
  for (const id of ids) view?.refresh(id);
  if (panel?.pages.some((p) => [...ids].includes(p.id))) paintMenu();
}

/** Lo que pide un `ui-control`: ir a una página, abrir ventanas u otra dirección. */
function steer({ page: to, query, windows: some, url, target }) {
  if (to === '') {
    // Volver a cargar se llevaría lo que alguien está escribiendo.
    if (view && [...view.widgets.values()].some((widget) => widget.writing())) show();
    else location.reload();
    return;
  }
  if (to !== undefined) {
    const { pages } = panel;
    const at = pages.indexOf(page);
    const step = { '+1': 1, '-1': -1 }[to];
    const next = step ? pages[(at + step + pages.length) % pages.length] : pages.find((p) => p.id === to);
    if (next) go(next, new URLSearchParams(query ?? {}).toString());
  }
  for (const [id, open] of Object.entries(some ?? {})) (open ? dialogs.open : dialogs.close)(id);
  if (!url) return;
  if (target === undefined || target === '_self') { location.href = url; return; }
  const opened = open(url, target);
  if (opened) opened.opener = null;
  else alerts.blocked(url);
}

/** Lo que hace un botón, además de mandar: ir a una página o abrir una ventana. */
function act({ type, target }) {
  if (!panel) return;
  if (type === 'navigate' && target === '_back') {
    if (history.state?.inside) history.back();
    return;
  }
  const inMenu = panel.pages.filter((p) => (stateOf(p.id).visible ?? p.visible) && (stateOf(p.id).enabled ?? !p.disabled));
  const at = inMenu.indexOf(page);
  const step = { _next: inMenu[(at + 1) % inMenu.length], _prev: inMenu.at(at < 0 ? -1 : at - 1) };
  const next = type !== 'navigate' ? panel.pages.find((p) => p.groups.some(({ id }) => id === target))
    : target in step ? step[target] : panel.pages.find((p) => p.id === target);
  if (!next) return;
  if (next !== page) go(next);
  if (type !== 'navigate') dialogs.open(target, type === 'modal');
}

/** Enseña una página, con su dirección en la barra del navegador. */
function go(next, query = '') {
  const same = next === page && location.search === (query && `?${query}`);
  if (same) return;
  history.pushState({ inside: true }, '', `${next.path || '/'}${query && `?${query}`}`);
  if (next === page) { look(); return; }
  show();
  scrollTo(0, 0);
}

/** La página que ferrored sabe que se está viendo. */
let looking = null;
/** La pestaña que se ve, y la que sabe ferrored. */
let tab = null;
let lookingTab = null;
/** Se lo dice; al volver de un corte (`back`) la misma no cuenta como otra vez. */
function look({ back = false } = {}) {
  if (!page) return;
  const query = Object.fromEntries(new URLSearchParams(location.search));
  const again = back && looking === page.id;
  const news = tab && !(again && lookingTab === tab.id) ? { tab } : {};
  if (!link.look({ at: page.id, query, again, ...news })) return;
  looking = page.id;
  lookingTab = tab?.id;
}

function paintMenu() {
  nav.paint(panel, page, stateOf);
}

/** Guarda lo que llega; de las gráficas y las tablas solo viene lo nuevo. */
function receive(news) {
  for (const [id, state] of Object.entries(news)) {
    if (state.chart) state.chart = mergePoints(values[id]?.chart, state.chart, limits.get(id));
    if (state.rows) state.rows = mergeRows(values[id]?.rows, state.rows);
    if (state.tree) state.images = keepImages(values[id]?.images, state.tree);
    // Cómo se pinta, si ha cambiado, solo viene la primera vez.
    state.props ??= values[id]?.props;
    values[id] = state;
  }
}

/** Junta los trozos de una foto de una template, que llegan de una en una. */
function receiveImage({ image, widget, part, end }) {
  parts.push(part);
  if (!end) return;
  values[widget]?.images?.set(image, parts.join(''));
  parts = [];
  refresh([widget]);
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
  for (const widget of view?.widgets.values() ?? []) widget.online(false);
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
function show({ back = false } = {}) {
  const before = page?.id;
  page = panel.pages.find((p) => clean(p.path) === clean(location.pathname))
    ?? panel.pages.find((p) => (stateOf(p.id).visible ?? p.visible) && (stateOf(p.id).enabled ?? !p.disabled))
    ?? panel.pages[0];
  document.title = page ? `${page.name} · ${panel.name}` : panel.name;
  document.querySelector('header h1').textContent = page?.name || panel.name;
  paintMenu();
  leave();
  // Al volver a pintar la misma, siguen la pestaña y las ventanas abiertas.
  if (page?.id !== before) { tab = null; dialogs.leave(); }
  if (!page) {
    container.replaceChildren(h('p', { className: 'vacio' }, 'Este panel no tiene ninguna página.'));
    return;
  }
  applyTheme(page.theme);
  const was = tab?.id;
  tab = null;
  let ready = false;
  view = renderPage(page, container, {
    operate, order: link.order, act, stateOf, tab: was,
    onTab(now) { tab = now; if (ready) look({ back: true }); },
  });
  ready = true;
  dialogs.mount(view.windows);
  for (const [id, widget] of view.widgets) {
    widget.online(online);
    if (drafts.has(id)) widget.restore?.(drafts.get(id));
    drafts.delete(id);
  }
  look({ back });
}

/** Pide usuario y contraseña en lugar del panel, y conecta al acertar. */
function onLogin() {
  leave();
  dialogs.leave();
  alerts.clear();
  panel = null;
  values = {};
  mine = {};
  looking = null;
  page = null;
  tab = null;
  nav.hide();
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

// Al revocar la sesión, ferrored corta y se vuelve a pedir la contraseña.
$('salir').addEventListener('click', () => { author = null; logout().catch(() => {}); });
addEventListener('popstate', () => { if (panel) show(); });
new ResizeObserver(() => view?.resize()).observe(container);

link.connect();
