// El lienzo: dibuja en SVG la pestaña abierta y convierte los gestos del ratón
// en cambios del modelo. Solo repinta los nodos cuyo objeto ha cambiado.

import { s } from './dom.js';

export const GRID = 20;
const SMALLEST = 0.25;
const LARGEST = 3;
/** Lo que hay que mover el puntero para que un clic pase a ser un arrastre. */
const SLACK = 4;
/** Lo que sobresale un grupo de lo que contiene, y lo que ocupa el botón de un `inject` o un `debug`: como en Node-RED. */
const MARGIN = 26;
const BUTTON = 20;
/** Lo que ocupa el icono, a la izquierda del nodo. */
const STRIP = 30;

const measure = document.createElement('canvas').getContext('2d');
const snap = (value) => Math.round(value / GRID) * GRID;

/** El estilo de un grupo. Sin `style` se enseña el nombre; con él, si lo dice, como en Node-RED. */
export function groupStyle({ style }) {
  const of = style && typeof style === 'object' ? style : { label: true };
  const color = (value) => (typeof value === 'string' && CSS.supports('color', value) ? value : undefined);
  return {
    stroke: of.stroke === 'none' ? 'none' : color(of.stroke), strokeOpacity: of['stroke-opacity'], fill: color(of.fill), fillOpacity: of['fill-opacity'],
    label: Boolean(of.label), position: /^[ns][we]?$/.test(of['label-position']) ? of['label-position'] : 'nw', color: color(of.color),
  };
}

/** Rojo, verde y azul de un color CSS, o `null` si es transparente. */
function channels(color) {
  if (!color) return null;
  measure.fillStyle = color;
  return /^#[\da-f]{6}$/i.test(measure.fillStyle) ? [1, 3, 5].map((i) => parseInt(measure.fillStyle.slice(i, i + 2), 16)) : null;
}

function contrast(a, b) {
  const light = (color) => color.map((v) => v / 255).map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4))
    .reduce((sum, v, i) => sum + v * [0.2126, 0.7152, 0.0722][i], 0) + 0.05;
  const [one, other] = [light(a), light(b)];
  return Math.max(one, other) / Math.min(one, other);
}

/** El color del nombre: el del grupo o, si no se lee sobre su fondo en este tema, uno que sí. */
function readable({ color, fill, fillOpacity }, dark) {
  const canvas = channels(dark ? '#18191b' : '#ffffff');
  const alpha = Math.min(1, Math.max(0, Number(fillOpacity ?? 1) || 0));
  const over = channels(fill);
  if (fill && !over) return color || 'var(--texto)';
  const back = over ? over.map((value, i) => value * alpha + canvas[i] * (1 - alpha)) : canvas;
  const own = channels(color);
  if (color && (!own || contrast(own, back) >= 3)) return color;
  const [ink, chalk] = ['#1d1e20', '#ececea'];
  return contrast(channels(ink), back) >= contrast(channels(chalk), back) ? ink : chalk;
}

export class Canvas {
  /**
   * `actions` son las órdenes que el lienzo no resuelve solo: `select()` al
   * cambiar la selección, `opened(antes, ahora)` al abrir otra pestaña o
   * subflujo, `add(evento, cable)` para elegir un nodo nuevo y
   * `decorate(elemento, nodo, medidas)` para añadir algo al dibujo de un nodo.
   */
  constructor(svg, model, catalog, actions) {
    this.svg = svg;
    this.model = model;
    this.catalog = catalog;
    this.actions = actions;
    this.tab = null;
    this.selected = new Set();
    this.wire = null;
    this.failed = new Set();
    this.statuses = new Map();
    this.views = new Map();
    this.drawn = new Map();
    /** Los grupos de la pestaña: de id a `{ group, box, element }`. */
    this.groups = new Map();
    this.over = null;
    this.wires = new Map();
    this.shift = null;
    this.view = { x: 0, y: 0, zoom: 1 };
    measure.font = `13px ${getComputedStyle(svg).fontFamily}`;

    this.world = s('g', {});
    this.groupLayer = s('g', {});
    this.wireLayer = s('g', {});
    this.nodeLayer = s('g', {});
    this.pending = s('path', { class: 'cable pendiente', visibility: 'hidden' });
    this.box = s('rect', { class: 'seleccion', visibility: 'hidden' });
    this.grid = s('pattern', { id: 'cuadricula', width: GRID, height: GRID, patternUnits: 'userSpaceOnUse' },
      s('path', { d: `M${GRID} 0H0V${GRID}`, class: 'linea' }));
    this.world.append(this.groupLayer, this.wireLayer, this.nodeLayer, this.pending, this.box);
    svg.append(s('defs', {}, this.grid), s('rect', { class: 'fondo', width: '100%', height: '100%', fill: 'url(#cuadricula)' }), this.world);

    svg.addEventListener('pointerdown', (event) => this.#down(event));
    svg.addEventListener('dblclick', (event) => this.#double(event));
    svg.addEventListener('wheel', (event) => this.#wheel(event), { passive: false });
    svg.addEventListener('contextmenu', (event) => { if (this.panned) event.preventDefault(); });
    this.dark = matchMedia('(prefers-color-scheme: dark)');
    this.dark.addEventListener('change', () => this.#groups());
    model.fit = (group) => this.extent(group, (node) => this.size(node));
    this.#applyView();
  }

  // ---------------------------------------------------------------- Vista

  /** De la pantalla a las coordenadas del flujo. */
  point(event) {
    const { left, top } = this.svg.getBoundingClientRect();
    return { x: (event.clientX - left) / this.view.zoom + this.view.x, y: (event.clientY - top) / this.view.zoom + this.view.y };
  }

  /** El centro de lo que se ve, ajustado a la cuadrícula. */
  center() {
    const { left, top, width, height } = this.svg.getBoundingClientRect();
    const { x, y } = this.point({ clientX: left + width / 2, clientY: top + height / 2 });
    return { x: snap(x), y: snap(y) };
  }

  contains(event) {
    const { left, top, right, bottom } = this.svg.getBoundingClientRect();
    return event.clientX >= left && event.clientX <= right && event.clientY >= top && event.clientY <= bottom;
  }

  #applyView() {
    const { x, y, zoom } = this.view;
    const transform = `scale(${zoom}) translate(${-x} ${-y})`;
    this.world.setAttribute('transform', transform);
    this.grid.setAttribute('patternTransform', transform);
  }

  zoomBy(factor, event = null) {
    const { left, top, width, height } = this.svg.getBoundingClientRect();
    const at = event ?? { clientX: left + width / 2, clientY: top + height / 2 };
    const before = this.point(at);
    this.view.zoom = Math.min(LARGEST, Math.max(SMALLEST, this.view.zoom * factor));
    const after = this.point(at);
    this.view.x += before.x - after.x;
    this.view.y += before.y - after.y;
    this.#applyView();
  }

  #wheel(event) {
    event.preventDefault();
    if (event.ctrlKey || event.metaKey) {
      this.zoomBy(Math.exp(-event.deltaY * (event.deltaMode ? 0.05 : 0.002)), event);
      return;
    }
    const step = event.deltaMode ? 30 : 1;
    const [dx, dy] = event.shiftKey && !event.deltaX ? [event.deltaY, 0] : [event.deltaX, event.deltaY];
    this.view.x += (dx * step) / this.view.zoom;
    this.view.y += (dy * step) / this.view.zoom;
    this.#applyView();
  }

  /** Abre una pestaña o un subflujo, donde se dejó. */
  open(tab) {
    if (tab === this.tab) return;
    this.actions.opened?.(this.tab, tab);
    if (this.tab) this.views.set(this.tab, this.view);
    this.tab = tab;
    // Encima de un subflujo hay una barra, que taparía lo de más arriba.
    this.view = this.views.get(tab) ?? { x: 0, y: this.model.get(tab)?.type === 'subflow' ? -3 * GRID : 0, zoom: 1 };
    this.#applyView();
    this.select([]);
    this.render();
  }

  /** Abre la pestaña de un nodo, lo selecciona y lo centra si no se ve. */
  reveal(id) {
    const node = this.model.get(id);
    if (!node || typeof node.x !== 'number') return false;
    this.open(node.z);
    this.select([id]);
    const { width, height } = this.svg.getBoundingClientRect();
    const { x, y, zoom } = this.view;
    const box = this.groups.get(id)?.box;
    const at = box ? { x: box.x + box.w / 2, y: box.y + box.h / 2 } : node;
    const visible = at.x > x + 60 && at.x < x + width / zoom - 60 && at.y > y + 30 && at.y < y + height / zoom - 30;
    if (!visible) {
      this.view.x = at.x - width / zoom / 2;
      this.view.y = at.y - height / zoom / 2;
      this.#applyView();
    }
    return true;
  }

  // ---------------------------------------------------------------- Dibujo

  /** Medidas de un nodo; `x` e `y` son su centro, como en Node-RED. */
  size(node) {
    if (node.type === 'junction') return { w: 10, h: 10, outputs: 1, inputs: 1 };
    const outputs = this.catalog.outputs(node, this.model);
    if (node.side) return { w: Math.ceil((measure.measureText(this.catalog.label(node, this.model)).width + STRIP + 14) / GRID) * GRID, h: 30, outputs, inputs: 1 - outputs };
    const text = measure.measureText(this.catalog.label(node, this.model)).width;
    return {
      w: Math.max(100, Math.ceil((text + STRIP + 22) / GRID) * GRID),
      h: Math.max(30, outputs * 15),
      outputs,
      inputs: this.catalog.inputs(node, this.model),
    };
  }

  #offset(id) {
    return this.shift?.ids.has(id) ? this.shift : { x: 0, y: 0 };
  }

  #output({ node, size }, port) {
    const { x, y } = this.#offset(node.id);
    return { x: node.x + x + size.w / 2, y: node.y + y + (port - (size.outputs - 1) / 2) * 13 };
  }

  #input({ node, size }) {
    const { x, y } = this.#offset(node.id);
    return { x: node.x + x - size.w / 2, y: node.y + y };
  }

  static #curve(a, b) {
    const bend = b.x >= a.x ? Math.min(75, Math.max(20, Math.hypot(b.x - a.x, b.y - a.y) / 2)) : 75;
    return `M${a.x} ${a.y}C${a.x + bend} ${a.y} ${b.x - bend} ${b.y} ${b.x} ${b.y}`;
  }

  #node(node) {
    const size = this.size(node);
    const { w, h } = size;
    const known = this.catalog.knows(node, this.model);
    const label = this.catalog.label(node, this.model);
    const title = node.side ? { in: 'Por aquí entran los mensajes de cada instancia', out: 'Lo que llega aquí sale por este puerto de la instancia', status: 'Lo que llega aquí es el estado de la instancia' }[node.side]
      : known ? node.type.startsWith('subflow:') ? 'subflujo' : node.type
        : node.type.startsWith('subflow:') ? 'El subflujo de esta instancia no está en el fichero: se ignora' : `${node.type}: ferrored no tiene este nodo y lo ignora`;
    const element = s('g', { class: `nodo f-${this.catalog.category(node)}${node.d ? ' apagado' : ''}${known ? '' : ' desconocido'}${node.type === 'junction' ? ' union' : ''}` });
    element.append(
      s('title', {}, title),
      s('rect', { class: 'cuerpo', x: -w / 2, y: -h / 2, width: w, height: h, rx: 5 }),
    );
    if (node.type !== 'junction') {
      element.prepend(s('rect', { class: 'marco', x: -w / 2 - 4, y: -h / 2 - 4, width: w + 8, height: h + 8, rx: 8 }));
      element.append(
        s('path', { class: 'franja', d: `M${STRIP - w / 2} ${-h / 2}V${h / 2}H${5 - w / 2}a5 5 0 0 1-5-5V${5 - h / 2}a5 5 0 0 1 5-5z` }),
        s('path', { class: 'dibujo', d: this.catalog.icon(node), transform: `translate(${-w / 2 + 8} -8.5) scale(.85)` }),
        s('text', { class: 'etiqueta', x: STRIP / 2, y: 4 }, label),
        // El nodo que no deja desplegar, además del marco rojo.
        s('g', { class: 'alerta', transform: `translate(${w / 2 - 4} ${-h / 2 - 2})` }, s('circle', { r: 8 }), s('path', { d: 'M0-4V1M0 4h.01' })),
      );
    }
    this.actions.decorate?.(element, node, size);
    if (size.inputs) element.append(s('rect', { class: 'puerto entrada', x: -w / 2 - 5, y: -5, width: 10, height: 10, rx: 3 }));
    for (let port = 0; port < size.outputs; port++) {
      element.append(s('rect', {
        class: 'puerto salida', 'data-port': port, x: w / 2 - 5, y: (port - (size.outputs - 1) / 2) * 13 - 5, width: 10, height: 10, rx: 3,
      }));
    }
    element.dataset.id = node.id;
    return { node, size, element, look: this.#look(node) };
  }

  /** Lo que se ve de un nodo y puede cambiar sin que cambie él. */
  #look(node) {
    const { catalog, model } = this;
    return [catalog.label(node, model), catalog.inputs(node, model), catalog.outputs(node, model), catalog.knows(node, model)].join('/');
  }

  /** Pone el dibujo al día con el modelo. */
  render() {
    const nodes = [...this.model.inTab(this.tab).filter((node) => node.type !== 'group'), ...this.model.endsIn(this.tab)];
    const present = new Set(nodes.map((node) => node.id));
    for (const [id, item] of this.drawn) {
      if (!present.has(id)) { item.element.remove(); this.drawn.delete(id); }
    }
    const dirty = new Set();
    for (const node of nodes) {
      const old = this.drawn.get(node.id);
      // El nombre puede salir de otro nodo (la ruta de su `websocket-listener`)
      // y los puertos, de la plantilla de un subflujo.
      if (old?.node === node && old.look === this.#look(node)) continue;
      const item = this.#node(node);
      if (old) old.element.replaceWith(item.element); else this.nodeLayer.append(item.element);
      this.drawn.set(node.id, item);
      dirty.add(node.id);
      this.#place(item);
      this.#drawStatus(item);
    }

    const wanted = new Set();
    for (const { from, port, to } of this.model.cables(this.tab)) {
      if (!this.drawn.has(from) || !this.drawn.has(to)) continue;
      const key = `${from}/${port}/${to}`;
      wanted.add(key);
      let wire = this.wires.get(key);
      if (!wire) {
        wire = { from, port, to, line: s('path', { class: 'cable' }), hit: s('path', { class: 'zona' }) };
        wire.element = s('g', { 'data-wire': key }, wire.hit, wire.line);
        this.wires.set(key, wire);
        this.wireLayer.append(wire.element);
        this.#route(wire);
      } else if (dirty.has(from) || dirty.has(to)) this.#route(wire);
    }
    for (const [key, wire] of this.wires) {
      if (!wanted.has(key)) { wire.element.remove(); this.wires.delete(key); }
    }
    if (this.wire && !this.wires.has(this.wire)) this.wire = null;
    this.#groups();
    const kept = [...this.selected].filter((id) => present.has(id) || this.groups.has(id));
    if (kept.length !== this.selected.size) this.select(kept); else this.#mark();
  }

  #route(wire) {
    const from = this.drawn.get(wire.from);
    const to = this.drawn.get(wire.to);
    const path = Canvas.#curve(this.#output(from, wire.port), this.#input(to));
    wire.line.setAttribute('d', path);
    wire.hit.setAttribute('d', path);
  }

  #place({ node, element }) {
    const { x, y } = this.#offset(node.id);
    element.setAttribute('transform', `translate(${node.x + x} ${node.y + y})`);
  }

  /**
   * Lo que ocupa un grupo: lo que contiene, también los grupos de dentro, y su
   * nombre. Uno vacío, de otro fichero, se ve igual: si no, no se podría borrar.
   */
  extent(group, sizeOf) {
    let [x1, y1, x2, y2] = [Infinity, Infinity, -Infinity, -Infinity];
    for (const id of this.model.inside(group.id)) {
      const node = this.model.get(id);
      let inner;
      if (node.type === 'group') inner = this.extent(node, sizeOf);
      else {
        const { w, h } = sizeOf(node);
        const offset = this.#offset(id);
        const [left, right] = [node.type === 'inject' ? BUTTON : 0, node.type === 'debug' ? BUTTON : 0];
        inner = { x: node.x + offset.x - w / 2 - left, y: node.y + offset.y - h / 2, w: w + left + right, h };
      }
      if (!inner) continue;
      [x1, y1] = [Math.min(x1, inner.x), Math.min(y1, inner.y)];
      [x2, y2] = [Math.max(x2, inner.x + inner.w), Math.max(y2, inner.y + inner.h)];
    }
    if (x1 === Infinity) {
      const offset = this.#offset(group.id);
      return typeof group.x === 'number' ? { x: group.x + offset.x, y: group.y + offset.y, w: 40, h: 40 } : null;
    }
    const style = groupStyle(group);
    const named = style.label && group.name;
    const text = named ? Math.ceil(measure.measureText(group.name).width) + 12 : 0;
    return {
      x: x1 - MARGIN, y: y1 - MARGIN,
      w: Math.max(text, x2 - x1 + 2 * MARGIN), h: y2 - y1 + 2 * MARGIN + (named && style.position[0] === 's' ? 8 : 0),
    };
  }

  #group(group, box) {
    const { x, y, w, h } = box;
    const style = groupStyle(group);
    const element = s('g', { class: 'grupo', 'data-group': group.id, 'aria-label': group.name ? `Grupo «${group.name}»` : 'Grupo sin nombre' },
      s('rect', { class: 'marco', x: x - 4, y: y - 4, width: w + 8, height: h + 8, rx: 8 }),
      s('rect', { class: 'cuerpo', x, y, width: w, height: h, rx: 5 }));
    // Solo valores CSS sueltos: un color de otro fichero no puede traer nada más.
    const body = element.lastElementChild.style;
    if (style.stroke) body.stroke = style.stroke;
    if (style.strokeOpacity !== undefined) body.strokeOpacity = style.strokeOpacity;
    if (style.fill) {
      body.fill = style.fill;
      body.fillOpacity = style.fillOpacity ?? 1;
    }
    if (style.label && group.name) {
      const [side, end] = [style.position[0], style.position[1] ?? ''];
      const label = s('text', {
        x: end === 'w' ? x + 8 : end === 'e' ? x + w - 8 : x + w / 2, y: side === 's' ? y + h - 8 : y + 17,
        'text-anchor': { w: 'start', e: 'end' }[end] ?? 'middle',
      }, group.name);
      label.style.fill = readable(style, this.dark.matches);
      element.append(label);
    }
    return element;
  }

  /** Dibuja los grupos, los de fuera debajo de los de dentro. */
  #groups() {
    const groups = this.model.nodes.filter((node) => node.type === 'group' && node.z === this.tab)
      .map((group) => ({ group, depth: this.model.depth(group.id) })).sort((a, b) => a.depth - b.depth);
    const old = new Map(this.groups);
    this.groups.clear();
    for (const { group } of groups) {
      const box = this.extent(group, (node) => this.drawn.get(node.id)?.size ?? this.size(node));
      if (!box) continue;
      // Lo que no cambia conserva su elemento.
      const key = JSON.stringify([group.name, group.style, box, this.dark.matches]);
      const kept = old.get(group.id);
      this.groups.set(group.id, { group, box, key, element: kept?.key === key ? kept.element : this.#group(group, box) });
    }
    const elements = [...this.groups.values()].map(({ element }) => element);
    if (elements.length !== this.groupLayer.children.length || elements.some((element, i) => element !== this.groupLayer.children[i])) {
      this.groupLayer.replaceChildren(...elements);
    }
    this.#markGroups();
  }

  #markGroups() {
    for (const [id, { element }] of this.groups) {
      element.classList.toggle('elegido', this.selected.has(id));
      element.classList.toggle('destino', id === this.over);
    }
  }

  #mark() {
    for (const [id, { element }] of this.drawn) {
      element.classList.toggle('elegido', this.selected.has(id));
      element.classList.toggle('fallo', this.failed.has(id));
    }
    for (const [key, { element }] of this.wires) element.classList.toggle('elegido', key === this.wire);
    this.#markGroups();
  }

  /** Marca el nodo que ha impedido desplegar, también dentro de su subflujo. Sin ids, ninguno. */
  fail(...ids) {
    this.failed = new Set(ids);
    this.#mark();
  }

  select(ids) {
    this.selected = new Set(ids);
    this.wire = null;
    this.#mark();
    this.actions.select();
  }

  /** Todo lo de la pestaña; de un grupo, solo el grupo, que ya lleva lo de dentro. */
  selectAll() {
    this.select(this.model.outermost([...this.drawn.keys(), ...this.groups.keys()]));
  }

  /** El estado (`{fill, shape, text}`) que se ve bajo un nodo; vacío, ninguno. */
  setStatus(id, status) {
    if (status && Object.keys(status).length) this.statuses.set(id, status); else this.statuses.delete(id);
    const item = this.drawn.get(id);
    if (item) this.#drawStatus(item);
  }

  #drawStatus({ node, size, element }) {
    element.querySelector('.estado')?.remove();
    const status = this.statuses.get(node.id);
    if (!status || (!status.text && !status.fill)) return;
    const colour = { red: 'rojo', green: 'verde', yellow: 'amarillo', blue: 'azul', grey: 'gris', gray: 'gris' }[status.fill];
    const text = String(status.text ?? '');
    element.append(s('g', { class: 'estado', transform: `translate(${-size.w / 2 + 6} ${size.h / 2 + 11})` },
      colour ? s('rect', { class: `${colour}${status.shape === 'ring' ? ' anillo' : ''}`, x: -3, y: -4, width: 8, height: 8, rx: 2 }) : null,
      s('text', { x: colour ? 10 : -3, y: 4 }, text.length > 40 ? `${text.slice(0, 40)}…` : text)));
  }

  // ---------------------------------------------------------------- Gestos

  /** Sigue el puntero hasta que se suelta. `end(evento, cancelado)`. */
  #track(event, move, end) {
    const controller = new AbortController();
    const options = { signal: controller.signal };
    const finish = (last, cancelled) => { controller.abort(); end(last, cancelled); };
    addEventListener('pointermove', (next) => { if (next.pointerId === event.pointerId) move(next); }, options);
    addEventListener('pointerup', (next) => { if (next.pointerId === event.pointerId) finish(next, false); }, options);
    addEventListener('pointercancel', (next) => { if (next.pointerId === event.pointerId) finish(next, true); }, options);
    addEventListener('keydown', (key) => {
      if (key.key === 'Escape') { key.stopPropagation(); finish(event, true); }
    }, { ...options, capture: true });
  }

  #down(event) {
    this.svg.focus();
    this.panned = false;
    if (event.button === 1 || event.button === 2 || (event.pointerType === 'touch' && !event.target.closest('.nodo') && !this.selected.has(event.target.closest('.grupo')?.dataset.group))) {
      this.#pan(event);
      return;
    }
    if (event.button !== 0) return;
    if (event.target.closest('[data-button]')) return;
    const id = event.target.closest('.nodo')?.dataset.id ?? event.target.closest('.grupo')?.dataset.group;
    const port = event.target.closest('.puerto');
    if (port && !this.model.readOnly) this.#connect(event, id, port);
    else if (id) this.#drag(event, id);
    else if (event.target.closest('[data-wire]')) this.#pickWire(event.target.closest('[data-wire]').dataset.wire);
    else this.#boxSelect(event);
  }

  #pickWire(key) {
    this.select([]);
    this.wire = key;
    this.#mark();
  }

  #pan(event) {
    const start = { ...this.view };
    this.#track(event, (next) => {
      const dx = next.clientX - event.clientX;
      const dy = next.clientY - event.clientY;
      if (Math.hypot(dx, dy) > SLACK) this.panned = true;
      this.view.x = start.x - dx / start.zoom;
      this.view.y = start.y - dy / start.zoom;
      this.#applyView();
    }, () => {
      // Con el dedo, tocar un grupo lo elige: hasta entonces, arrastrar mueve el lienzo.
      const group = event.pointerType === 'touch' && event.target.closest('.grupo')?.dataset.group;
      if (!this.panned) this.select(group ? [group] : []);
    });
  }

  #boxSelect(event) {
    const start = this.point(event);
    const before = event.shiftKey ? [...this.selected] : [];
    let box = null;
    this.#track(event, (next) => {
      const now = this.point(next);
      if (!box && Math.hypot(next.clientX - event.clientX, next.clientY - event.clientY) < SLACK) return;
      box = { x: Math.min(start.x, now.x), y: Math.min(start.y, now.y), width: Math.abs(now.x - start.x), height: Math.abs(now.y - start.y) };
      for (const [key, value] of Object.entries(box)) this.box.setAttribute(key, value);
      this.box.setAttribute('visibility', 'visible');
    }, (_, cancelled) => {
      this.box.setAttribute('visibility', 'hidden');
      if (cancelled) return;
      const inside = box ? [...this.drawn.values()].filter(({ node, size }) =>
        Math.abs(node.x - box.x - box.width / 2) < (size.w + box.width) / 2
        && Math.abs(node.y - box.y - box.height / 2) < (size.h + box.height) / 2).map(({ node }) => node.id) : [];
      // Un grupo que cabe entero en el recuadro se elige él, no lo de dentro.
      const groups = box ? [...this.groups].filter(([, { box: at }]) => at.x >= box.x && at.y >= box.y
        && at.x + at.w <= box.x + box.width && at.y + at.h <= box.y + box.height).map(([id]) => id) : [];
      this.select(this.model.outermost([...before, ...groups, ...inside]));
    });
  }

  #drag(event, id) {
    const wasSelected = this.selected.has(id);
    if (event.shiftKey) this.select(wasSelected ? [...this.selected].filter((other) => other !== id) : [...this.selected, id]);
    else if (!wasSelected) this.select([id]);
    if (this.model.readOnly || !this.selected.has(id)) return;
    const start = this.point(event);
    // Un grupo se agarra por la esquina de lo que contiene.
    const origin = this.model.get(id);
    const anchor = origin.type === 'group' ? { x: 0, y: 0 } : origin;
    const moving = this.model.expand(this.selected);
    // Lo que no está en ningún grupo se mete en el que se suelta.
    const loose = [...this.selected].every((other) => this.model.parentOf(other) === undefined && !this.model.get(other).side);
    let over = null;
    const cover = (group) => { this.over = group; };
    this.#track(event, (next) => {
      if (!this.shift && Math.hypot(next.clientX - event.clientX, next.clientY - event.clientY) < SLACK) return;
      const now = this.point(next);
      // El nodo que se agarra queda en la cuadrícula; los demás van con él.
      this.shift = { ids: moving, x: snap(anchor.x + now.x - start.x) - anchor.x, y: snap(anchor.y + now.y - start.y) - anchor.y };
      cover(loose ? this.groupAt(next, moving) : null);
      this.#shifted(moving);
      over = this.selected.size === 1 && origin.type !== 'group' ? this.wireAt(next, origin) : null;
      this.#highlight(over);
    }, (_, cancelled) => {
      const { shift, over: group } = this;
      this.shift = null;
      cover(null);
      this.#highlight(null);
      if (!shift) {
        // Un clic en uno de varios elegidos lo deja solo a él.
        if (!event.shiftKey && this.selected.size > 1) this.select([id]);
        return;
      }
      if (cancelled || (!over && !shift.x && !shift.y)) { this.#shifted(moving); return; }
      const ids = [...this.selected];
      this.model.together(() => {
        if (over) this.model.splice({ ...origin, x: origin.x + shift.x, y: origin.y + shift.y }, over);
        else this.model.move(ids, shift.x, shift.y);
        if (group) this.model.addToGroup(group, ids);
      });
    });
  }

  #shifted(ids) {
    for (const id of ids) if (this.drawn.has(id)) this.#place(this.drawn.get(id));
    for (const wire of this.wires.values()) if (ids.has(wire.from) || ids.has(wire.to)) this.#route(wire);
    this.#groups();
  }

  /** El grupo de más adentro que hay bajo el puntero, sin contar los que se arrastran. */
  groupAt(event, moving = new Set()) {
    return document.elementsFromPoint(event.clientX, event.clientY).map((el) => el.closest('.grupo')?.dataset.group)
      .find((id) => id && !moving.has(id)) ?? null;
  }

  /** El cable bajo el puntero en el que cabe `node`: con entrada, salida y sin cablear. */
  wireAt(event, node) {
    if (!this.catalog.inputs(node, this.model) || !this.catalog.outputs(node, this.model)) return null;
    if (this.model.isWired(node)) return null;
    const element = document.elementsFromPoint(event.clientX, event.clientY).map((el) => el.closest('[data-wire]')).find(Boolean);
    return this.wires.get(element?.dataset.wire) ?? null;
  }

  #highlight(wire) {
    for (const other of this.wires.values()) other.element.classList.toggle('destino', other === wire);
  }

  /** Dónde caería un nodo que llega de la paleta: en un cable, en un grupo. */
  highlightAt(event, node) {
    this.#highlight(event ? this.wireAt(event, node) : null);
    this.over = event ? this.groupAt(event) : null;
    this.#markGroups();
  }

  /** Tirar de un puerto: hasta otro nodo, conecta; al vacío, ofrece un nodo nuevo. */
  #connect(event, id, port) {
    const item = this.drawn.get(id);
    const forward = port.classList.contains('salida');
    const number = Number(port.dataset.port ?? 0);
    const start = forward ? this.#output(item, number) : this.#input(item);
    let moved = false;
    this.pending.setAttribute('visibility', 'visible');
    this.pending.setAttribute('d', '');
    const target = (next) => {
      const element = document.elementFromPoint(next.clientX, next.clientY);
      const other = this.drawn.get(element?.closest?.('.nodo')?.dataset.id);
      if (!other || other === item) return null;
      if (forward) return other.size.inputs ? { from: id, port: number, to: other.node.id } : null;
      if (!other.size.outputs) return null;
      return { from: other.node.id, port: Number(element.closest('.salida')?.dataset.port ?? 0), to: id };
    };
    this.#track(event, (next) => {
      moved ||= Math.hypot(next.clientX - event.clientX, next.clientY - event.clientY) > SLACK;
      const now = this.point(next);
      this.pending.setAttribute('d', forward ? Canvas.#curve(start, now) : Canvas.#curve(now, start));
      this.pending.classList.toggle('vale', target(next) !== null);
    }, (last, cancelled) => {
      this.pending.setAttribute('visibility', 'hidden');
      if (cancelled) return;
      const wire = target(last);
      if (wire) this.model.connect(wire.from, wire.port, wire.to);
      else if (!moved) this.select([id]);
      else if (this.contains(last) && !document.elementFromPoint(last.clientX, last.clientY)?.closest('.nodo')) {
        this.actions.add(last, forward ? { from: id, port: number } : { to: id });
      }
    });
  }

  #double(event) {
    if (event.target.closest('.nodo') || this.model.readOnly) return;
    this.actions.add(event, null);
  }
}
