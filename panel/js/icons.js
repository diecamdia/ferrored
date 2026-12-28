// Unos pocos iconos propios, con los nombres que tienen en Material Design
// Icons, que son los que usa Dashboard 2. Los demás no se pintan.

import { s } from './dom.js';

/** Trazos en una caja de 24 × 24. */
const PATHS = {
  alert: 'M12 4 2.5 20h19zM12 10v5M12 17.5v.5',
  'arrow-down': 'M12 4v16M5 13l7 7 7-7',
  'arrow-left': 'M20 12H4M11 5l-7 7 7 7',
  'arrow-right': 'M4 12h16M13 5l7 7-7 7',
  'arrow-up': 'M12 20V4M5 11l7-7 7 7',
  bell: 'M6 17V11a6 6 0 0 1 12 0v6l2 2H4zM10 21.5h4',
  check: 'M4 12.5 9.5 18 20 6.5',
  close: 'M5 5l14 14M19 5 5 19',
  fire: 'M12 3c1 4 6 6 6 11a6 6 0 0 1-12 0c0-2 1-3.500 2-4.500 0 2 1 3 2 3 1-3 0-6 2-9.500z',
  home: 'M3 11.500 12 4l9 7.500M6 10v10h12V10',
  lightbulb: 'M9 17h6M10 20.500h4M9 17c0-2.500-3-4-3-7.500a6 6 0 0 1 12 0c0 3.500-3 5-3 7.500z',
  lock: 'M5 11h14v10H5zM8 11V8a4 4 0 0 1 8 0v3',
  minus: 'M5 12h14',
  pause: 'M8 5v14M16 5v14',
  play: 'M7 4.500v15l12-7.500z',
  plus: 'M5 12h14M12 5v14',
  power: 'M12 3v9M7 6.300a8 8 0 1 0 10 0',
  refresh: 'M19.500 9A8 8 0 1 0 20 13M20 4v5h-5',
  stop: 'M6 6h12v12H6z',
  thermometer: 'M10 14V5a2 2 0 0 1 4 0v9a4 4 0 1 1-4 0zM12 9v8',
  water: 'M12 3c4 5 6.500 8 6.500 11.500a6.500 6.500 0 0 1-13 0C5.500 11 8 8 12 3z',
};

/** El icono, o `null` si no lo hay. */
export function icon(name) {
  const path = Object.hasOwn(PATHS, name?.replace(/^mdi-/, '')) && PATHS[name.replace(/^mdi-/, '')];
  if (!path) return null;
  return s('svg', { class: 'icono', viewBox: '0 0 24 24', 'aria-hidden': 'true' }, s('path', { d: path }));
}
