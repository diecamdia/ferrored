// Los colores y tamaños que vienen en el flujo.

import { h } from './dom.js';

/** Pone un estilo si el valor es válido; si no, lo deja como estaba. */
export function style(element, property, value) {
  if (!value || !CSS.supports(property.startsWith('--') ? 'color' : property, value)) return false;
  element.style.setProperty(property, value);
  return true;
}

/** Un color CSS como [r, g, b], o `null` si no lo es. */
function rgb(color) {
  if (!CSS.supports('color', color)) return null;
  const probe = h('span', { hidden: true });
  probe.style.color = color;
  document.body.append(probe);
  const parts = getComputedStyle(probe).color.match(/[\d.]+/g)?.map(Number);
  probe.remove();
  return parts?.slice(0, 3) ?? null;
}

/** El texto que mejor se lee sobre un color: casi negro o blanco. */
export function textOn(color) {
  const parts = rgb(color);
  if (!parts) return '#1d1e20';
  const [r, g, b] = parts.map((c) => (c / 255 <= 0.04045 ? c / 255 / 12.92 : ((c / 255 + 0.055) / 1.055) ** 2.4));
  const light = 0.2126 * r + 0.7152 * g + 0.0722 * b;
  return (light + 0.05) / 0.063 > 1.05 / (light + 0.05) ? '#1d1e20' : '#ffffff';
}

/** El color con esa opacidad. */
export function translucent(color, alpha) {
  const [r, g, b] = rgb(color) ?? [128, 128, 128];
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}
