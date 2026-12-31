// Las variables de entorno de una pestaña (`env` del nodo `tab`), en el formato
// de Node-RED: `[{name, value, type}]`. El valor de una credencial no va ahí,
// sino en `credentials`, y ferrored no lo devuelve: solo dice si hay uno.

import { h } from './dom.js';

/** Los que lee ferrored. */
const TYPES = [
  'str', 'num', 'bool', 'json', { type: 'bin', label: 'buffer' }, { type: 'env', label: 'otra variable' },
  { type: 'cred', label: 'credencial', value: '' },
];
const VALUE = { name: 'value', typeName: 'type', types: TYPES, label: 'Valor', open: true };

const isCredential = (variable) => variable?.type === 'cred';

/** Qué le pasa al nombre de la variable `i`, o `''`. */
export function nameProblem(list, i) {
  const { name } = list[i];
  if (!name) return 'Falta el nombre.';
  if (name !== name.trim()) return 'Sobra un espacio al principio o al final.';
  if (list.some((other, j) => j !== i && other.name === name)) return 'Hay otra variable con este nombre.';
  if (/^NR_FLOW_(NAME|ID)$/.test(name)) return 'Es de serie: siempre vale el nombre o el id de la pestaña, no lo que pongas aquí.';
  return name.startsWith('NR_') ? 'Los nombres que empiezan por NR_ los reserva Node-RED.' : '';
}

/** Qué le pasa al valor, o `''`. */
export function valueProblem({ type = 'str', value = '' }) {
  if (type === 'jsonata') return 'Expresión JSONata: ferrored la conserva, pero no puede ejecutarla, y no deja desplegar.';
  if (!TYPES.some((known) => (known.type ?? known) === type)) return `ferrored no conoce el tipo «${type}»: lo conserva, pero no deja desplegar.`;
  const text = String(value);
  if (type === 'num' && (!text.trim() || Number.isNaN(Number(text)))) return 'No es un número.';
  if (type === 'json' || type === 'bin') {
    try { JSON.parse(typeof value === 'string' ? value : JSON.stringify(value)); } catch {
      return type === 'json' ? 'No es JSON válido.' : 'Tiene que ser un array de bytes, como [104, 111], o un texto entre comillas.';
    }
  }
  return '';
}

/**
 * Cambia la variable `i`. Al ponerle otro nombre, lo escrito y sin desplegar de
 * una credencial va con ella; al dejar de serlo, se olvida. Un valor a la vista
 * que pasa a credencial sale de `env`. Entre dos con el mismo nombre no se
 * mezcla nada: el valor escrito es de la que ya estaba.
 */
export function changeVariable({ env, credentials = {} }, i, patch) {
  const before = env[i];
  const next = { ...before, ...patch };
  const taken = (name) => env.some((other, j) => j !== i && isCredential(other) && other.name === name);
  const secrets = { ...credentials };
  let secret;
  if (!isCredential(before)) secret = (before.type ?? 'str') === 'str' ? before.value || undefined : undefined;
  else if (!taken(before.name)) {
    secret = secrets[before.name];
    delete secrets[before.name];
  }
  if (isCredential(next)) {
    delete next.value;
    // Un «borrar lo guardado» solo vale para el nombre con el que está guardado.
    if (secret !== undefined && !taken(next.name) && (secret !== '' || next.name === before.name)) secrets[next.name] = String(secret);
  }
  return { env: env.with(i, next), credentials: Object.keys(secrets).length ? secrets : undefined };
}

/** Quita lo escrito de las credenciales que ya no están. */
function prune({ credentials = {} }, env) {
  const names = new Set(env.filter(isCredential).map(({ name }) => name));
  const kept = Object.entries(credentials).filter(([name]) => names.has(name));
  return { env, credentials: kept.length ? Object.fromEntries(kept) : undefined };
}

/**
 * La lista del formulario. `node()` es la pestaña como está ahora; `stored()`,
 * lo que ferrored dice que guarda (`null` si aún no se sabe); `save(cambios,
 * rehacer)`. Devuelve el elemento y `check`, que pone los avisos al día.
 */
export function variablesField(node, stored, { rows, text, typed }, save) {
  const list = () => (Array.isArray(node().env) ? node().env.filter((variable) => variable && typeof variable === 'object') : []);
  const checks = [];
  const check = () => checks.forEach((run) => run());
  const change = (i, patch, rebuild) => {
    save(changeVariable({ env: list(), credentials: node().credentials }, i, patch), rebuild);
    if (!rebuild) check();
  };

  const secret = (i) => {
    const name = () => list()[i]?.name ?? '';
    const written = () => node().credentials?.[name()];
    const set = (value) => {
      const { [name()]: _, ...others } = node().credentials ?? {};
      const credentials = value === undefined ? others : { ...others, [name()]: value };
      save({ credentials: Object.keys(credentials).length ? credentials : undefined });
      check();
    };
    // Vaciar lo escrito no borra lo guardado: para eso está el botón.
    const input = h('input', { type: 'password', autocomplete: 'new-password', ariaLabel: 'Valor de la credencial', oninput: () => set(input.value || undefined) });
    input.value = written() ?? '';
    input.dataset.key = `env.${i}.secreto`;
    const note = h('small', { className: 'guardado' });
    const clear = h('button', { type: 'button', className: 'anadir', onclick: () => set(written() === '' ? undefined : '') });
    checks.push(() => {
      const [value, saved] = [written(), stored()];
      const has = Boolean(saved?.[`has_${name()}`]);
      const names = new Set(list().filter(isCredential).map((variable) => variable.name));
      const lost = Object.keys(saved ?? {}).filter((key) => saved[key] === true && key.startsWith('has_') && !names.has(key.slice(4)));
      input.placeholder = has ? '••••••••' : '';
      note.textContent = value === '' ? 'Se borrará al desplegar.' : value !== undefined ? 'Se guardará al desplegar.'
        : has ? 'Guardado en ferrored. Escribe para cambiarlo.' : !saved ? 'Comprobando si hay algo guardado…'
          : lost.length ? `Sin valor. El que está guardado como «${lost[0].slice(4)}» no pasa a este nombre y se quita al desplegar: vuelve a escribirlo.`
            : 'Sin valor: se busca en las variables del proceso.';
      clear.hidden = !has;
      if (document.activeElement !== input) input.value = value ?? '';
      clear.textContent = value === '' ? 'No borrar' : 'Borrar lo guardado';
    });
    return h('div', {}, input, h('div', { className: 'secreto' }, note, clear));
  };

  const row = (variable, i) => {
    const problem = h('small', { className: 'problema' });
    const name = text(`env.${i}.name`, variable.name ?? '', (value) => change(i, { name: value }), { placeholder: 'NOMBRE', ariaLabel: 'Nombre' });
    // Al cambiar de tipo se parte de lo escrito, no de lo que había al pintar.
    const values = { ...variable, type: variable.type || 'str' };
    checks.push(() => {
      const now = list();
      if (!now[i]) return;
      const wrong = nameProblem(now, i);
      name.setCustomValidity(wrong);
      problem.textContent = [wrong, valueProblem(now[i])].filter(Boolean).join(' ');
      problem.hidden = !problem.textContent;
    });
    return [
      name,
      typed(`env.${i}.value`, VALUE, values, (patch, rebuild) => { Object.assign(values, patch); change(i, patch, rebuild); }),
      isCredential(variable) ? secret(i) : null,
      problem,
    ];
  };
  const element = h('div', { className: 'variables' },
    rows('Variables de entorno', list, row, (env) => save(prune(node(), env), true), () => ({ name: '', value: '', type: 'str' })),
    h('small', {}, 'Las ven los nodos de la pestaña: ', h('code', {}, 'env.get("NOMBRE")'), ' en function y ', h('code', {}, '${NOMBRE}'), ' en los campos.'));
  check();
  return { element, check };
}
