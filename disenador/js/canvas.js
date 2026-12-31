// El lienzo: dibuja en SVG la pestaña abierta y convierte los gestos del ratón
// en cambios del modelo. Solo repinta los nodos cuyo objeto ha cambiado.

import { s } from './dom.js';

export const GRID = 20;
const SMALLEST = 0.25;
const LARGEST = 3;
/** Lo que hay que mover el puntero para que un clic pase a ser un arrastre. */
const SLACK = 4;
/** Lo que ocupa el icono, a la izquierda del nodo. */
const STRIP = 30;

const measure = document.createElement('canvas').getContext('2d');
const snap = (value) => Math.round(value / GRID) * GRID;

export class Canvas {
  /**
   * `actions` son las órdenes que el lienzo no resuelve solo: `select()` al
   * cambiar la selección, `add(evento, cable)` para elegir un nodo nuevo y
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
    this.failed = null;
    this.statuses = new Map();
    this.views = new Map();
    this.drawn = new Map();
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

  /** Abre una pestaña, donde se dejó. */
  open(tab) {
    if (tab === this.tab) return;
    if (this.tab) this.views.set(this.tab, this.view);
    this.tab = tab;
    this.view = this.views.get(tab) ?? { x: 0, y: 0, zoom: 1 };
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
    const visible = node.x > x + 60 && node.x < x + width / zoom - 60 && node.y > y + 30 && node.y < y + height / zoom - 30;
    if (!visible) {
      this.view.x = node.x - width / zoom / 2;
      this.view.y = node.y - height / zoom / 2;
      this.#applyView();
    }
    return true;
  }

  // ---------------------------------------------------------------- Dibujo

  /** Medidas de un nodo; `x` e `y` son su centro, como en Node-RED. */
  size(node) {
    if (node.type === 'junction') return { w: 10, h: 10, outputs: 1, inputs: 1 };
    const outputs = this.catalog.outputs(node, this.model);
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
    const known = this.catalog.runs(node) || node.type.startsWith('subflow:');
    const label = this.catalog.label(node, this.model);
    const element = s('g', { class: `nodo f-${this.catalog.category(node)}${node.d ? ' apagado' : ''}${known ? '' : ' desconocido'}${node.type === 'junction' ? ' union' : ''}` });
    element.append(
      s('title', {}, known ? node.type : `${node.type}: ferrored no tiene este nodo y lo ignora`),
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
    return { node, size, element, label };
  }

  /** Pone el dibujo al día con el modelo. */
  render() {
    const nodes = this.model.inTab(this.tab).filter((node) => node.type !== 'group');
    const present = new Set(nodes.map((node) => node.id));
    for (const [id, item] of this.drawn) {
      if (!present.has(id)) { item.element.remove(); this.drawn.delete(id); }
    }
    const dirty = new Set();
    for (const node of nodes) {
      const old = this.drawn.get(node.id);
      // El nombre puede salir de otro nodo: la ruta de su `websocket-listener`.
      if (old?.node === node && old.label === this.catalog.label(node, this.model)) continue;
      const item = this.#node(node);
      if (old) old.element.replaceWith(item.element); else this.nodeLayer.append(item.element);
      this.drawn.set(node.id, item);
      dirty.add(node.id);
      this.#place(item);
      this.#drawStatus(item);
    }

    const wanted = new Set();
    for (const node of nodes) {
      (node.wires ?? []).forEach((targets, port) => {
        for (const to of targets) {
          if (!this.drawn.has(to)) continue;
          const key = `${node.id}/${port}/${to}`;
          wanted.add(key);
          let wire = this.wires.get(key);
          if (!wire) {
            wire = { from: node.id, port, to, line: s('path', { class: 'cable' }), hit: s('path', { class: 'zona' }) };
            wire.element = s('g', { 'data-wire': key }, wire.hit, wire.line);
            this.wires.set(key, wire);
            this.wireLayer.append(wire.element);
            this.#route(wire);
          } else if (dirty.has(node.id) || dirty.has(to)) this.#route(wire);
        }
      });
    }
    for (const [key, wire] of this.wires) {
      if (!wanted.has(key)) { wire.element.remove(); this.wires.delete(key); }
    }
    if (this.wire && !this.wires.has(this.wire)) this.wire = null;
    const kept = [...this.selected].filter((id) => present.has(id));
    if (kept.length !== this.selected.size) this.select(kept); else this.#mark();
    this.#groups();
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

  /** Los grupos se ven, con el tamaño de lo que contienen, pero aún no se editan. */
  #groups() {
    const groups = this.model.nodes.filter((node) => node.type === 'group' && node.z === this.tab);
    this.groupLayer.replaceChildren(...groups.map((group) => {
      const inside = (group.nodes ?? []).map((id) => this.drawn.get(id)).filter(Boolean);
      if (!inside.length) return null;
      const spread = (pick) => inside.map(({ node, size }) => pick(node, size, this.#offset(node.id)));
      const x1 = Math.min(...spread((n, z, o) => n.x + o.x - z.w / 2)) - 25;
      const x2 = Math.max(...spread((n, z, o) => n.x + o.x + z.w / 2)) + 25;
      const y1 = Math.min(...spread((n, z, o) => n.y + o.y - z.h / 2)) - (group.name ? 36 : 25);
      const y2 = Math.max(...spread((n, z, o) => n.y + o.y + z.h / 2)) + 25;
      return s('g', { class: 'grupo' },
        s('rect', { x: x1, y: y1, width: x2 - x1, height: y2 - y1, rx: 5 }),
        group.name ? s('text', { x: x1 + 10, y: y1 + 18 }, group.name) : null);
    }).filter(Boolean));
  }

  #mark() {
    for (const [id, { element }] of this.drawn) {
      element.classList.toggle('elegido', this.selected.has(id));
      element.classList.toggle('fallo', id === this.failed);
    }
    for (const [key, { element }] of this.wires) element.classList.toggle('elegido', key === this.wire);
  }

  /** Marca el nodo que ha impedido desplegar (`null`, ninguno). */
  fail(id) {
    this.failed = id;
    this.#mark();
  }

  select(ids) {
    this.selected = new Set(ids);
    this.wire = null;
    this.#mark();
    this.actions.select();
  }

  selectAll() {
    this.select([...this.drawn.keys()]);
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
    if (event.button === 1 || event.button === 2 || (event.pointerType === 'touch' && !event.target.closest('.nodo'))) {
      this.#pan(event);
      return;
    }
    if (event.button !== 0) return;
    if (event.target.closest('[data-button]')) return;
    const id = event.target.closest('.nodo')?.dataset.id;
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
    }, () => { if (!this.panned) this.select([]); });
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
      this.select([...before, ...inside]);
    });
  }

  #drag(event, id) {
    const wasSelected = this.selected.has(id);
    if (event.shiftKey) this.select(wasSelected ? [...this.selected].filter((other) => other !== id) : [...this.selected, id]);
    else if (!wasSelected) this.select([id]);
    if (this.model.readOnly || !this.selected.has(id)) return;
    const start = this.point(event);
    const origin = this.model.get(id);
    let over = null;
    this.#track(event, (next) => {
      if (!this.shift && Math.hypot(next.clientX - event.clientX, next.clientY - event.clientY) < SLACK) return;
      const now = this.point(next);
      // El nodo que se agarra queda en la cuadrícula; los demás van con él.
      this.shift = { ids: this.selected, x: snap(origin.x + now.x - start.x) - origin.x, y: snap(origin.y + now.y - start.y) - origin.y };
      this.#shifted(this.selected);
      over = this.selected.size === 1 ? this.wireAt(next, origin) : null;
      this.#highlight(over);
    }, (_, cancelled) => {
      const { shift } = this;
      this.shift = null;
      this.#highlight(null);
      if (!shift) {
        // Un clic en uno de varios elegidos lo deja solo a él.
        if (!event.shiftKey && this.selected.size > 1) this.select([id]);
        return;
      }
      if (cancelled) this.#shifted(this.selected);
      else if (over) this.model.splice({ ...origin, x: origin.x + shift.x, y: origin.y + shift.y }, over);
      else if (shift.x || shift.y) this.model.move(shift.ids, shift.x, shift.y);
      else this.#shifted(this.selected);
    });
  }

  #shifted(ids) {
    for (const id of ids) if (this.drawn.has(id)) this.#place(this.drawn.get(id));
    for (const wire of this.wires.values()) if (ids.has(wire.from) || ids.has(wire.to)) this.#route(wire);
    this.#groups();
  }

  /** El cable bajo el puntero en el que cabe `node`: con entrada, salida y sin cablear. */
  wireAt(event, node) {
    if (!this.catalog.inputs(node, this.model) || !this.catalog.outputs(node, this.model)) return null;
    if (node.wires?.some((port) => port.length)) return null;
    if (this.model.nodes.some((other) => other.wires?.some((port) => port.includes(node.id)))) return null;
    const element = document.elementsFromPoint(event.clientX, event.clientY).map((el) => el.closest('[data-wire]')).find(Boolean);
    return this.wires.get(element?.dataset.wire) ?? null;
  }

  #highlight(wire) {
    for (const other of this.wires.values()) other.element.classList.toggle('destino', other === wire);
  }

  highlightAt(event, node) {
    this.#highlight(event ? this.wireAt(event, node) : null);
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
