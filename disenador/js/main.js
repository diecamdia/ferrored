// Página provisional del diseñador: enseña los nodos que tienen descripción.

const response = await fetch('nodos');
const { nodes } = response.ok ? await response.json() : { nodes: [] };
document.querySelector('#nodos').append(...nodes.map((node) => {
  const item = document.createElement('li');
  item.textContent = `${node.type}: ${node.help}`;
  return item;
}));
