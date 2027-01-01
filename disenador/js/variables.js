// Las variables de entorno de una pestaña, de un subflujo y de sus instancias
// (`env`), en el formato de Node-RED: `[{name, value, type}]`. El valor de una
// credencial no va ahí, sino en `credentials`, y ferrored no lo devuelve: solo
// dice si hay uno. Los subflujos no tienen credenciales en ferrored.

import { h } from './dom.js';

/** Los que lee ferrored. */
const TYPES = [
  'str', 'num', 'bool', 'json', { type: 'bin', label: 'buffer' }, { type: 'env', label: 'otra variable' },
  { type: 'cred', label: 'credencial', value: '' },
];
/** En un subflujo no hay credenciales, pero sí fechas y nodos de configuración. */
const INNER = [...TYPES.filter((type) => type.type !== 'cred'), 'date'];
/** Tipos de Node-RED que impiden desplegar un subflujo; cualquier otro es el de un nodo de configuración. */
const UNSUPPORTED = ['cred', 'jsonata', 'flow', 'global', 'msg', 're'];
const VALUE = { name: 'value', typeName: 'type', types: TYPES, label: 'Valor', open: true };

const isCredential = (variable) => variable?.type === 'cred';

/** Qué le pasa al nombre de la variable `i`, o `''`. */
export function nameProblem(list, i, subflow = false) {
  const { name } = list[i];
  if (!name) return 'Falta el nombre.';
  if (name !== name.trim()) return 'Sobra un espacio al principio o al final.';
  if (list.some((other, j) => j !== i && other.name === name)) return 'Hay otra variable con este nombre.';
  if (subflow && /^NR_SUBFLOW_(NAME|ID|PATH)$/.test(name)) return 'Es de serie: siempre vale lo de la instancia, no lo que pongas aquí.';
  if (!subflow && /^NR_FLOW_(NAME|ID)$/.test(name)) return 'Es de serie: siempre vale el nombre o el id de la pestaña, no lo que pongas aquí.';
  return name.startsWith('NR_') ? 'Los nombres que empiezan por NR_ los reserva Node-RED.' : '';
}

/**
 * Qué le pasa al valor, o `''`. En un subflujo, `find` da un nodo por su id:
 * el valor puede ser un nodo de configuración.
 */
export function valueProblem({ type = 'str', value = '' }, find = null) {
  if (find && UNSUPPORTED.includes(type)) {
    return `${{ cred: 'Credencial', jsonata: 'Expresión JSONata' }[type] ?? `Tipo «${type}»`}: ferrored la conserva, pero no puede usarla en un subflujo, y no deja desplegar.`;
  }
  if (find && !INNER.some((known) => (known.type ?? known) === type)) {
    return !value || String(value).startsWith('${') || find(value) ? '' : 'El nodo elegido ya no existe.';
  }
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

// ------------------------------------------------- Instancias de un subflujo

const isVariable = (variable) => Boolean(variable) && typeof variable === 'object';
const variables = (node) => (Array.isArray(node?.env) ? node.env.filter(isVariable) : []);
const alike = (a, b) => (a.type ?? 'str') === (b.type ?? 'str') && String(a.value ?? '') === String(b.value ?? '');

/** Lo que una instancia pone en una variable, o `undefined` si sigue el valor por defecto. */
export const ownValue = (instance, name) => variables(instance).findLast((variable) => variable.name === name);

/** El `env` de la instancia con otro valor; `null`, o el mismo que por defecto, lo quita. */
export function withOwnValue(instance, variable, value) {
  const env = Array.isArray(instance.env) ? instance.env : [];
  const at = env.findLastIndex((other) => other?.name === variable.name);
  if (value === null || alike(value, variable)) return env.filter((other) => other?.name !== variable.name);
  const next = { ...env[at], name: variable.name, type: value.type ?? 'str', value: value.value ?? '' };
  return at < 0 ? [...env, next] : env.map((other, i) => (i === at ? next : other)).filter((other, i) => i === at || other?.name !== variable.name);
}

/** Las que tiene la instancia y el subflujo no. */
export function strayVariables(instance, template) {
  const known = new Set(variables(template).map(({ name }) => name));
  return variables(instance).filter(({ name }) => !known.has(name));
}

/** Qué `env` cambian al llamar de otra forma a una variable del subflujo: `instances`, como estaban antes. */
export function renamed(instances, from, to) {
  return new Map(instances.map((instance) => [instance.id, { env: !to || variables(instance).some(({ name }) => name === to) ? instance.env
    : instance.env.map((variable) => (variable?.name === from ? { ...variable, name: to } : variable)) }]));
}

/** El nombre visible de una variable: su etiqueta en español o, si no, la que haya. */
export function labelOf({ name, ui }) {
  const label = ui?.label;
  const text = typeof label === 'string' ? label : label?.es ?? label?.['es-ES'] ?? label?.['en-US'] ?? Object.values(label ?? {})[0];
  return typeof text === 'string' && text ? text : name;
}

/** Los tipos que se ofrecen en un subflujo: los de siempre y un nodo de cada tipo de configuración. */
const innerTypes = (configs, current) => [
  ...INNER, ...configs.map((type) => ({ type, label: `nodo ${type}`, pick: type })),
  // De un tipo que no se conoce solo se puede escribir el id.
  ...(!current || UNSUPPORTED.includes(current) || [...INNER.map((known) => known.type ?? known), ...configs].includes(current) ? [] : [{ type: current, label: `nodo ${current}` }]),
];

/** Node-RED marca en `ui` las variables que llevan un nodo de configuración. */
function marked(variable, configs) {
  const plain = [...INNER.map((known) => known.type ?? known), ...UNSUPPORTED].includes(variable.type ?? 'str');
  const config = !plain && (configs.includes(variable.type) || variable.ui?.type === 'conf-types');
  if (config === (variable.ui?.type === 'conf-types')) return variable;
  const { ui, ...rest } = variable;
  const { type, opts, ...kept } = ui ?? {};
  const next = config ? { ...kept, type: 'conf-types' } : kept;
  return Object.keys(next).length ? { ...rest, ui: next } : rest;
}

/**
 * El formulario de las variables de una instancia. `node()` y `template()` son
 * los de ahora; `save(env, rehacer)`.
 */
export function instanceField(node, template, { configs, find }, { labelled, typed, remove }, save) {
  const checks = [];
  const check = () => checks.forEach((run) => run());
  const change = (variable, value, rebuild) => { save(withOwnValue(node(), variable, value), rebuild); check(); };

  const row = (variable) => {
    const { name } = variable;
    const label = labelOf(variable);
    const values = { type: 'str', value: '', ...(ownValue(node(), name) ?? { type: variable.type, value: variable.value }) };
    values.type ||= 'str';
    const own = h('small', { className: 'propio' });
    const problem = h('small', { className: 'problema' });
    const reset = h('button', { type: 'button', className: 'anadir', onclick: () => change(variable, null, true) }, 'Volver al valor por defecto');
    reset.ariaLabel = `${label}: volver al valor por defecto`;
    const types = variable.ui?.type === 'conf-types' ? innerTypes(configs, variable.type).filter((option) => option.type === variable.type) : innerTypes(configs, values.type);
    const control = typed(`propia.${name}`, { ...VALUE, types, label }, values, (patch, rebuild) => { Object.assign(values, patch); change(variable, { type: values.type, value: values.value }, rebuild); });
    const box = labelled(label, control);
    box.classList.add('variable');
    box.append(own, problem);
    checks.push(() => {
      const now = ownValue(node(), name);
      box.classList.toggle('cambiada', Boolean(now));
      own.replaceChildren(label === name ? '' : h('code', {}, name), now ? ' Cambiado en esta instancia. ' : ' Valor por defecto.', ...(now ? [reset] : []));
      problem.textContent = valueProblem(now ?? variable, find);
      problem.hidden = !problem.textContent;
    });
    return box;
  };

  const shown = variables(template()).filter((variable, i, all) => all.findLastIndex(({ name }) => name === variable.name) === i);
  const stray = strayVariables(node(), template());
  if (!shown.length && !stray.length) return h('p', { className: 'ayuda' }, 'Este subflujo no tiene variables de entorno: se ponen en su formulario.');
  const element = h('div', { className: 'variables', role: 'group', ariaLabel: 'Variables de entorno' }, h('span', { className: 'titulo' }, 'Variables de entorno'),
    shown.map((variable) => (variable.ui?.type === 'none' ? h('p', { className: 'titulo' }, labelOf(variable))
      : variable.ui?.type === 'hide' && !ownValue(node(), variable.name) ? null : row(variable))),
    stray.length ? h('div', { className: 'campo' }, h('span', { className: 'titulo' }, 'Ya no están en el subflujo'),
      h('ul', { className: 'sobrantes' }, stray.map((variable) => h('li', {},
        h('span', {}, h('code', {}, variable.name ?? ''), UNSUPPORTED.includes(variable.type) ? ` (${variable.type})` : ` = ${typeof variable.value === 'string' ? variable.value : JSON.stringify(variable.value ?? '')}`),
        remove(`Quitar ${variable.name ?? ''}`, () => save(node().env.filter((other) => other?.name !== variable.name), true))))),
      h('small', {}, 'Los nodos de dentro las siguen viendo mientras estén aquí.')) : null);
  check();
  return element;
}

// --------------------------------------------------------------------- Lista

/**
 * La lista del formulario. `node()` es la pestaña, o el subflujo, como está ahora; `stored()`,
 * lo que ferrored dice que guarda (`null` si aún no se sabe); `save(cambios,
 * rehacer)`. Con `subflow` es la lista de un subflujo: `{configs, find,
 * instances(), rename(cambios de las instancias)}`. Devuelve el elemento y
 * `check`, que pone los avisos al día.
 */
export function variablesField(node, stored, { rows, text, typed }, save, subflow = null) {
  const list = () => variables(node());
  const checks = [];
  const check = () => checks.forEach((run) => run());
  const change = (i, patch, rebuild) => {
    const next = changeVariable({ env: list(), credentials: node().credentials }, i, patch);
    save(subflow ? { ...next, env: next.env.with(i, 'type' in patch ? marked(next.env[i], subflow.configs) : next.env[i]) } : next, rebuild);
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
    // Las instancias que le dan valor siguen al nombre. Se parte de como estaban
    // al empezar a escribir: a medias puede quedar vacío o igual que otro.
    let before = null;
    const follow = (value) => {
      if (!subflow) { change(i, { name: value }); return; }
      const others = list().filter((_, j) => j !== i).map((other) => other.name);
      before ??= { name: list()[i].name, instances: others.includes(list()[i].name) ? [] : subflow.instances().filter((instance) => ownValue(instance, list()[i].name)) };
      const patches = renamed(before.instances, before.name, others.includes(value) ? '' : value);
      save({ env: list().with(i, { ...list()[i], name: value }) }, false, patches);
      check();
    };
    const name = text(`env.${i}.name`, variable.name ?? '', follow, { onblur: () => { before = null; }, placeholder: 'NOMBRE', ariaLabel: 'Nombre' });
    // Al cambiar de tipo se parte de lo escrito, no de lo que había al pintar.
    const values = { ...variable, type: variable.type || 'str' };
    checks.push(() => {
      const now = list();
      if (!now[i]) return;
      const wrong = nameProblem(now, i, Boolean(subflow));
      name.setCustomValidity(wrong);
      problem.textContent = [wrong, valueProblem(now[i], subflow?.find)].filter(Boolean).join(' ');
      problem.hidden = !problem.textContent;
    });
    return [
      name,
      typed(`env.${i}.value`, subflow ? { ...VALUE, types: innerTypes(subflow.configs, values.type) } : VALUE, values, (patch, rebuild) => { Object.assign(values, patch); change(i, patch, rebuild); }),
      isCredential(variable) && !subflow ? secret(i) : null,
      problem,
    ];
  };
  const element = h('div', { className: 'variables' },
    rows('Variables de entorno', list, row, (env) => save(prune(node(), env), true), () => ({ name: '', value: '', type: 'str' })),
    h('small', {}, subflow ? 'El valor de aquí es el de serie; cada instancia puede cambiarlo. Las ven los nodos de dentro: ' : 'Las ven los nodos de la pestaña: ', h('code', {}, 'env.get("NOMBRE")'), ' en function y ', h('code', {}, '${NOMBRE}'), ' en los campos.'));
  check();
  return { element, check };
}
