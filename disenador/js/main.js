// Arranque del diseñador: junta el modelo, el lienzo, la paleta y el
// formulario, y se ocupa de lo que es de todos (desplegar, el borrador, las
// pestañas, el teclado y el portapapeles).

import { ApiError, listen, login, logout, request, token } from './api.js';
import { Canvas, GRID } from './canvas.js';
import { Catalog } from './catalog.js';
import { ask, h, toast } from './dom.js';
import { Form } from './form.js';
import { Model, newId } from './model.js';
import { Palette, quickAdd } from './palette.js';

const DRAFT = 'ferrored-borrador';
const $ = (selector) => document.querySelector(selector);

const model = new Model();
let catalog;
let canvas;
let form;
/** Mientras desplegamos, para no avisar de nuestro despliegue como ajeno. */
let deploying = false;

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
  model.load(flows, rev, nodes);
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
    canvas.fail(null);
    model.markDeployed(nodes, rev);
    toast('Desplegado.');
  } catch (error) {
    if (error.status === 409) conflict();
    else {
      if (error.node) { canvas.fail(error.node); canvas.reveal(error.node); }
      toast(`No se ha desplegado: ${error.message}`, { error: true });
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
  if (model.changes()) toast('Otra persona ha desplegado cambios.', { actions: [['Ver opciones', conflict]] });
  else load({ draft: null });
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
  refresh();
}

function renderTabs() {
  const tabs = model.tabs();
  if (!tabs.some((tab) => tab.id === canvas.tab)) canvas.open(tabs[0]?.id ?? null);
  const list = h('div', { role: 'tablist' }, tabs.map((tab) => h('button', {
    type: 'button', role: 'tab', ariaSelected: String(tab.id === canvas.tab), className: tab.disabled ? 'apagada' : '',
    onclick: () => { openTab(tab.id); canvas.select([]); },
  }, tab.label || 'Sin nombre')));
  const add = model.readOnly ? null : h('button', { type: 'button', title: 'Pestaña nueva', ariaLabel: 'Pestaña nueva', onclick: addTab }, '+');
  $('#pestanas').replaceChildren(...[list, add].filter(Boolean));
}

// ---------------------------------------------------------------- Nodos

function addNode(type, x, y, wire = null) {
  if (!canvas.tab || model.readOnly) return;
  const node = catalog.create(type, newId(), canvas.tab, Math.round(x / GRID) * GRID, Math.round(y / GRID) * GRID);
  if (wire?.to && wire.from) model.splice(node, wire);
  else {
    if (wire?.to) node.wires[0] = [wire.to];
    model.add([node]);
    // Se deshace a la vez que el nodo: los dos pasos cuentan como uno.
    if (wire?.from) { model.connect(wire.from, wire.port, node.id); model.undoStack.pop(); }
  }
  canvas.select([node.id]);
}

/** Pone un nodo en el centro, bajando si el sitio ya está ocupado. */
function addInCenter(type) {
  const { x, y: start } = canvas.center();
  let y = start;
  while (model.inTab(canvas.tab).some((node) => Math.abs(node.x - x) < 80 && Math.abs(node.y - y) < 40)) y += 40;
  addNode(type, x, y);
}

function deleteSelection() {
  const wire = canvas.wires.get(canvas.wire);
  if (canvas.selected.size || wire) model.remove(canvas.selected, wire ? [wire] : []);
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
  else if (key === 'delete' || key === 'backspace') deleteSelection();
  else if (key === 'escape') canvas.select([]);
  else if (arrows[key] && event.target === canvas.svg && canvas.selected.size) {
    const [dx, dy] = arrows[key];
    model.move(canvas.selected, dx * GRID, dy * GRID, 'flechas');
  } else return;
  event.preventDefault();
}

function onCopy(event, cut) {
  if (writing(event.target) || !canvas.selected.size || String(getSelection())) return;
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
    canvas.select(model.import(JSON.parse(text), canvas.tab, GRID));
  } catch (error) {
    toast(`No se puede pegar: ${error.message}`, { error: true });
  }
}

// ---------------------------------------------------------------- Arranque

function refresh() {
  renderTabs();
  canvas.render();
  form?.refresh();
  const count = model.changes();
  $('#cambios').textContent = model.readOnly ? 'Solo lectura' : count === 1 ? '1 cambio sin desplegar' : count ? `${count} cambios sin desplegar` : 'Todo desplegado';
  $('#desplegar').disabled = !count || deploying;
  $('#deshacer').disabled = !model.undoStack.length;
  $('#rehacer').disabled = !model.redoStack.length;
}

function connect() {
  listen(['notification/#'], {
    onState: (connected) => { $('#conexion').hidden = connected; },
    onDenied: async () => { await askLogin(); connect(); },
    onEvent: (topic, data) => {
      if (topic === 'notification/runtime-deploy') onDeploy(data.revision);
    },
  });
}

async function main() {
  catalog = new Catalog(await authorized(() => request('GET', 'disenador/nodos')));
  const { user } = await request('GET', 'settings');
  model.readOnly = Boolean(user) && ![user.permissions].flat().includes('*');

  canvas = new Canvas($('#lienzo'), model, catalog, {
    select: () => form?.refresh(),
    add: (event, wire) => {
      const { x, y } = canvas.point(event);
      quickAdd(event, catalog, (node) => !(wire?.from && !node.inputs) && !(wire?.to && node.outputs === 0), (type) => addNode(type, x, y, wire));
    },
  });
  form = new Form($('#formulario'), model, catalog, canvas, { removeTab: (tab) => model.remove([tab.id]) });
  new Palette($('#paleta'), catalog, canvas, {
    add: addInCenter,
    drop: (type, event) => {
      const { x, y } = canvas.point(event);
      addNode(type, x, y, canvas.wireAt(event, catalog.create(type, '', null, 0, 0)));
    },
  });

  model.onChange(() => { refresh(); saveDraft(); });
  $('#desplegar').onclick = () => deploy();
  $('#deshacer').onclick = () => model.undo();
  $('#rehacer').onclick = () => model.redo();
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
