# Cómo contribuir a ferrored

Gracias por querer echar una mano. ferrored es un runtime al estilo Node-RED
escrito en Rust: lee un `flows.json` exportado desde el editor de Node-RED y lo
ejecuta sin Node.js. Es un proyecto experimental, hecho por diversión, pero con
una idea fija: **un flujo dibujado en Node-RED tiene que funcionar aquí sin
retocarlo**.

Las reglas de abajo están numeradas para poder citarlas («no cumple R4.2») y
cada una se puede comprobar mirando el PR. Antes de fusionarse, cada PR de un
colaborador se revisa contra ellas; la [lista de comprobación](#lista-de-comprobación)
del final es la misma que aparece en la plantilla del PR. Un revisor
automático (un agente de Claude en GitHub Actions, ver
[`.github/revisor/`](.github/revisor/instrucciones.md)) deja en el PR un
comentario que repasa las reglas una a una; quien mantiene el proyecto lo
lanza escribiendo `/revisar` en el PR. Quien mantiene el proyecto tiene la
última palabra y puede aceptar excepciones si el PR las explica.

Si vas a hacer algo grande (un nodo nuevo, un cambio en el runtime, una
dependencia pesada), abre antes un issue para hablarlo: ahorra trabajo a
todos.

## Preparar el entorno

```sh
git clone https://github.com/diecamdia/ferrored
cd ferrored
cargo test                       # con las features por defecto (incluye OPC UA)
cargo test --no-default-features # sin los nodos opcionales
```

Hace falta un Rust estable reciente (el proyecto usa la edición 2024).
Los tests no necesitan servicios externos: los de TCP usan sockets en
`127.0.0.1` y los de MQTT y OPC UA arrancan su propio servidor dentro del test.

La CI (`.github/workflows/ci.yml`) pasa en cada PR `cargo clippy --all-targets
-- -D warnings` y `cargo test` con las features por defecto, con
`--no-default-features` y con `--all-features`, y además los tests de SQL
Server (`tests/mssql.rs`) contra un servidor en un contenedor. Un PR tiene que
llegar con la CI en verde.

## Las reglas

### R1. Calidad del código

- **R1.1** `cargo build`, `cargo test` y `cargo clippy --all-targets -- -D warnings`
  terminan sin errores ni avisos, tanto con las features por defecto como con
  `--no-default-features`.
- **R1.2** Formato: los ficheros `.rs` **nuevos** pasan
  `rustfmt --edition 2024 --check <fichero>`. En los ficheros que ya existían
  se respeta el estilo que tienen y **no se reformatea** código que el PR no
  cambia por otro motivo (el repo no está formateado entero con `rustfmt` y un
  `cargo fmt` general esconde el cambio real entre cientos de líneas).
- **R1.3** No se añaden `#[allow(...)]` para silenciar avisos de clippy salvo
  con un comentario al lado que explique por qué.
- **R1.4** El código de un nodo no hace `unwrap`, `expect` ni `panic!` sobre
  datos que vienen de flows.json, del mensaje o de la red: esos fallos se
  devuelven como `Err` (con `anyhow`) para que lleguen a los nodos `catch`.
  Se permiten en los tests y donde el comentario justifique que no puede fallar.
- **R1.5** Nada de llamadas bloqueantes dentro de las tareas de tokio
  (`std::thread::sleep`, E/S síncrona, esperas activas). Lo que sea bloqueante
  de verdad va en `tokio::task::spawn_blocking`.
- **R1.6** Sin `unsafe`.

### R2. Compatibilidad con Node-RED

- **R2.1** Cada nodo se registra con el mismo `type` que usa en flows.json el
  paquete de Node-RED al que imita: los nodos del núcleo
  ([node-red/packages/node_modules/@node-red/nodes](https://github.com/node-red/node-red/tree/master/packages/node_modules/%40node-red/nodes))
  o el paquete npm de terceros que corresponda (por ejemplo,
  `node-red-contrib-opcua` para los nodos OPC UA). La descripción del PR dice
  qué paquete y qué versión se ha tomado como referencia.
- **R2.2** La configuración se lee con **los mismos nombres de campo y los
  mismos valores** que guarda ese paquete. No se inventan campos nuevos para
  cosas que Node-RED ya configura de otra forma.
- **R2.3** Los campos se leen de forma tolerante, como los guarda el editor:
  números y booleanos que llegan como cadenas (`"repeat": "5"`), cadenas
  vacías en lugar de nulos, etc. Para eso están los deserializadores de
  `src/lenient.rs`; úsalos en vez de escribir otros.
- **R2.4** Una opción que el nodo todavía no soporta **falla al desplegar**
  con un error claro (`bail!("… no está soportado todavía")`), nunca se ignora
  en silencio. Excepción: en los paneles (nodos `ui-*`), una opción que solo
  cambia el aspecto **avisa en el registro** y se pinta lo más parecido posible;
  las que cambian lo que recibe el flujo fallan como las demás.
- **R2.5** El comportamiento (qué sale por cada salida, en qué orden, qué
  propiedades del mensaje se leen y escriben, qué estado se publica) es el de
  Node-RED. Si no se puede o no conviene igualarlo, la diferencia se documenta
  según R6.3.
- **R2.6** Un nodo que **no existe** en Node-RED (como `rhai`) solo se acepta
  si se marca como experimental en el README y no cambia el comportamiento de
  ningún nodo existente.
- **R2.7** Los ficheros de ejemplo y los flujos de los tests son JSON que el
  editor de Node-RED puede importar (o que ha exportado él), no estructuras
  inventadas.

### R3. Cómo se escribe un nodo

- **R3.1** El nodo implementa el trait `Node`, valida y compila su
  configuración en la función `build` (no en cada mensaje) y se registra en
  `src/nodes/mod.rs`. El README tiene un ejemplo en «Añadir un nodo».
- **R3.2** Los valores de los mensajes son `Variant`. Los datos binarios son
  bytes (`Variant::bytes(...)`, `as_bytes()`), el equivalente al `Buffer` de
  Node-RED: no se guardan como base64, ni como arrays de números, ni como
  `{"type": "Buffer", ...}` dentro del runtime. A JSON solo se pasa en los
  bordes, con `Variant::to_json`.
- **R3.3** Los nodos de configuración (como `mqtt-broker` u `OpcUa-Endpoint`)
  se leen desde el nodo que los usa con `cfg.config_node(id)`. Si el nodo de
  configuración no tiene lógica propia se registra con el nodo no-op
  `config` (`src/nodes/config.rs`).
- **R3.4** Lo que comparten varios nodos de un mismo despliegue (una conexión,
  un cliente, un registro de sesiones) se obtiene con `ctx.shared(clave, init)`,
  no con variables globales ni `static`.
- **R3.5** Las tareas en segundo plano se lanzan con `ctx.spawn` (el runtime las
  cancela al parar). Si el nodo abre algo que hay que cerrar con orden
  (sockets, sesiones), implementa `stop`.
- **R3.6** Errores y estado se publican con `ctx.error` y `ctx.status`, con los
  mismos textos y colores que usa el nodo en Node-RED cuando tenga sentido.
- **R3.7** Un cambio en el runtime (`src/runtime.rs`, `src/flow.rs`,
  `src/variant.rs`, `src/msg.rs`, `src/context.rs`…) que cambie la API pública
  o el comportamiento de los nodos existentes se explica en el PR y viene en un
  PR aparte del nodo que lo necesita, si es posible.
- **R3.8** Si el nodo tiene descripción para el diseñador (un JSON junto a su
  código, como `src/nodes/json.json`), un campo nuevo se añade también ahí. El
  formato está en `src/nodes/descriptions.rs`.

### R4. Tests

- **R4.1** Cada nodo nuevo trae su fichero de tests `tests/<nodo>.rs`, que
  despliega flujos con el arnés de `tests/common` (`deploy`, `try_deploy`).
  Cada cambio de comportamiento en un nodo existente trae un test que falla
  sin el cambio.
- **R4.2** Los tests de un nodo cubren, como mínimo:
  1. leer la configuración tal como la exporta Node-RED, incluidos números y
     booleanos en forma de cadena;
  2. el comportamiento principal de cada modo u opción soportada;
  3. que una configuración no válida o no soportada falla al desplegar;
  4. que un error en tiempo de ejecución llega a un nodo `catch`;
  5. si el nodo maneja datos binarios, que los bytes entran y salen intactos.
- **R4.3** Los tests no dependen de servicios externos ni de internet: usan
  `127.0.0.1` con puertos libres pedidos al sistema (puerto 0), nunca puertos
  fijos, y si hace falta un servidor (broker, PLC…) lo arrancan dentro del
  propio test, como `tests/mqtt.rs` y `tests/opcua.rs`.
- **R4.4** Los tests son deterministas: las esperas llevan un límite
  (`tokio::time::timeout`) y no dependen de `sleep` para que algo «ya haya
  pasado». Donde haga falta tiempo controlado se usa `tokio::time::pause`.
- **R4.5** Si el comportamiento sale de un test de Node-RED (sus `*_spec.js`),
  el test lo dice en un comentario con la ruta del spec. Se reescribe en Rust;
  no se copia el código del spec (ver R7).
- **R4.6** No se borran, desactivan (`#[ignore]`) ni relajan tests existentes
  para que el PR pase. Si un test estaba mal, el PR explica por qué.

### R5. Dependencias y features de Cargo

- **R5.1** Cada dependencia nueva se justifica en la descripción del PR: para
  qué hace falta, qué alternativas se han mirado y cuánto crece el binario
  (`cargo build --release` antes y después).
- **R5.2** Se prefieren crates en Rust puro. Una dependencia que necesite
  compilar código C/C++ o librerías del sistema necesita una justificación
  especial (por eso, por ejemplo, OPC UA usa `async-opcua` y no `open62541`).
- **R5.3** Las dependencias tienen licencias compatibles con la del proyecto
  (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode y similares). No se aceptan
  dependencias GPL, LGPL ni AGPL.
- **R5.4** Un nodo «pesado» va detrás de una feature de Cargo con el nombre del
  protocolo o tecnología (como `opcua`). Es pesado si cumple alguna de estas:
  hace crecer el binario de release más de 2 MB, necesita código C o librerías
  del sistema, o tarda notablemente en compilar. Su módulo y su registro llevan
  `#[cfg(feature = "...")]`, y sus tests también.
- **R5.5** Las features nuevas **no** se añaden a `default`: eso lo decide quien
  mantiene el proyecto.
- **R5.6** `Cargo.lock` solo cambia por las dependencias que añade o actualiza
  el PR. No se actualizan dependencias de paso.

### R6. Documentación y ejemplos

- **R6.1** Cada nodo nuevo añade su fila a la tabla «Nodos soportados» del
  README, con lo que soporta y lo que queda pendiente. Si un PR amplía un nodo,
  actualiza su fila.
- **R6.2** Cada nodo nuevo trae un ejemplo en `examples/<nombre>.json`,
  importable en Node-RED, y su línea en la sección «Uso» del README. Si
  necesita un servicio externo (un broker, un servidor), la línea lo dice; si
  se puede, se incluye un servidor de juguete en `examples/` como
  `servidor_opcua.rs`.
- **R6.3** Las diferencias de comportamiento con Node-RED se documentan en el
  README, en la sección del nodo o en una lista de «diferencias» como la de TCP
  y MQTT. Una diferencia sin documentar cuenta como fallo.
- **R6.4** Si el nodo va detrás de una feature, el README dice cómo activarla.
- **R6.5** El código nuevo lleva un comentario `//!` al principio de cada módulo
  que explica qué nodos contiene, y `///` en los elementos públicos.

### R7. Origen del código y licencia

- **R7.1** No se copia código de [edgelinkd](https://github.com/oldrev/edgelink),
  aunque se puede leer como referencia. ferrored es una implementación propia.
- **R7.2** No se copia código de ningún otro proyecto cuya licencia no sea
  compatible con la de ferrored ([MIT](LICENSE)). Si se incluye un fragmento
  de un proyecto con licencia compatible, lleva un comentario con su origen
  (URL y licencia) y el PR lo menciona.
- **R7.3** Leer el código de Node-RED para entender el comportamiento está
  bien; traducirlo a Rust línea a línea no. Lo que se reproduce es el
  comportamiento, no el código.
- **R7.4** Al abrir un PR aceptas que tu contribución se publique bajo la misma
  licencia que el proyecto ([MIT](LICENSE)).
- **R7.5** Si usas una herramienta de IA para escribir código, eres responsable
  de que el resultado cumpla R7.1–R7.3.

### R8. Forma del PR

- **R8.1** Un PR hace una sola cosa (un nodo, una corrección, una mejora). Los
  cambios no relacionados, incluidos los de formato y renombrados, van en otro
  PR.
- **R8.2** La descripción rellena la plantilla del PR: qué cambia, paquete de
  referencia de Node-RED, dependencias nuevas, diferencias con Node-RED y la
  lista de comprobación marcada.
- **R8.3** Código, comentarios, mensajes de error y documentación van en
  español, como el resto del repo. Los nombres de funciones, tipos, variables y
  tests van en inglés.
- **R8.4** Los mensajes de commit van en español, en tercera persona del
  presente y empiezan con el verbo: «Añade el nodo http in», «Corrige el
  orden de salida de delay».
- **R8.5** El PR parte de `main` actualizado y no incluye commits de otras
  ramas ni ficheros generados (`target/`, binarios, ficheros del editor).
  Excepción: `panel/vendor/`, con uPlot tal como viene en npm y su licencia.

## Lista de comprobación

Esta es la lista que se revisa en cada PR. La plantilla del PR la incluye para
que la marques tú primero; lo que no aplique se marca y se indica «no aplica».

**Calidad**
- [ ] R1.1 `cargo test` y `cargo clippy --all-targets -- -D warnings` pasan, con y sin `--no-default-features`.
- [ ] R1.2 Los `.rs` nuevos pasan `rustfmt --edition 2024 --check`; no se reformatea código ajeno al cambio.
- [ ] R1.3–R1.6 Sin `allow` injustificados, sin `unwrap` sobre datos externos, sin bloqueos en tareas, sin `unsafe`.

**Compatibilidad con Node-RED**
- [ ] R2.1 `type` igual al del paquete de referencia, citado con versión en el PR.
- [ ] R2.2–R2.3 Mismos campos que Node-RED, leídos de forma tolerante con `src/lenient.rs`.
- [ ] R2.4 Las opciones no soportadas fallan al desplegar con un error claro.
- [ ] R2.5–R2.7 Mismo comportamiento que Node-RED o diferencia documentada; flujos importables en Node-RED.

**Diseño del nodo**
- [ ] R3.1 Implementa `Node`, compila la configuración en `build` y se registra en `src/nodes/mod.rs`.
- [ ] R3.2 Valores como `Variant`; binarios como bytes.
- [ ] R3.3–R3.4 Nodos de configuración con `cfg.config_node(id)`; recursos compartidos con `ctx.shared`.
- [ ] R3.5–R3.6 Tareas con `ctx.spawn`, `stop` si hace falta, errores y estado con `ctx.error`/`ctx.status`.
- [ ] R3.7 Cambios en el runtime explicados (y, si se puede, en un PR aparte).
- [ ] R3.8 Los campos nuevos están también en la descripción del nodo para el diseñador, si la tiene.

**Tests**
- [ ] R4.1–R4.2 `tests/<nodo>.rs` con configuración, comportamiento, configuración inválida, `catch` y bytes.
- [ ] R4.3–R4.4 Sin servicios externos, sin puertos fijos, esperas con límite.
- [ ] R4.6 No se ha borrado, ignorado ni relajado ningún test.

**Dependencias**
- [ ] R5.1–R5.3 Dependencias nuevas justificadas, con crecimiento del binario, preferiblemente Rust puro y con licencia compatible.
- [ ] R5.4–R5.5 Nodos pesados detrás de una feature que no está en `default`.
- [ ] R5.6 `Cargo.lock` solo cambia por las dependencias del PR.

**Documentación**
- [ ] R6.1 Fila en la tabla «Nodos soportados».
- [ ] R6.2 Ejemplo en `examples/` y línea en «Uso».
- [ ] R6.3–R6.4 Diferencias con Node-RED y features documentadas en el README.
- [ ] R6.5 Comentarios `//!` y `///` en el código nuevo.

**Origen y forma**
- [ ] R7.1–R7.3 Nada copiado de edgelinkd ni de proyectos con licencia incompatible; Node-RED solo como referencia de comportamiento.
- [ ] R8.1–R8.5 Un solo cambio por PR, plantilla rellena, español en textos, commits con el formato del repo, basado en `main`.
