// Arranque del diseñador: junta el modelo, el lienzo, la paleta, el formulario
// y la depuración, y se ocupa de lo que es de todos (desplegar, el borrador,
// las pestañas, el teclado y el portapapeles).

import { ApiError, listen, login, logout, request, token } from './api.js';
import { Canvas, GRID } from './canvas.js';
import { Catalog } from './catalog.js';
import { DebugPanel } from './debug.js';
import { ask, h, s, toast } from './dom.js';
import { Form } from './form.js';
import { Groups } from './groups.js';
import { Model, newId } from './model.js';
import { Palette, quickAdd } from './palette.js';
import { isPanelConfig, place } from './panels.js';
import { Subflows } from './subflow-form.js';
import { isTemplate, templateOf } from './subflows.js';

const DRAFT = 'ferrored-borrador';
const $ = (selector) => document.querySelector(selector);

const model = new Model();
let catalog;
let canvas;
let form;
let groups;
let subflows;
let palette;
let debug;
/** Mientras desplegamos, para no avisar de nuestro despliegue como ajeno. */
let deploying = false;
/** Si los flujos no han podido arrancar, `{ message, node }`. */
let stopped = null;

// ---------------------------------------------------------------- Acceso

/** Pide usuario y contraseña hasta que ferrored los acepta. */
function askLogin() {
  return new Promise((resolve) => {
    const username = h('input', { type: 'text', autocomplete: 'username', required: true, id: 'usuario' });
    const password = h('input', { type: 'password', autocomplete: 'current-password', required: true, id: 'clave' });
    const problem = h('p', { className: 'problema', role: 'alert' });
    const send = async (event) => {
      event.preventDefault();
      try {
        await login(username.value, password.value);
        dialog.remove();
        resolve();
      } catch (error) {
        problem.textContent = error.message;
        password.select();
      }
    };
    const dialog = h('dialog', { oncancel: (event) => event.preventDefault() },
      h('form', { onsubmit: send }, h('h2', {}, 'Entrar en ferrored'),
        h('div', { className: 'campo' }, h('label', { htmlFor: 'usuario' }, 'Usuario'), username),
        h('div', { className: 'campo' }, h('label', { htmlFor: 'clave' }, 'Contraseña'), password),
        problem, h('button', { type: 'submit' }, 'Entrar')));
    document.body.append(dialog);
    dialog.showModal();
  });
}

/** Una petición que, si hace falta, pide antes la contraseña. */
async function authorized(call) {
  for (;;) {
    try {
      return await call();
    } catch (error) {
      if (!(error instanceof ApiError) || error.status !== 401) throw error;
      await askLogin();
    }
  }
}

// ---------------------------------------------------------------- Borrador

let draftTimer;

/** Guarda en el navegador lo que falta por desplegar, sin contraseñas. */
function saveDraft() {
  clearTimeout(draftTimer);
  draftTimer = setTimeout(() => {
    try {
      if (!model.changes()) localStorage.removeItem(DRAFT);
      else localStorage.setItem(DRAFT, JSON.stringify({ rev: model.rev, nodes: model.nodes.map(({ credentials, ...node }) => node) }));
    } catch { /* sin sitio o sin permiso: se sigue sin borrador */ }
  }, 300);
}

function readDraft() {
  try {
    const draft = JSON.parse(localStorage.getItem(DRAFT));
    return Array.isArray(draft?.nodes) ? draft : null;
  } catch { return null; }
}

/** Trae lo desplegado y, si lo hay, recupera el borrador. */
async function load({ draft = readDraft() } = {}) {
  const { flows, rev } = await authorized(() => request('GET', 'flows'));
  let nodes = model.readOnly ? null : draft?.nodes ?? null;
  if (nodes && draft.rev !== rev) {
    const answer = await ask('Hay un borrador sin desplegar',
      'Se hizo sobre una versión anterior: desde entonces se ha desplegado otra cosa. Si sigues con el borrador y lo despliegas, la sustituirá.',
      [['server', 'Usar lo desplegado'], ['draft', 'Seguir con el borrador']]);
    if (answer !== 'draft') nodes = null;
  } else if (nodes) {
    toast('Se ha recuperado lo que no estaba desplegado.', { actions: [['Descartarlo', () => load({ draft: null })]] });
  }
  if (!nodes && !flows.some((node) => node.type === 'tab') && !model.readOnly) nodes = [...flows, newTab(1)];
  form.forget();
  model.load(flows, rev, nodes);
  await checkState();
}

/** Pregunta si los flujos están en marcha y, si no, enseña por qué. */
async function checkState() {
  const { state, message, node } = await authorized(() => request('GET', 'flows/state'));
  setStopped(state === 'stop' ? { message, node } : null);
}

/**
 * El nodo de dentro de un subflujo que ha fallado. ferrored señala la instancia,
 * que es lo que hay en la pestaña, y nombra el de dentro en el mensaje.
 */
function innerNode(failure) {
  const ids = [...(failure?.message ?? '').matchAll(/\(id ([^()]+)\)/g)].map(([, id]) => id);
  return ids.find((id) => id !== failure.node && isTemplate(model.get(model.get(id)?.z))) ?? null;
}

function setStopped(failure) {
  stopped = failure;
  const box = $('#parado');
  box.hidden = !failure;
  const inner = innerNode(failure);
  if (failure) canvas.fail(failure.node, inner); else canvas.fail();
  if (failure) {
    const culprit = model.get(failure.node);
    const drawn = typeof culprit?.x === 'number' || isPanelConfig(culprit) || catalog.isConfig(culprit);
    box.replaceChildren(...[
      h('span', {}, h('strong', {}, 'Los flujos están parados: '), failure.message, model.readOnly ? '' : '. Corrígelo y despliega.'),
      drawn && h('button', { type: 'button', onclick: () => reveal(failure.node) }, 'Ver el nodo'),
      inner && h('button', { type: 'button', onclick: () => reveal(inner) }, 'Abrir el del subflujo'),
    ].filter(Boolean));
  }
  refresh();
}

// ---------------------------------------------------------------- Desplegar

async function deploy(overwrite = false) {
  if (deploying || model.readOnly) return;
  deploying = true;
  $('#desplegar').disabled = true;
  const { nodes } = model;
  try {
    if (overwrite) model.rev = (await authorized(() => request('GET', 'flows'))).rev;
    const { rev } = await authorized(() => request('POST', 'flows', { flows: nodes, rev: model.rev }, { 'Node-RED-Deployment-Type': 'full' }));
    form.forget();
    model.markDeployed(nodes, rev);
    setStopped(null);
    toast('Desplegado.');
  } catch (error) {
    if (error.status === 409) conflict();
    else {
      // Con los flujos parados no hay nada anterior en marcha: el motivo pasa a ser este.
      if (stopped && error.status === 400) setStopped({ message: error.message, node: error.node });
      else await checkState().catch(() => {});
      const inner = innerNode(error);
      if (error.node) { canvas.fail(error.node, inner); reveal(error.node); }
      toast(`No se ha desplegado: ${error.message}`, { error: true, actions: inner ? [['Abrir el del subflujo', () => reveal(inner)]] : [] });
    }
  } finally {
    deploying = false;
    refresh();
  }
}

async function conflict() {
  const answer = await ask('Alguien ha desplegado antes',
    'Lo desplegado ha cambiado desde que abriste el diseñador. Si sobrescribes, se pierden esos cambios; si recargas, se pierden los tuyos.',
    [['reload', 'Recargar lo desplegado'], ['overwrite', 'Sobrescribir'], ['', 'Cancelar']]);
  if (answer === 'overwrite') deploy(true);
  if (answer === 'reload') load({ draft: null });
}

/** Otro editor ha desplegado: sin cambios nuestros, se recarga solo. */
function onDeploy(revision) {
  if (deploying || !revision || revision === model.rev) return;
  if (!model.changes()) { load({ draft: null }); return; }
  toast('Otra persona ha desplegado cambios.', { actions: [['Ver opciones', conflict]] });
  checkState().catch(() => {});
}

// ---------------------------------------------------------------- Pestañas

function newTab(number) {
  return { id: newId(), type: 'tab', label: `Flujo ${number}`, disabled: false, info: '' };
}

function addTab() {
  let number = model.tabs().length + 1;
  while (model.tabs().some((tab) => tab.label === `Flujo ${number}`)) number++;
  const tab = newTab(number);
  model.add([tab]);
  openTab(tab.id);
}

function openTab(id) {
  canvas.open(id);
  canvas.select([]);
}

function renderTabs() {
  const tabs = model.tabs();
  const open = model.get(canvas.tab);
  if (open?.type !== 'tab' && !isTemplate(open)) canvas.open(subflows?.back() ?? tabs[0]?.id ?? null);
  const list = h('div', { role: 'tablist' }, tabs.map((tab) => h('button', {
    type: 'button', role: 'tab', ariaSelected: String(tab.id === canvas.tab), className: tab.disabled ? 'apagada' : '',
    onclick: () => openTab(tab.id),
  }, tab.label || 'Sin nombre')), isTemplate(model.get(canvas.tab))
    ? h('button', { type: 'button', role: 'tab', ariaSelected: 'true', className: 'subflujo' }, model.get(canvas.tab).name || 'Sin nombre') : null);
  const add = model.readOnly ? null : h('button', { type: 'button', title: 'Pestaña nueva', ariaLabel: 'Pestaña nueva', onclick: addTab }, '+');
  $('#pestanas').replaceChildren(...[list, add].filter(Boolean));
  const bar = subflows?.bar();
  const focused = $('#subflujo').contains(document.activeElement);
  $('#subflujo').hidden = !bar;
  $('#subflujo').replaceChildren(...bar ?? []);
  if (focused) ($('#subflujo button') ?? canvas.svg).focus();
}

// ---------------------------------------------------------------- Nodos

function addNode(type, x, y, wire = null, group = null) {
  if (!canvas.tab || model.readOnly || !subflows.allows(type)) return;
  const node = catalog.create(type, newId(), canvas.tab, Math.round(x / GRID) * GRID, Math.round(y / GRID) * GRID, model);
  // Los enlaces se eligen por su nombre: que lo tengan desde el principio.
  if (catalog.get(type)?.numbered) {
    const names = new Set(model.nodes.filter((other) => other.type === type).map((other) => other.name));
    let number = 1;
    while (names.has(`${type} ${number}`)) number += 1;
    node.name = `${type} ${number}`;
  }
  // Todo se deshace a la vez.
  model.together(() => putNode(node, wire, group));
  canvas.select([node.id]);
}

function putNode(node, wire, group) {
  if (catalog.category(node) === 'paneles') {
    const { widget, created } = place(model, catalog, node);
    node = widget;
    if (created.length) {
      model.add(created);
      toast('Se ha creado un panel con una página y un grupo. Se cambian en «Paneles», arriba.');
    }
  }
  if (wire?.to && wire.from) model.splice(node, wire);
  else {
    model.add([node]);
    if (wire?.to) model.connect(node.id, 0, wire.to);
    if (wire?.from) model.connect(wire.from, wire.port, node.id);
  }
  if (group) model.addToGroup(group, [node.id]);
}

/** Lleva a un nodo: a su pestaña o, si es de un panel, a su formulario. */
function reveal(id) {
  if (canvas.reveal(id)) refresh();
  else if (isPanelConfig(model.get(id)) || catalog.isConfig(model.get(id))) form.openPanels(id);
}

/**
 * Si un mensaje de depuración es de lo que está abierto: de la pestaña o, con un
 * subflujo, de alguna de sus instancias. `path` es `pestaña/instancia/…`.
 */
function inOpen(path) {
  const [top, ...instances] = path.split('/');
  return top === canvas.tab || instances.some((id) => templateOf(model.get(id)) === canvas.tab);
}

/** Pone un nodo en el centro, bajando si el sitio ya está ocupado. */
function addInCenter(type) {
  const { x, y: start } = canvas.center();
  let y = start;
  while (model.inTab(canvas.tab).some((node) => node.type !== 'group' && Math.abs(node.x - x) < 80 && Math.abs(node.y - y) < 40)) y += 40;
  addNode(type, x, y);
}

function deleteSelection() {
  const wire = canvas.wires.get(canvas.wire);
  if (!canvas.selected.size && !wire) return;
  const { selected } = canvas;
  // Las salidas se llaman por su número: al borrar una, la siguiente pasa a tener el suyo.
  if ([...selected].some((id) => model.get(id)?.side)) canvas.select([]);
  model.remove(selected, wire ? [wire] : []);
}

async function press(node) {
  try {
    if (node.type === 'inject') await authorized(() => request('POST', `inject/${encodeURIComponent(node.id)}`));
    else {
      const active = node.active === false || node.active === 'false';
      model.update(node.id, { active });
      await authorized(() => request('POST', `debug/${encodeURIComponent(node.id)}/${active ? 'enable' : 'disable'}`));
    }
  } catch (error) {
    // Un debug sin desplegar ya queda como se ha pedido para cuando se despliegue.
    if (error.status === 404 && node.type === 'debug') return;
    toast(error.status === 404 ? 'Ese nodo todavía no está desplegado.' : error.message, { error: true });
  }
}

/** Los botones de `inject` (a la izquierda) y `debug` (a la derecha). */
function decorate(element, node, { w }) {
  if (model.readOnly || (node.type !== 'inject' && node.type !== 'debug')) return;
  const inject = node.type === 'inject';
  // El de una plantilla no se ejecuta: lo hacen las copias de cada instancia.
  if (inject && isTemplate(model.get(node.z))) return;
  const active = node.active !== false && node.active !== 'false';
  const button = s('g', {
    class: `boton${inject || active ? '' : ' inactivo'}`, 'data-button': node.type, transform: `translate(${inject ? -w / 2 - 28 : w / 2 + 6} -11)`,
    onclick: () => press(model.get(node.id)),
  }, s('title', {}, inject ? 'Enviar ahora' : active ? 'Dejar de enseñar sus mensajes' : 'Enseñar sus mensajes'),
  s('rect', { width: 22, height: 22, rx: 4 }), inject ? s('path', { d: 'M8 6l8 5-8 5z' }) : s('circle', { cx: 11, cy: 11, r: 4 }));
  element.append(button);
}

// ---------------------------------------------------------------- Teclado y portapapeles

const writing = (target) => Boolean(target.closest?.('input, textarea, select, dialog'));

function onKey(event) {
  if (writing(event.target)) return;
  const control = event.ctrlKey || event.metaKey;
  const key = event.key.toLowerCase();
  const arrows = { arrowleft: [-1, 0], arrowright: [1, 0], arrowup: [0, -1], arrowdown: [0, 1] };
  if (control && key === 'z') (event.shiftKey ? model.redo() : model.undo());
  else if (control && key === 'y') model.redo();
  else if (control && key === 'a') canvas.selectAll();
  else if (control && event.shiftKey && key === 'g') groups.group();
  else if (control && event.shiftKey && key === 'u') groups.ungroup();
  else if (key === 'delete' || key === 'backspace') deleteSelection();
  else if (key === 'escape') canvas.select([]);
  else if (arrows[key] && event.target === canvas.svg && canvas.selected.size) {
    const [dx, dy] = arrows[key];
    model.move(canvas.selected, dx * GRID, dy * GRID, 'flechas');
  } else return;
  event.preventDefault();
}

function onCopy(event, cut) {
  if (writing(event.target) || ![...canvas.selected].some((id) => !model.get(id)?.side) || String(getSelection())) return;
  event.clipboardData.setData('text/plain', model.export(canvas.selected));
  event.preventDefault();
  if (cut) deleteSelection();
}

function onPaste(event) {
  if (writing(event.target) || !canvas.tab) return;
  const text = event.clipboardData.getData('text/plain').trim();
  if (!text.startsWith('[')) return;
  event.preventDefault();
  try {
    const known = new Set(model.tabs());
    const report = {};
    canvas.select(model.import(JSON.parse(text), canvas.tab, GRID, report));
    const names = (list) => new Intl.ListFormat('es').format(list.map((name) => `«${name}»`));
    if (report.changed.length) toast(`Ya había otro ${names(report.changed)} distinto: no se ha tocado. Lo pegado usa su propio subflujo, con el mismo nombre.`, { actions: [['Entendido', () => {}]] });
    else if (!canvas.selected.size && report.added.length) toast(`En la paleta: ${names(report.added)}.`);
    else if (!canvas.selected.size && report.reused.length) toast(`Ya estaba: ${names(report.reused)}.`);
    const empty = model.tabs().filter((tab) => !known.has(tab) && Array.isArray(tab.env)
      && tab.env.some((variable) => variable?.type === 'cred' && !tab.credentials?.[variable.name]));
    if (empty.length) toast(`Las credenciales no se copian: escribe las de ${empty.map((tab) => `«${tab.label || 'Sin nombre'}»`).join(', ')} en sus variables de entorno.`);
  } catch (error) {
    toast(`No se puede pegar: ${error.message}`, { error: true });
  }
}

// ---------------------------------------------------------------- Arranque

function refresh() {
  renderTabs();
  canvas.render();
  palette?.refresh();
  form?.refresh();
  const count = model.changes();
  $('#cambios').textContent = model.readOnly ? 'Solo lectura' : count === 1 ? '1 cambio sin desplegar' : count ? `${count} cambios sin desplegar` : stopped ? 'Parado' : 'Todo desplegado';
  $('#desplegar').disabled = (!count && !stopped) || deploying;
  $('#deshacer').disabled = !model.undoStack.length;
  $('#rehacer').disabled = !model.redoStack.length;
}

function connect() {
  listen(['debug', 'status/#', 'notification/#'], {
    onState: (connected) => { $('#conexion').hidden = connected; },
    onDenied: async () => { await askLogin(); connect(); },
    onEvent: (topic, data) => {
      if (topic === 'debug') debug.add(data);
      else if (topic.startsWith('status/')) canvas.setStatus(topic.slice(7), data);
      else if (topic === 'notification/runtime-deploy') onDeploy(data.revision);
    },
  });
}

async function main() {
  catalog = new Catalog(await authorized(() => request('GET', 'disenador/nodos')));
  const { user } = await request('GET', 'settings');
  model.readOnly = Boolean(user) && ![user.permissions].flat().includes('*');

  canvas = new Canvas($('#lienzo'), model, catalog, {
    select: () => form?.onSelect(),
    opened: (from, to) => {
      subflows?.opened(from, to);
      // Quien ha abierto otra pestaña pinta lo demás al acabar.
      queueMicrotask(() => { refresh(); debug?.applyFilter(); });
    },
    decorate,
    add: (event, wire) => {
      const { x, y } = canvas.point(event);
      const group = canvas.groupAt(event);
      quickAdd(event, catalog, model, (node) => !(wire?.from && !node.inputs) && !(wire?.to && node.outputs === 0) && !(node.subflow && model.loops(node.subflow, canvas.tab)), (type) => addNode(type, x, y, wire, wire ? null : group));
    },
  });
  groups = new Groups(model, canvas);
  subflows = new Subflows(model, catalog, canvas);
  form = new Form($('#formulario'), model, catalog, canvas, {
    groups,
    subflows,
    removeTab: (tab) => model.remove([tab.id]),
    reveal,
    credentials: (node, shown) => authorized(() => request('GET', `credentials/${encodeURIComponent(node.type)}/${encodeURIComponent(node.id)}?valores=${shown.join()}`)),
  });
  debug = new DebugPanel($('#depuracion'), $('#ver-depuracion'), {
    reveal: (id) => { if (canvas.reveal(id)) refresh(); },
    shown: inOpen,
    label: (id) => (model.get(id) ? catalog.label(model.get(id), model) : null),
  });
  palette = new Palette($('#paleta'), catalog, canvas, {
    add: addInCenter,
    open: (id) => subflows.open(id),
    create: () => subflows.create(),
    drop: (type, event) => {
      const { x, y } = canvas.point(event);
      addNode(type, x, y, canvas.wireAt(event, catalog.create(type, '', null, 0, 0, model)), canvas.groupAt(event));
    },
  });

  model.onChange(() => { refresh(); saveDraft(); });
  $('#desplegar').onclick = () => deploy();
  $('#deshacer').onclick = () => model.undo();
  $('#rehacer').onclick = () => model.redo();
  $('#paneles').hidden = !catalog.get('ui-base');
  $('#paneles').onclick = () => (form.panel ? form.closePanels() : form.openPanels());
  $('#desplegar').hidden = $('#deshacer').hidden = $('#rehacer').hidden = model.readOnly;
  $('#salir').hidden = !token();
  $('#salir').onclick = async () => { await logout().catch(() => {}); location.reload(); };
  for (const button of document.querySelectorAll('[data-zoom]')) button.onclick = () => canvas.zoomBy(Number(button.dataset.zoom));
  addEventListener('keydown', onKey);
  addEventListener('copy', (event) => onCopy(event, false));
  addEventListener('cut', (event) => onCopy(event, true));
  addEventListener('paste', onPaste);

  await load();
  connect();
}

main().catch((error) => toast(`No se ha podido abrir el diseñador: ${error.message}`, { error: true }));
