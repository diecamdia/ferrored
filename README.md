# ferrored

Un runtime al estilo [Node-RED](https://nodered.org) escrito en Rust. Proyecto
experimental: lee un `flows.json` exportado desde el editor de Node-RED y lo
ejecuta, sin Node.js.

Los flujos se dibujan en Node-RED y se exportan (menú → Exportar → JSON), en el
[diseñador de ferrored](#el-diseñador-de-ferrored) (feature `disenador`, sin
Node-RED) o en el [editor de Node-RED conectado a
ferrored](#el-editor-de-node-red) (feature `http`).

## Uso

```sh
cargo run -- examples/hola.json      # inject, switch, change, delay, debug
cargo run -- examples/funcion.json   # nodo function
cargo run -- examples/errores.json   # catch, status y código «al parar»
cargo run -- examples/binario.json   # datos binarios (buffers)
cargo run -- examples/json.json      # nodo json: texto JSON a objeto y al revés
cargo run -- examples/xml.json       # nodo xml: de XML a objeto y al revés
cargo run -- examples/csv.json       # nodo csv: de CSV a objetos y al revés
cargo run -- examples/template.json  # nodo template: plantillas Mustache
cargo run -- examples/split_join.json   # split y join: partir y volver a juntar, por clave, por tiempo y con «reduce»
cargo run -- examples/ordenar.json   # sort: un array y una secuencia de mensajes, ordenados
cargo run -- examples/rango.json     # range: lecturas de 0 a 1023 pasadas a porcentaje
cargo run -- examples/lotes.json     # batch: mensajes agrupados por número (con solape) y por tiempo
cargo run -- examples/trigger.json   # trigger: luz que se apaga sola y un latido que se para
cargo run -- examples/filtro.json    # rbe («filter»): solo los cambios de temperatura
cargo run -- examples/enlaces.json   # link in, link out y link call: llamar a flujos de otra pestaña
cargo run -- examples/subflujo.json   # un subflujo usado dos veces, con variables, contexto propio, error y estado
CLAVE_API=x cargo run -- examples/variables.json   # dos pestañas iguales, cada una con sus variables de entorno
cargo run -- examples/cola.json      # memqueue: una cola en memoria que se atiende de uno en uno
cargo run -- examples/cronplus.json  # cronplus: programaciones que se añaden y paran con mensajes
cargo run -- examples/linkcall.json   # node.linkcall: llamar a otros flujos desde un function
cargo run -- --function-fs /tmp examples/cola_disco.json   # el módulo fs en function: una cola de ficheros que sobrevive a un reinicio
cargo run -- examples/fichero.json   # file y file in: añade líneas a un fichero y lo relee
cargo run -- examples/tcp.json       # servidor de eco TCP en el puerto 7777 y un cliente
cargo run --features http -- examples/http.json   # un API en http://localhost:1880 y un http request que lo llama
cargo run --features websocket -- examples/websocket.json   # servidor de eco WebSocket en ws://localhost:1880/ws/eco y un cliente
cargo run --features exec -- examples/exec.json   # nodo exec: comandos del sistema, con tiempo máximo y msg.kill
cargo run -- examples/mqtt.json      # publicar y suscribirse (necesita un broker en localhost:1883)
cargo run -- examples/contexto.json  # contexto flow/global e inject con cron
MSSQL_SA_PASSWORD=… cargo run --features mssql -- examples/mssql.json   # SQL Server (necesita un servidor en localhost:1433)
cargo run -- --contexto contexto.json examples/contexto.json   # contexto guardado en fichero
cargo run --features http -- --editor ~/node-red mis-flujos.json   # el editor de Node-RED en http://localhost:1880
cargo run --features panel -- examples/panel.json   # un panel web para ver y mandar una bomba simulada en http://localhost:1880/dashboard
cargo run --features disenador -- --disenador mis-flujos.json   # el diseñador de ferrored en http://localhost:1880
cargo run --features http -- --instancias examples/instancias/instancias.json   # dos instancias con una orden, en los puertos 1881 y 1882
cargo run -- --hilos 1 examples/funcion.json   # todo en un solo hilo (ver más abajo)
cargo run -- --memoria-function 64 examples/funcion.json   # 64 MiB como mucho por nodo function
cargo run -- --tcp-limite 8 examples/tcp.json   # tcp in y tcp request acumulan como mucho 8 MiB por conexión

cargo run --example servidor_opcua   # un servidor OPC UA de juguete y,
cargo run -- examples/opcua.json     # en otra terminal, un cliente
```

La salida de los nodos `debug` va a stdout y los avisos del runtime, a stderr.
Ctrl-C (o SIGTERM) para parar.

```sh
cargo test
```

Para medir el rendimiento hay una prueba de carga que hace pasar 10 000
mensajes por varios flujos (sin nodos, con change y switch, con function…):

```sh
cargo run --release --example carga               # 10 000 mensajes
cargo run --release --example carga -- 50000 function
CARGA_UN_HILO=1 cargo run --release --example carga   # tokio de un solo hilo
```

Con `--hilos <n>` se elige cuántos hilos usa tokio (por defecto, cuatro por
núcleo y ocho como mínimo). Una `function` ocupa su hilo mientras ejecuta, así
que con más hilos que núcleos varias funciones pesadas a la vez no paran a los
demás flujos. Además, un hilo aparte cuida de que siempre haya otro atendiendo la
red y los temporizadores (ver `src/threads.rs`).

Con `--hilos 1` todo corre en un solo hilo (el planificador `current_thread`):
gasta menos CPU con poca carga, pero no aprovecha los demás núcleos y una
`function` pesada para a todos los flujos mientras ejecuta (`CARGA_UN_HILO=1`
hace lo mismo en `examples/carga.rs`).

## Varias instancias

Con una orden se arrancan varias instancias de ferrored, cada una con sus flujos,
su puerto y sus opciones, sin Docker:

```sh
ferrored --instancias instancias.json
```

```json
{
  "comunes": {"disenador": true, "admin-usuarios": "usuarios.json"},
  "instancias": [
    {"nombre": "riego", "flujos": "riego/flows.json", "contexto": "riego/contexto.json",
     "admin": "0.0.0.0:1881", "entorno": {"TZ": "Europe/Madrid", "CLAVE_API": "…"}},
    {"nombre": "energia", "flujos": "energia/flows.json", "contexto": "energia/contexto.json",
     "admin": "0.0.0.0:1882", "hilos": 2},
    {"nombre": "pruebas", "flujos": "pruebas/flows.json", "admin": 1883, "activa": false}
  ]
}
```

| Campo | Qué es |
|---|---|
| `nombre` | obligatorio y único; sale delante de cada línea de su salida |
| `flujos` | obligatorio: su flows.json |
| `contexto`, `http`, `admin`, `admin-host`, `admin-usuarios`, `editor`, `disenador`, `hilos`, `tcp-limite`, `memoria-function`, `function-fs`, `panel-usuarios` | las [opciones](#uso) de la línea de órdenes, con su nombre. `disenador` es `true` o `false`, y `admin-host` puede ser una lista |
| `entorno` | variables de entorno propias, además de las que ya hay |
| `carpeta` | en qué carpeta trabaja (la de los nodos `file` y `exec` con rutas relativas); por defecto, la del fichero de instancias |
| `activa` | con `false` no se arranca |

`comunes` vale para todas. Lo que diga una instancia manda, y con `null` se quita.
Las variables de `entorno` se juntan. Las rutas relativas parten de la carpeta del
fichero de instancias.

- **Antes de arrancar** se revisa el fichero entero y se dicen todos los errores
  juntos: opciones que no existen, nombres o puertos repetidos (también
  `0.0.0.0` frente a `127.0.0.1`, y el 1880 si no se dice otro) y dos instancias
  con el mismo flows.json o el mismo contexto. Los puertos que abren los propios
  nodos, como `tcp in`, no se miran.
- **Un proceso por instancia**, y otro que las vigila. Si una se cae, no afecta a
  las demás y vuelve a arrancar al segundo; si se repite, espera cada vez el doble,
  hasta un minuto. Una que no consigue arrancar (un flows.json que no vale, un
  puerto ocupado) se queda parada al cuarto intento, y se dice por qué. Cuando no
  queda ninguna, la orden termina con error. Con el diseñador o la API, unos flujos
  que no valen no impiden arrancar: se corrigen desde la página.
- **Ctrl-C o SIGTERM** las paran todas con orden, guardando el contexto. A los 20 s
  se fuerza la que siga; con otro Ctrl-C, en el momento. Si el vigilante muere de
  golpe, las instancias se dan cuenta y paran solas, también con orden.
- **Los secretos** de `entorno` no salen en los registros ni en la lista de
  procesos. Si el fichero los lleva, que solo lo lea quien arranca ferrored:
  `chmod 600 instancias.json`.

Lanzar ferrored varias veces a mano también funciona, y cada una es igual de
independiente. `--instancias` añade la revisión de los choques, que vuelvan si se
caen, una sola salida y pararlas a la vez. No hay página para gestionarlas ni se
puede parar o recargar una sola: para cambiar el fichero, se para y se arranca
todo.

**¿Hacen falta varias?** Node-RED ejecuta los flujos en un solo hilo, y por eso se
reparte la carga en varios. Una instancia de ferrored ya usa todos los núcleos, así
que por carga suele bastar con una. Separar sirve para aislar: los fallos, la
memoria, los despliegues (cada uno reinicia todos los flujos de su instancia) y
quién entra en cada una.

**Al arrancar la máquina**, con systemd, en `/etc/systemd/system/ferrored.service`:

```ini
[Unit]
Description=Instancias de ferrored
Wants=network-online.target
After=network-online.target

[Service]
User=ferrored
ExecStart=/usr/local/bin/ferrored --instancias /srv/ferrored/instancias.json
Restart=on-failure
# La señal, solo al vigilante: él para las instancias.
KillMode=mixed
TimeoutStopSec=30

[Install]
WantedBy=multi-user.target
```

y después `systemctl enable --now ferrored`; la salida de todas se ve con
`journalctl -u ferrored`.

**Desde varios contenedores de Node-RED**:

1. Una carpeta por contenedor, con su flows.json:
   `docker cp <contenedor>:/data/flows.json riego/flows.json`.
2. Las credenciales no se pueden copiar: Node-RED las cifra en `flows_cred.json`.
   Se escriben otra vez en el diseñador, o llegan por `entorno`.
3. Las variables que se pasaban con `docker run -e` van en `entorno`, y el puerto
   publicado (`-p 1881:1880`) es el de `admin`.
4. Las rutas de los nodos eran las de dentro del contenedor (`/data/…`): hay que
   ponerlas como estén en la máquina. `localhost` ahora es la propia máquina.
5. Se para el contenedor antes de arrancar la instancia: los dos a la vez se
   conectarían a los mismos equipos.

En Windows funciona igual, menos Ctrl-C, que llega también a cada instancia; está
sin probar.

## Nodos soportados

| Nodo       | Soportado                                                                 | Pendiente                                   |
|------------|---------------------------------------------------------------------------|---------------------------------------------|
| `inject`   | una vez al arrancar, intervalo, cron (intervalo entre horas, hora fija, cualquier expresión), propiedades extra | JSONata                                     |
| `debug`    | mensaje completo o una propiedad, activo/inactivo; barra de depuración del editor | JSONata, estado en el editor                |
| `change`   | fijar, buscar y reemplazar (texto, regex u otra propiedad), borrar, mover; sobre `msg`, `flow` y `global` | JSONata                                     |
| `switch`   | `==` `!=` `<` `<=` `>` `>=`, entre, contiene, regex, true/false, null, vacío, tipo, tiene clave, si no | JSONata, valor anterior, reglas de secuencia |
| `delay`    | espera fija y espera según `msg.delay`                                     | límite de ritmo, colas, `msg.reset`/`flush` |
| `split`    | cadenas por texto, por bytes o en trozos de longitud fija; bytes igual; arrays en trozos de `arraySplt`; objetos clave a clave con «copiar la clave a»; modo stream; `msg.parts` como Node-RED: ver [más abajo](#los-nodos-split-y-join) | |
| `join`     | automático (con `msg.parts`, también secuencias anidadas) y manual: cadena, bytes, array, objeto por clave u objeto mezclado, con una propiedad o el mensaje entero; por número de partes, tiempo límite (`msg.restartTimeout`) o `msg.complete`; acumular, `msg.reset`; modo «reduce» con expresiones JSONata: ver [más abajo](#el-modo-reduce-de-join) | |
| `sort`     | un array de cualquier propiedad (por elemento o por expresión JSONata) o una secuencia con `msg.parts` (por una propiedad o por expresión JSONata); ascendente o descendente, como texto o como número (`as_num`): ver [más abajo](#el-nodo-sort) | |
| `range`    | escalar, limitar (`clamp`), dar la vuelta (`roll`) y descartar (`drop`); redondeo, cualquier propiedad; ver [más abajo](#range-trigger-y-filter) | |
| `batch`    | por número de mensajes, con solape y `honourParts`; por intervalo, con `allowEmptySequence`; juntando secuencias por topic; `msg.parts` y `msg.reset`: ver [más abajo](#el-nodo-batch) | |
| `trigger`  | primer y segundo valor de cualquier tipo (también «nada», el payload original o el último mensaje, y plantillas `{{…}}`), espera en ms/s/min/h, alargar con cada mensaje, `msg.delay`, esperar al reset, repetir el primer valor, `msg.reset` y valor de reset, por topic, segunda salida, estado | formatos de fecha (`iso`, `object`), secciones mustache |
| `rbe`      | el nodo «filter»: si cambia (`rbe`, `rbei`), banda muerta (`deadband`, `deadbandEq`) y banda estrecha (`narrowband`, `narrowbandEq`), banda fija o en %, valor inicial, comparar con la última entrada o salida, por topic, cualquier propiedad, `msg.reset` | |
| `xml`      | de texto XML a objeto y al revés, con la misma forma que en Node-RED (`xml2js`): atributos en `$` y texto en `_` (o las claves de `attr` y `chr`), elementos repetidos en arrays; cualquier propiedad; `msg.options` con las opciones de `xml2js`: ver [más abajo](#el-nodo-xml) | espacios de nombres (`xmlns`), `doctype`, `strict: false`, funciones en `msg.options` |
| `function` | JavaScript con QuickJS, `node.linkcall`, `Buffer` y el módulo `fs` dentro de una carpeta: ver [más abajo](#el-nodo-function) | módulos npm y los demás de Node.js |
| `json`     | texto JSON a objeto y al revés (conmutar, siempre texto, siempre objeto), cualquier propiedad, con sangría; bytes leídos como texto UTF-8: ver [más abajo](#los-nodos-json-y-template) | validación con `msg.schema` (JSON Schema) |
| `csv`      | de texto CSV a objetos (uno por mensaje o todos en un array) y de objetos o arrays a CSV; columnas de la plantilla, de la cabecera o de `msg.columns`; separador, final de línea, `skip`, números, textos vacíos y nulos, cabecera de salida (nunca, siempre o una vez hasta `msg.reset`), secuencias con `msg.parts`; los dos intérpretes de Node-RED, `rfc` y el antiguo: ver [más abajo](#el-nodo-csv) | |
| `template` | Mustache (variables, secciones, invertidas, comentarios, delimitadores, `flow.`/`global.`/`env.`) o texto tal cual; salida texto o JSON; resultado en `msg`, `flow` o `global`; plantilla de `msg.template`: ver [más abajo](#los-nodos-json-y-template) | salida YAML, parciales |
| `rhai`     | experimental: como `function`, pero en Rhai; ver [más abajo](#el-nodo-rhai-experimental) | no existe en Node-RED              |
| `catch`    | toda la pestaña, nodos elegidos, mismo grupo, «solo no capturados»         |                                             |
| `status`   | toda la pestaña, nodos elegidos, mismo grupo                               |                                             |
| `complete` | nodos elegidos, `msg.complete.source`                                      | ver [más abajo](#errores-estado-y-parada)   |
| `junction` | completo                                                                   |                                             |
| `link in`  | enlaces desde cualquier pestaña, y destino de un `link call`               |                                             |
| `link out` | a todos los `link in` enlazados, o devolver a quien llamó (`return`)       |                                             |
| `link call` | destino fijo o dinámico (`msg.target`, por id o por nombre), tiempo máximo, llamadas anidadas: ver [más abajo](#los-nodos-link) | |
| `subflow:…` | instancias de un subflujo, también dentro de otros: varias salidas, salida de estado, variables, contexto propio, `catch` y `status` dentro y fuera: ver [más abajo](#subflujos) | variables de tipo `cred` y `jsonata`, subflujos publicados como módulo |
| `memqueue in`, `memqueue out`, `memqueue ack`, `memqueue resend` | una cola en memoria (`memory-queue`) con tamaño máximo y, si se llena, quitar el más viejo o rechazar el nuevo: ver [más abajo](#la-cola-en-memoria) | |
| `cronplus` | varias programaciones cron en un nodo, fijas o que se añaden, paran, arrancan y quitan con mensajes: ver [más abajo](#cronplus) | zona horaria propia, eventos solares y lunares, fechas sueltas, guardar el estado, payload JSONata |
| `file`     | sobrescribir, añadir y borrar; nombre fijo o de `msg`/`env`/`flow`/`global`, salto de línea final, crear directorios, codificación (`none`, `utf8`, `ascii`, `binary`/`latin1`, `ucs2`/`utf-16le`, `base64`, `hex` o según `msg.encoding`): ver [más abajo](#los-nodos-de-ficheros) | el resto de codificaciones de iconv, `fileWorkingDirectory` |
| `file in`  | el fichero entero como texto o bytes, una línea por mensaje o trozos de 64 KiB, con `msg.parts`; `allProps`, `sendError`; las mismas codificaciones que `file` | el resto de codificaciones de iconv, `fileWorkingDirectory` |
| `exec`     | con la feature `exec` (no va por defecto: da acceso al sistema): modos `exec` (con shell) y `spawn` (sin él, la salida según llega); stdout, stderr y código de retorno por sus tres salidas; `addpay`, `append`, `timer`, `oldrc`, `msg.kill` y `msg.pid`: ver [más abajo](#el-nodo-exec) | `execMaxBufferSize` (el tope son 10 MB); Windows |
| `tcp in`   | servidor y cliente; por trozos, por líneas (utf8) o un mensaje al cerrar; buffer, utf8, base64; tope de lo acumulado por conexión (`--tcp-limite`): ver [más abajo](#tcp-y-mqtt); TLS con la feature `tls` | |
| `tcp out`  | cliente, servidor y respuesta a `msg._session` de un `tcp in`; `end`, base64, `msg.reset`; TLS con la feature `tls` | |
| `tcp request` | por tiempo, carácter, nº de bytes, sin respuesta y conexión permanente; host/puerto desde `msg`; tope de lo acumulado por conexión (`--tcp-limite`): ver [más abajo](#tcp-y-mqtt); TLS con la feature `tls` | |
| `http in`  | con la feature `http`: GET, POST, PUT, DELETE y PATCH; rutas con `:parámetro`, `:parámetro?` y `*`; cuerpo JSON, formulario, texto o bytes; `msg.req` con cabeceras, consulta, parámetros y cookies: ver [más abajo](#los-nodos-http) | subida de ficheros (multipart), rutas con expresiones regulares, documento Swagger |
| `http response` | con la feature `http`: código de estado del nodo o de `msg.statusCode`, cabeceras del nodo y de `msg.headers`, `msg.cookies`; objetos como JSON y bytes tal cual | |
| `http request` | con la feature `http`: GET, POST, PUT, DELETE, PATCH, HEAD, OPTIONS y «según msg.method», URL del nodo (con plantillas `{{…}}`) o de `msg.url`, respuesta como texto, bytes u objeto JSON, payload a consulta o cuerpo, formularios `multipart/form-data` con ficheros, cabeceras del nodo y de `msg.headers`, redirecciones, `msg.requestTimeout`, `msg.cookies`, `senderr` (si la petición falla, avisar solo a los `catch`); https con la feature `https`; `tls-config` con las features `https` y `tls` | proxy, autenticación básica/digest/bearer |
| `websocket in` | con la feature `websocket`: servidor (`websocket-listener`) o cliente (`websocket-client`); texto como cadena y binario como bytes, o el mensaje entero (`wholemsg`); `msg._session`; estado con las conexiones: ver [más abajo](#los-nodos-websocket) | |
| `websocket out` | con la feature `websocket`: a todas las conexiones o solo a la de `msg._session`; bytes como binario y lo demás como texto, o el mensaje entero como JSON | |
| `websocket-listener` | con la feature `websocket`: ruta en el servidor de los `http in` (o en el de la API de administración), `wholemsg` | `wss://` (el servidor HTTP no tiene TLS), `webSocketNodeVerifyClient` |
| `websocket-client` | con la feature `websocket`: URL `ws://` o `wss://` (con la feature `tls` y un `tls-config` opcional), `wholemsg`, latido (`hb`), subprotocolos, cabeceras (también de variables de entorno); reconexión cada 3 s | proxy (`http_proxy`) |
| `ui-base`, `ui-page`, `ui-link`, `ui-group`, `ui-theme` | con la feature `panel`: paneles web con páginas, enlaces, grupos y temas de Dashboard 2 de FlowFuse; disposición en rejilla, fija, cuaderno y con pestañas; grupos en una ventana; columnas según el ancho: ver [más abajo](#los-paneles) | iconos, clases CSS |
| `ui-text` | con la feature `panel`: etiqueta y valor (propiedad del mensaje, contexto o texto fijo), disposición, letra, tamaño y color | JSONata |
| `ui-button` | con la feature `panel`: valor al pulsar, al apretar y al soltar, `emulateClick`, icono, colores; ir a una página o abrir una ventana | |
| `ui-switch` | con la feature `panel`: dos valores, `passthru`, enseñar el estado de la entrada (`decouple`), iconos, colores, zona que se pulsa | |
| `ui-slider` | con la feature `panel`: mínimo, máximo, paso, al soltar o mientras se mueve (`outs`), `passthru`, campo de texto, colores | vertical, mínimo mayor que el máximo |
| `ui-dropdown` | con la feature `panel`: una lista de la que se elige una opción o varias (`multiple`), quitar lo elegido, buscar escribiendo, enviar al cambiar o al cerrar (`msgTrigger`), `passthru`, `msg.options` | |
| `ui-radio-group` | con la feature `panel`: opciones a la vista en columnas, `passthru`, `msg.options` | |
| `ui-button-group` | con la feature `panel`: botones con texto, icono y color, valores con tipo, `passthru` | |
| `ui-text-input` | con la feature `panel`: texto, varias líneas, contraseña, correo, número, color, fecha, hora, semana y mes; enviar al salir, con Intro, tras una espera o al borrar; icono, `passthru` | |
| `ui-number-input` | con la feature `panel`: mínimo, máximo, paso, botones de sumar y restar, enviar al salir, con Intro o tras una espera, icono, `passthru` | |
| `ui-form` | con la feature `panel`: campos de texto, varias líneas, contraseña, correo, número, fecha, hora, casilla, interruptor y listas de una o varias opciones; obligatorios, dos columnas, vaciar al enviar, rellenar con `msg.payload` | campos de fichero |
| `ui-table` | con la feature `panel`: añadir o sustituir filas, propiedad que las identifica, columnas elegidas o sacadas de los datos, ordenar, buscar, páginas, elegir una fila o varias, y celdas con fecha, enlace, color, sí o no, barra, minigráfica, botón, número de fila e imagen; fichas en pantallas estrechas | HTML en las celdas (sale como texto) |
| `ui-progress` | con la feature `panel`: barra de 0 a 100 con texto y color | colores de Vuetify como `green-darken-2` |
| `ui-notification` | con la feature `panel`: siete sitios, tiempo y cuenta atrás, cerrar, confirmar, pedir un dato, `msg.show`, una sola pantalla con `msg._client.socketId` | HTML (sale como texto) |
| `ui-spacer` | con la feature `panel`: un hueco en un grupo | |
| `ui-control` | con la feature `panel`: ir a una página, a la siguiente o a la anterior, volver a cargarla, abrir otra dirección, abrir y cerrar ventanas, y enseñar, esconder, habilitar o deshabilitar páginas, pestañas (`pageTabs`), grupos y widgets, con `msg.payload` o con acciones; en todas las pantallas o en la de `msg._client.socketId`; a la salida, cuándo se conecta, se va o cambia de página o de pestaña cada una | sucesos «clients» |
| `ui-event` | con la feature `panel`: `$pageview` y `$pageleave` de cada pantalla, con la página y la consulta de su dirección | |
| `ui-gauge` | con la feature `panel`: medio arco, tres cuartos, ficha, batería y depósito; aguja o relleno, tramos con color y nombre, prefijo, sufijo, unidades | brillo (`styleGlow`), título flotante |
| `ui-led` | con la feature `panel`: una luz con un color para cada valor (texto, número, sí o no, JSON o bytes), redonda o cuadrada, borde, resplandor y texto a un lado; es el de `@flowfuse/node-red-dashboard-2-ui-led` 1.1.1 | |
| `ui-template` | con la feature `panel`: HTML con datos del último mensaje, `v-if`, `v-for`, `:style`, `:class`, `<style>` propio y fotos en el mensaje: ver [más abajo](#html-con-datos-ui-template) | scripts, Vue y Vuetify, `send()`, templates de página, del panel o de estilos |
| `ui-chart` | con la feature `panel`: líneas, áreas apiladas, barras (juntas o apiladas), puntos, tarta, rosquilla e histograma (por tramos o por categorías); eje de tiempo, numérico o de categorías; series por propiedad, texto fijo o JSON; añadir o sustituir, tope por tiempo y por número de puntos | `chartOptions` y `msg.ui_update` (ECharts), formato del eje X, forma de los puntos |
| `mqtt in`  | filtros con `+` y `#`, QoS, salida auto-detect, auto, utf8, buffer, json, base64; con MQTT 5, propiedades del mensaje en `msg` y opciones `nl`, `rap` y `rh`: ver [más abajo](#mqtt-5) | suscripción dinámica (`msg.action`) |
| `mqtt out` | tema, QoS y retain del nodo o de `msg`; buffers, texto y objetos como JSON; con MQTT 5, propiedades del nodo o de `msg` y alias de tema (`msg.topicAlias`) | |
| `mqtt-broker` | MQTT 3.1.1 y 5, usuario y contraseña, keepalive, sesión limpia, mensajes de nacimiento, cierre y última voluntad; con MQTT 5, propiedades de usuario, duración de la sesión, propiedades de los mensajes fijos y alias de tema en ambos sentidos; una conexión compartida por todos sus nodos; TLS (`usetls` o `mqtts://`) con la feature `tls`; websockets (`ws://` o `wss://` en el broker) con la feature `websocket` | MQTT 3.1 (`protocolVersion` 3 o modo de compatibilidad: falla al desplegar), conexión manual, proxy para websockets |
| `tls-config` | con la feature `tls`, para los nodos TCP, MQTT y `websocket-client` (y `http request` con `https`): certificado, clave y CA en ficheros o subidos desde el editor, `servername`, `verifyservercert`, `alpnprotocol`: ver [más abajo](#tls) | claves privadas cifradas con frase de paso |
| `OpcUa-Client` | leer, escribir, suscribirse (también con banda muerta y a eventos), explorar, lecturas y escrituras múltiples, atributos, métodos, historial, registrar nodos, reconocer alarmas, leer y escribir ficheros, estructuras (ExtensionObject), conectar y desconectar, rutas `br=`: ver [más abajo](#los-nodos-opc-ua) | `msg.OpcUaEndpoint`, estructuras en `writemultiple` |
| `OpcUa-Item` | completo                                                                 |                                             |
| `OpcUa-Endpoint` | sin seguridad o con firma/cifrado; anónimo, usuario y contraseña o certificado de usuario |                                  |
| `MSSQL`    | consultas y sentencias con parámetros, procedimientos almacenados, parámetros de salida, varios conjuntos de resultados, plantillas `{{…}}`: ver [más abajo](#sql-server) | modo `bulk`, TVP, `msg.sqlInfo` (PRINT) |
| `MSSQL-CN` | SQL Server con usuario y contraseña, pool de conexiones, cifrado, instancias con nombre, variables de entorno `{{…}}` | autenticación de Windows |

Tipos de valor admitidos: `str`, `num`, `bool`, `json`, `bin`, `date`, `msg`,
`env`, `flow` y `global` (también con almacén: `#:(file)::clave`).

Lo que no está soportado se detecta al desplegar, no a medias:

- Un **tipo de nodo desconocido** se ignora con un aviso y el resto del flujo arranca.
- Una **opción no soportada en un nodo conocido** aborta el despliegue con un
  error que dice qué nodo y qué regla.

## El nodo function

El código se ejecuta con [QuickJS](https://github.com/quickjs-ng/quickjs) a
través de `rquickjs`: JavaScript moderno, con `async`/`await`, pero sin
las API de Node.js. Cada nodo tiene su propio motor, aislado de los demás.

Disponible dentro de la función:

| | |
|---|---|
| `msg`, `return` | devolver un mensaje, `null`, o un array con una posición por salida (cada una un mensaje, varios o `null`) |
| `node.send(...)` | igual que `return`, también después de un `await` o desde un temporizador |
| `node.log/warn/debug/trace`, `console.*` | van al log del runtime (stderr) |
| `node.error(error, msg)` | con `msg`, lo reciben los nodos `catch`; sin él, va al log |
| `node.status(...)` | lo reciben los nodos `status` |
| `await node.linkcall(destino, msg, opciones)` | llama a un `link in` y espera la respuesta: ver [más abajo](#llamar-a-otros-flujos) |
| `node.id`, `node.name`, `node.outputCount` | |
| `context`, `flow`, `global` | `get(clave)`, `set(clave, valor)`, `keys()`, como en Node-RED: con almacén (`get(clave, "file")`), varias claves a la vez (`get(["a", "b"])`) o callback (`get(clave, (err, valor) => …)`); la clave admite rutas (`a.b[0]`) |
| `env.get(nombre)` | variables del [subflujo](#subflujos) en el que está, de la [pestaña](#variables-de-la-pestaña) y de entorno del proceso |
| `setTimeout`, `setInterval` y sus `clear…` | siguen vivos entre mensaje y mensaje |
| `RED.util.cloneMessage` | |
| `Buffer` | los bytes de los mensajes ya lo son: ver más abajo |
| `fs` | con `--function-fs <carpeta>`, y solo dentro de ella: ver [más abajo](#leer-y-escribir-ficheros) |
| `toLocaleString`, `toLocaleDateString`, `toLocaleTimeString` de las fechas | con idioma y zona horaria: ver [más abajo](#fechas-con-idioma-y-zona-horaria) |
| `TextEncoder`, `TextDecoder` | solo UTF-8: para pasar de texto a bytes y al revés |
| Pestaña «Al iniciar» | se ejecuta antes del primer mensaje |
| Pestaña «Al parar» | se ejecuta en la parada ordenada (Ctrl-C), con 10 s de margen |
| Tiempo máximo | corta tanto esperas asíncronas como bucles infinitos |
| Límite de memoria | 256 MiB por nodo; se cambia con `--memoria-function`: ver [más abajo](#límite-de-memoria) |

Diferencias con Node-RED que conviene conocer:

- **`Buffer`** es, como en Node.js, una subclase de `Uint8Array`: los bytes de un
  mensaje o del contexto llegan ya como `Buffer`, y un `Buffer`, `Uint8Array` o
  `ArrayBuffer` que la función envíe o guarde sale como bytes. Tiene
  `Buffer.from`, `alloc`, `concat`, `isBuffer`, `byteLength` y `compare`, y
  `toString`, `toJSON`, `slice`, `subarray`, `equals`, `compare`, `copy`,
  `fill`, `indexOf`, `lastIndexOf`, `includes`, `write` y las lecturas y
  escrituras de números (`readUInt16LE`, `writeFloatBE`…). Codificaciones:
  `utf8`, `base64`, `base64url`, `hex`, `latin1`, `ascii` y `utf16le`. Faltan
  `swap16`, `swap32`, `swap64`, `transcode`, `Blob` y `File`. Los errores
  tienen el mismo `code` que en Node.js, con el texto en español.
- **Los mensajes y el contexto se copian al cruzar**, con las reglas de
  `JSON.stringify` para todo lo que no sea binario: `undefined` y las
  funciones se omiten, `Date` pasa a texto y `NaN` a `null`. Una estructura
  circular o un `BigInt` son un error.
- **El contexto devuelve copias.** Modificar un objeto leído con `get` no
  cambia lo guardado hasta hacer `set`. Ver [Contexto](#contexto).
- **No hay `require`, `fetch` ni módulos de npm.** Usarlos lanza un
  `ReferenceError` normal. De los módulos que se piden en la pestaña
  «Configuración» (`libs`) solo existe [`fs`](#leer-y-escribir-ficheros); con
  cualquier otro, el flujo no se despliega.
- **`node.done()` no hace nada**: el mensaje se da por completado cuando la
  función termina, no cuando se llama a `done`.
- **Un error descarta el mensaje** y llega a los nodos `catch` con su número
  de línea (o al log, si no hay ninguno); el nodo sigue con el siguiente.
- Sin tiempo máximo configurado, un bucle infinito síncrono bloquea ese nodo
  para siempre (y uno de los hilos del runtime).

### Llamar a otros flujos

`node.linkcall(destino, msg, opciones)` hace desde el código lo que el nodo
[`link call`](#los-nodos-link), como en Node-RED 5 (en la 4 no existe):

```js
try {
    const respuesta = await node.linkcall("a fahrenheit", { payload: 20 }, { timeout: 2000 });
    msg.payload = respuesta.payload;
} catch (error) {
    node.warn(error.message);   // «timeout», por ejemplo
}
return msg;
```

- **Destino**: un texto con el id o el nombre de un `link in`, que se busca como
  en un `link call` dinámico. Los deshabilitados no cuentan.
- **Opciones**: `timeout`, en milisegundos (5000 si falta o es 0), y `clone`.
- **Respuesta**: una promesa con el mensaje que devuelva un `link out` en modo
  «return». Se pueden hacer varias llamadas a la vez (`Promise.all`), llamar
  desde un temporizador y anidar llamadas, también mezcladas con `link call`.
- **Errores**: un destino que no vale o no existe, un mensaje que no es un
  objeto y el tiempo agotado (`timeout`) rechazan la promesa. Si la función no
  lo captura, falla y el error llega a `catch`.
- Una respuesta tardía, o la segunda de la misma llamada, se ignora.
- Solo existe en el código que recibe mensajes, no en «Al iniciar» ni «Al
  parar», igual que en Node-RED.

Diferencias con Node-RED:

- **El nodo no atiende otro mensaje mientras espera**; en Node-RED se mezclan.
  Un flujo llamado que vuelva a pasar por el mismo `function` no recibe
  respuesta hasta que se agota el tiempo.
- **`clone: false` no cambia nada**: el mensaje siempre se copia, y el de quien
  llama queda como estaba. En Node-RED ese mismo objeto es el que recorre el
  flujo llamado, que lo modifica; aquí los cambios se leen en la respuesta.
- **Sin `await`, `return` ni `.catch`**, el error de una llamada va al log, no
  a `catch`, y el flujo sigue: ver
  [promesas rechazadas](#promesas-rechazadas-sin-capturar).
- El tiempo máximo cuenta también lo que el mensaje tarda en entrar en el
  destino, si tiene la cola llena.
- Un array como mensaje es un error.
- Al parar, las llamadas pendientes se rechazan, para que «Al parar» no se
  quede esperándolas. Si el motor se rehace por
  [falta de memoria](#límite-de-memoria), se olvidan.

### Leer y escribir ficheros

Un `function` que pide el módulo `fs` (en `flows.json`,
`"libs": [{"var": "fs", "module": "fs"}]`; vale también `node:fs` y otro nombre
de variable) lo tiene si se arranca con `--function-fs <carpeta>`, y solo dentro
de esa carpeta, que ya tiene que existir. Sin la opción, el flujo no se despliega
y el error dice cuál falta.

```sh
ferrored --function-fs /var/lib/ferrored mis-flujos.json
```

```js
const cola = "/var/lib/ferrored/cola";
fs.mkdirSync(cola, { recursive: true });
fs.writeFileSync(`${cola}/${msg._msgid}.tmp`, msg.payload);
fs.renameSync(`${cola}/${msg._msgid}.tmp`, `${cola}/${msg._msgid}.jpg`);
```

Hay `readFileSync` (sin codificación, un `Buffer`), `writeFileSync` y
`appendFileSync` (`encoding`, `mode`, `flush` y `flag` con `w`, `wx`, `a` o
`ax`), `mkdirSync` (`recursive`, `mode`), `readdirSync` (solo nombres),
`renameSync`, `unlinkSync`, `existsSync` y `statSync`. Se comportan como en
Node.js, y sus errores llevan `code` (`ENOENT`, `EEXIST`…), `errno`, `syscall` y
`path`, con el texto en español. Usar cualquier otra cosa de `fs` es un error que
lo dice.

- **Ninguna ruta sale de la carpeta**: ni con `..`, ni con una ruta absoluta, ni
  a través de un enlace simbólico, esté en el tramo que esté. Es un error
  `EACCES`; para `existsSync`, no existe. Un enlace que lleva a otro sitio de la
  misma carpeta sí funciona.
- **Las rutas relativas parten de esa carpeta**, no de donde se arrancó
  ferrored, que es lo que hace Node.js. Las absolutas son las normales del
  sistema.
- Lo que no puede evitar: un enlace duro a un fichero de fuera (no se distingue
  del original), ni que otro proceso con permiso sobre la carpeta monte o mueva
  cosas. La carpeta no debería compartirse con nadie en quien no se confíe.
- **Son operaciones síncronas**: el nodo espera al disco, pero los demás siguen.
  Con `--hilos 1` no hay otro hilo y se para todo mientras dura la operación;
  también los temporizadores y la red.
- Un fichero mayor que el [límite de memoria](#límite-de-memoria) del nodo da
  `ERR_FS_FILE_TOO_LARGE` sin llegar a leerse.
- Solo hay ficheros corrientes: una tubería o un dispositivo dan `EINVAL`.
- No está en Windows: la opción da un error al arrancar.

### Fechas con idioma y zona horaria

`toLocaleString`, `toLocaleDateString` y `toLocaleTimeString` de `Date` escriben
lo mismo que en Node.js:

```js
const ahora = new Date();
ahora.toLocaleString("es-ES", { hour12: false, timeZone: "Europe/Madrid" });   // 31/12/2025, 13:00:00
ahora.toLocaleDateString("ca", { dateStyle: "full" });                         // dimecres, 31 de desembre del 2025
```

- **Idiomas**: español, catalán, francés, alemán, italiano, inglés (`en-US` y
  `en-GB`) y portugués (`pt-BR` y `pt-PT`). Los demás países de cada lengua se
  escriben como el principal (`es-MX` como `es`; `en-*` como `en-GB`). Un idioma
  sin soporte, o no decir ninguno, es `en-US`; en Node.js, sin idioma vale el del
  sistema.
- **Opciones**: `timeZone`, `hour12`, `hourCycle`, `dateStyle`, `timeStyle`,
  `weekday`, `year`, `month`, `day`, `hour`, `minute`, `second`,
  `fractionalSecondDigits` y `timeZoneName`. Un valor que no vale es un
  `RangeError`. `era`, `dayPeriod`, `calendar` y `numberingSystem` no hacen nada.
- **Zonas horarias**: los nombres de IANA (`Europe/Madrid`), con su cambio de
  hora, y desfases (`+02:00`). Una que no existe es un `RangeError`. Salen de
  las del sistema (`/usr/share/zoneinfo`) y, donde no están, de las que lleva
  ferrored dentro.
- **`timeZoneName`** pone el nombre de UTC y de las zonas de Europa occidental,
  central y oriental, y en inglés también el de las de Estados Unidos; las demás
  salen como desfase (`GMT-3`).
- Alguna mezcla rara no sale igual, como pedir el día con dos cifras y el mes
  sin rellenar.
- **No hay `Intl`**, ni `toLocaleString` con idioma en los números.

### Promesas rechazadas sin capturar

Si el código deja una promesa rechazada sin `await`, `return` ni `.catch` (un
`node.linkcall(...)` suelto que falla, una función `async` que lanza), es un
error del nodo: `promesa rechazada sin capturar: …`, en el log y en la barra de
depuración, con la línea si se conoce. No llega a `catch`, porque no se sabe de
qué mensaje es, y el mensaje sigue su camino. En Node-RED también queda en el
log, pero termina el proceso.

Como en Node.js, el aviso sale cuando acaban las microtareas: poner el `.catch`
más tarde, por ejemplo tras esperar a otra llamada, no lo evita. Para lanzar
varias a la vez, `Promise.all` o `Promise.allSettled`.

### Límite de memoria

El motor de cada nodo `function` puede ocupar 256 MiB como mucho, para que un
array que crece sin fin no se lleve por delante todo el proceso (en Node-RED,
Node.js entero se cae). El límite es una opción del runtime, no un campo del
nodo: Node-RED no tiene nada parecido, y su editor borraría al desplegar un
campo que no conoce. Se cambia con `--memoria-function <MiB>` (0, sin límite),
vale para cada nodo por separado y, desde Rust, está en
`nodes::function::FunctionSettings`.

Al superarlo:

- El mensaje en curso da un error (`la función ha superado el límite de memoria
  de 256 MiB`) que llega a los nodos `catch`, y el nodo sigue con el siguiente.
  Un `try`/`catch` dentro de la función no lo captura. Si pasa en un
  temporizador, sin mensaje en curso, el error va al log.
- Si después de recoger la basura el motor sigue ocupando más de la cuarta
  parte del límite (porque la función guarda datos en variables globales de
  JavaScript, por ejemplo), se rehace: **se pierden esas variables, los
  temporizadores vivos y las llamadas pendientes de `node.linkcall`**, con un
  aviso en el log, y se vuelve a ejecutar la pestaña «Al iniciar», que es donde
  conviene crear los temporizadores fijos. «Al parar» no se ejecuta en ese
  momento. El contexto (`context`, `flow`, `global`) se conserva siempre.
- Si no hace falta rehacerlo, los temporizadores siguen vivos.

Cuenta lo que vive dentro del motor, incluida la copia del mensaje que se está
procesando, pero no los mensajes ya enviados ni lo guardado en el contexto. Se
mira cada cierto número de instrucciones, al enviar y al acabar, así que por un
momento puede llegar hasta el doble; una sola reserva mayor que el límite falla
en el acto. Lo único que no se corta bien es un `eval` o `new Function` con un
código tan enorme que compilarlo no quepa: el compilador de QuickJS no sabe
quedarse sin memoria y se cae el proceso.

## El nodo rhai (experimental)

Un nodo propio de ferrored, sin equivalente en Node-RED, para comparar con
`function`. El código es [Rhai](https://rhai.rs), un lenguaje de scripting
hecho en Rust: no hay motor de JavaScript y los valores pasan del mensaje al
script sin convertirse a objetos de JS. En flows.json es un nodo de tipo
`rhai` con los mismos campos que `function` (`func`, `initialize`,
`finalize`, `outputs`, `timeout`).

```rhai
let n = (context.get("n") ?? 0) + 1;
context.set("n", n);
if msg.payload == () { return (); }      // no envía nada
node.send(#{payload: `aviso ${n}`});     // sale ya, por la primera salida
msg.payload = msg.payload * 2;
[msg, ()]                                // una posición por salida
```

- Ve `msg`, `node` (`send`, `log`, `warn`, `error`, `status`, `id`, `name`,
  `outputCount`), `context`, `flow`, `global` (`get`, `set`, `keys`, con el
  almacén como último argumento opcional: `flow.get("n", "file")`) y
  `env.get`. Guardar `()` en el contexto borra la clave.
- Lo que devuelve (con `return` o como última expresión) se envía igual que
  en `function`; `()` hace el papel de `null`.
- Los bytes son un `Blob` de Rhai (`msg.payload.len()`, `push`, índices).
- Diferencias con JavaScript: los enteros son enteros (`7 / 2` da 3) y las
  claves de los objetos salen ordenadas alfabéticamente.
- No hay temporizadores ni `await`: el script se ejecuta de principio a fin.
- Con `timeout`, un bucle infinito se corta y el mensaje da error.

En la prueba de carga (`cargo run --release --example carga -- 10000 rhai`)
va entre 2 y 4 veces más rápido que `function` con el mismo trabajo.

## Los nodos json y template

Se configuran igual que en Node-RED (4.x) y se leen los mismos campos de
flows.json: `property`, `action` y `pretty` en `json`; `field`, `fieldType`,
`syntax`, `template` y `output` en `template` (`format` solo elige el
resaltado del editor y no cambia nada).

`json` convierte una cadena (o unos bytes, leídos como texto UTF-8) en objeto
y un objeto, array, número, booleano o `null` en texto JSON; si la propiedad
no existe, el mensaje sigue igual. Un JSON mal formado es un error que llega
a los nodos `catch` con el mensaje tal como entró.

`template` usa un motor Mustache propio que se comporta como mustache.js, la
librería de Node-RED: `{{x}}` con escape HTML, `{{{x}}}` y `{{& x}}` sin él,
secciones `{{#x}}…{{/x}}` sobre listas, objetos y booleanos, secciones
invertidas `{{^x}}`, comentarios `{{! …}}`, cambio de delimitadores
`{{=<% %>=}}`, rutas con puntos (`{{payload.lineas.length}}`) y `{{.}}`. Las
claves se buscan en el mensaje y, si no están, en `flow.clave`,
`global.clave` (o con almacén, `flow[file].clave`) y `env.VARIABLE`. Con la
salida «JSON», las cadenas del mensaje se escapan para caber dentro de un
literal JSON y el resultado se convierte en objeto. Si el nodo no tiene
plantilla, se usa la de `msg.template`.

Diferencias con Node-RED:

- `json`: la validación con `msg.schema` (JSON Schema, con ajv en Node-RED)
  no está soportada: si llega un `msg.schema`, el nodo da un error que llega a
  `catch` en lugar de validar. Los textos de error de JSON mal formado no son
  los de JavaScript (`JSON no válido: …`). Los números enteros guardados como
  decimales (`2.0`) se escriben `2`, como en JavaScript, pero los muy grandes
  o muy pequeños no usan su misma notación exponencial (`1e21` en vez de
  `1e+21`).
- `template`: la salida YAML no está soportada y falla al desplegar. Los
  parciales (`{{> nombre}}`) no pintan nada, igual que en Node-RED, que no
  define ninguno. Una plantilla del nodo mal formada (una sección sin cerrar)
  falla al desplegar en vez de dar un error con cada mensaje; la que llega en
  `msg.template` sí da el error con el mensaje, que llega a `catch`. `env.`
  solo ve las variables de entorno del proceso (no las de la pestaña ni las
  de Node-RED como `NR_NODE_ID`). Las claves de `flow.`/`global.` se leen al
  pintar, no antes, así que una que solo aparece en un comentario o en una
  sección que no se pinta no da error aunque su almacén no exista. Los
  valores se convierten a texto como en JavaScript (`[object Object]` para
  objetos, listas separadas por comas, bytes como su texto UTF-8).

## El nodo xml

`xml` usa los mismos campos que el del núcleo de Node-RED 5.x (`70-XML.js`) y
da y espera la misma forma de objeto que `xml2js`:

```
<sala nombre="norte"><t>21.5</t><t>22</t></sala>
{"sala": {"$": {"nombre": "norte"}, "t": ["21.5", "22"]}}
```

Un texto se convierte en objeto y un objeto o un array, en texto. Las
opciones de `msg.options` que se admiten son:

- al leer: `attrkey`, `charkey`, `explicitArray`, `explicitRoot`,
  `explicitCharkey`, `mergeAttrs`, `ignoreAttrs`, `trim`, `normalize`,
  `normalizeTags`, `emptyTag`, `explicitChildren`, `childkey`,
  `preserveChildrenOrder`, `charsAsChildren` e `includeWhiteChars`;
- al escribir: `attrkey`, `charkey`, `rootName`, `headless`, `cdata`,
  `xmldec` (`version`, `encoding`, `standalone`) y `renderOpts` (`pretty`,
  `indent`, `newline`, `allowEmpty`).

Cualquier otra es un error que llega al `catch`: no se ignora. Como en
Node-RED, `attr` y `chr` solo se usan al leer; al escribir valen las de
`msg.options`.

El XML que llega puede ser hostil: las entidades que declare el documento
(`<!ENTITY …>`) no se resuelven y usarlas es un error (igual que en Node-RED),
nunca se lee un fichero externo, y se admiten como mucho 256 elementos
anidados, al leer y al escribir.

Se ha contrastado con el nodo original con miles de documentos y objetos
aleatorios, también mal formados. Diferencias con Node-RED:

- El límite de 256 niveles; Node-RED no tiene.
- Aquí se rechaza más XML mal formado: `<!cosa>`, `< a>`, `</ a>`, un CDATA mal
  escrito o un `<!DOCTYPE` sin cerrar (con el que Node-RED da `null`). En
  cambio, no se revisa lo que hay dentro del `<!DOCTYPE …>`.
- Un elemento o atributo que se llama como la clave del texto (`<_>`) es un
  error: en Node-RED se mezcla con el texto.
- Al escribir, un objeto donde va un texto es un error (Node-RED escribe
  `[object Object]`), y también las claves especiales de `xmlbuilder` (`#text`,
  `#cdata`, `#comment`, `#raw`, `?…`).
- Con `cdata`, los `]]>` de un texto se parten todos bien, y un elemento
  `<cdata>` no se confunde con una sección CDATA.
- `emptyTag: null` funciona (Node-RED se queda colgado).
- Unos bytes o un nulo en la propiedad van al `catch`.
- Con un número o un booleano, el aviso va al log.

## El nodo csv

`csv` usa los mismos campos que el del núcleo de Node-RED 5.x (`70-CSV.js`) y,
como él, tiene dos intérpretes: el de la RFC 4180 (`spec: "rfc"`, el de los
nodos nuevos) y el antiguo (sin `spec`, el de los flujos anteriores a Node-RED
4), que conserva sus rarezas para que esos flujos sigan igual.

- **De CSV a objetos**: cada fila es un objeto con las columnas de la
  plantilla (`temp`), de la primera línea (`hdrin`) o, si no hay, `col1`,
  `col2`… Sale un mensaje por fila, con su `msg.parts`, o uno solo con todas
  (`multi: "mult"`). Si las líneas llegan una a una con `msg.parts` (de un
  `split` o de `file in`), la cabecera es la primera y, con `mult`, el array
  sale con la última. `msg.columns` lleva los nombres de las columnas.
- **De objetos a CSV**: un objeto, un array de objetos o de arrays, o un array
  de valores sueltos (una fila). Las columnas son las de la plantilla, las de
  `msg.columns` o las claves del primer objeto.

Está hecho a mano, sin crate: los de CSV no reproducen cómo trata Node-RED las
comillas fuera de sitio, los finales de línea sueltos o las celdas vacías. Se
ha contrastado con el nodo original con decenas de miles de casos aleatorios.

De lo que hace Node-RED, y aquí también, conviene saber que:

- con `rfc`, `skip` cuenta cada `\r\n` como dos líneas;
- con `rfc`, unas comillas mal puestas en la cabecera son un error, pero en
  los datos se admiten;
- un separador de más de un carácter solo sirve para escribir CSV;
- si no se saben las columnas, en la primera fila se omiten las celdas que son
  objetos o nulas.

Diferencias con Node-RED:

- Una plantilla de columnas mal formada (con `rfc`) o un valor de `spec`,
  `hdrout`, `multi` o `skip` que no existe fallan al desplegar.
- Unos bytes en `msg.payload` van al `catch` (Node-RED los convierte en una
  fila con un número por byte), igual que un payload o una fila nulos y, si
  las filas son objetos, una que no lo sea. En una celda, los bytes son su
  texto UTF-8.
- Un número demasiado grande (`1e999`) o `Infinity` se queda en texto.
- Con la cabecera de salida «una vez», solo cuenta como enviada si el
  mensaje no da error.
- En el intérprete antiguo, la plantilla de columnas se separa siempre por
  comas; Node-RED puede usar el separador de los datos después de leer una
  cabecera.
- Una secuencia sin `msg.parts.count` sigue sin él (Node-RED pone `NaN`).
- Los avisos (faltan las columnas, comillas sin cerrar, y con el intérprete
  antiguo un payload que no se puede convertir) van al log.

## Contexto

Como en Node-RED, cada nodo tiene su contexto propio (`context`), los nodos
de una misma pestaña comparten el de flujo (`flow`) y todos comparten el
`global`. Se usa desde `function`, `rhai`, `change` (fijar, mover, borrar y
reemplazar en `flow.` y `global.`), `switch` (como propiedad a evaluar o como
valor de una regla), `inject` (como valor de una propiedad) y `template`
(`{{flow.clave}}` en la plantilla y como destino del resultado).

En un [subflujo](#subflujos), `flow` es de cada instancia, y `$parent.clave` es la
clave del flujo que la contiene (`$parent.$parent.clave`, un nivel más). En una
pestaña, que no está dentro de nada, leer con `$parent.` no encuentra nada y
escribir no hace nada, como en Node-RED.

**Almacenes.** Sin opciones, todo vive en memoria y se pierde al parar. Con
`--contexto fichero.json` el almacén predeterminado pasa a ser `file`, que
guarda en ese fichero cada 30 s y al parar (Ctrl-C o SIGTERM), y lo vuelve a
cargar al arrancar; `memory` sigue disponible para lo que no haga falta
guardar. Para elegir almacén se usa la sintaxis de Node-RED:
`#:(memory)::clave` en `change`, `switch` e `inject`, y el argumento extra en
`function` y `rhai`. Los bytes se guardan como `{"type": "Buffer", "data":
[...]}` y se recuperan como bytes.

Desde Rust se pueden añadir almacenes propios implementando el trait
`ContextStorage` y pasándolos con `Runtime::start_with_context`.

Diferencias con Node-RED:

- Node-RED ejecuta todo en un solo hilo, así que un `get` seguido de un `set`
  nunca se cruza con otro nodo. Aquí los nodos van en paralelo: un nodo
  procesa sus mensajes de uno en uno, pero dos nodos distintos que
  incrementen la misma clave de `flow` o `global` a la vez pueden pisarse.

## Programar inject

`inject` entiende los tres modos de repetición del editor de Node-RED:

| En el editor | En flows.json |
|---|---|
| intervalo | `"repeat": "30"` (segundos) |
| intervalo entre horas | `"crontab": "*/10 9-17 * * 1,2,3,4,5"` |
| a una hora concreta | `"crontab": "30 08 * * 1,2,3,4,5"` |

El `crontab` admite cualquier expresión cron de 5 campos, o de 6 con los
segundos delante (`*/5 * * * * *`), y se evalúa con la hora local del
sistema (con [croner](https://crates.io/crates/croner)). Si hay `repeat` y
`crontab` a la vez, manda `repeat`, como en Node-RED. Con «inyectar una vez
al arrancar», ese primer disparo va antes y la repetición empieza después.
Si el reloj del sistema cambia o el equipo se suspende, no se repiten ni se
recuperan los disparos perdidos: se sigue con el siguiente.

## Variables de entorno

Como en Node-RED, un campo de un nodo que sea entero `${NOMBRE}` (o `$(NOMBRE)`)
se cambia al desplegar por el valor de esa variable de entorno; si no existe, se
queda como está. Vale en cualquier nodo, también en los de configuración, en las
credenciales y dentro de listas y reglas. En los campos con tipo, `env` lee una variable al usarla:
su nombre a secas o un texto con varias, `http://${HOST}:${PUERTO}/`.

Se busca primero en el [subflujo](#subflujos) en el que esté el nodo, después en
la pestaña y al final en el proceso.

### Variables de la pestaña

Las variables que se ponen en las propiedades de una pestaña las ven sus nodos y
los subflujos que contiene, y otra pestaña puede tener las suyas con los mismos
nombres. Se leen con `env.get("NOMBRE")` en `function` y `rhai` (también en «Al
iniciar» y «Al parar»), `{{env.NOMBRE}}` en `template`, el tipo `env` y
`${NOMBRE}` en cualquier campo. Desde un subflujo, `$parent.NOMBRE` se salta las
del propio subflujo. Van de serie `NR_FLOW_NAME` y `NR_FLOW_ID`, el nombre y el
id de la pestaña.

Tipos: texto, número, booleano, JSON, buffer, otra variable y credencial
(`cred`). Con cualquier otro (`jsonata`), o con un valor que no se entiende, el
despliegue falla y dice en qué pestaña y qué variable.

El valor de una credencial no está en `env`, sino en las `credentials` de la
pestaña:

```json
{"id": "…", "type": "tab", "label": "Línea 1",
 "env": [{"name": "CLAVE_API", "type": "cred"}],
 "credentials": {"CLAVE_API": "…"}}
```

La API de administración no lo devuelve nunca, solo si hay uno puesto
(`has_CLAVE_API`), y al borrar la variable, cambiarle el nombre o el tipo, el
valor viejo se quita de flows.json. Con `flows_cred.json` de Node-RED, hay que
volver a escribirlo.

Diferencia con Node-RED: una credencial sin valor se busca en el proceso, así que
la clave puede llegar en una variable de entorno (`CLAVE_API=… ferrored
flows.json`) sin guardarla en ningún fichero. En Node-RED queda sin definir.

Las variables que Node-RED deja poner en un grupo o en los ajustes globales
(`global-config`) no se leen todavía, ni las `NR_NODE_…` y `NR_GROUP_…`.

## Subflujos

Un subflujo se comporta como en Node-RED (5.0.10). Al desplegar, cada instancia
recibe su propia copia de los nodos de la plantilla, con el id
`<instancia>-<nodo>`: no comparten ni `context` ni `flow`. Una plantilla que no
se usa no se ejecuta, y no importa si tiene algo mal configurado.

- **Entrada y salidas**: una entrada o ninguna, y las salidas que hagan falta.
  Los cables, los `junction` y los nodos link de dentro son de cada instancia.
- **Variables** (`env`): la plantilla pone su valor por defecto y la instancia lo
  cambia. Tipos: texto, número, booleano, JSON, bytes, fecha, otra variable
  (`env`) y nodos de configuración (`conf-type`, `ui-group`…). Se leen con
  `env.get("NOMBRE")` en `function` y `rhai` (también en «Al iniciar»),
  `{{env.NOMBRE}}` en `template`, el tipo `env` y `${NOMBRE}` en cualquier campo:
  así un `ui-text` de dentro elige su grupo del panel con `"group": "${GRUPO}"`.
  `$parent.NOMBRE` se salta las del propio subflujo.
- **De serie** están `NR_SUBFLOW_NAME` y `NR_SUBFLOW_ID` (el nombre y el id de la
  instancia) y `NR_SUBFLOW_PATH` (por dónde se llega: `pestaña/instancia`).
- **Contexto**: `flow` es de la instancia; `flow.get("$parent.clave")`, del flujo que
  la contiene.
- **Errores y estados**: `catch`, `status` y `complete` dentro escuchan a los nodos
  de su instancia. Lo que ningún `catch` o `status` de dentro recoge sube al flujo
  de fuera, donde lo reciben los que escuchan a la instancia o a todo;
  `msg.error.source` dice qué nodo de dentro fue. Si la plantilla tiene salida
  de estado, el estado de la instancia es lo que llegue a ella, y los de dentro no suben.
- **Dentro de otros**: sin límite de niveles. Uno que se contiene a sí mismo, o
  más de 100 000 nodos en total, falla al desplegar.

Si un nodo de dentro está mal configurado, el error dice cuál es, de qué
subflujo y en qué instancia, y el editor y el diseñador señalan esa instancia;
en el diseñador, el aviso también lo abre.

Diferencias con Node-RED:

- Una variable con un valor que no se entiende (un número o un JSON mal escrito)
  o de tipo `cred` o `jsonata` falla al desplegar. `cred` sí vale en las
  [variables de la pestaña](#variables-de-la-pestaña).
- `${NOMBRE}` en un campo de tipo texto da un texto, aunque la variable sea un
  número.
- En la salida de estado, un mensaje que no es un estado ni un texto se enseña
  como JSON, recortado a 32 caracteres.

## Los nodos link

`link in`, `link out` y `link call` leen los mismos campos que los del núcleo
de Node-RED (5.0.12). Un `link out` en modo enlace es un cable más, aunque el
`link in` esté en otra pestaña, y basta con que el enlace esté guardado en uno
de los dos extremos.

`link call` manda el mensaje a un `link in` y saca por su salida lo que un
`link out` en modo «return» devuelva. Quién llamó viaja en `msg._linkSource`,
que es una pila: un flujo llamado puede llamar a otro. Una función del camino
que construya un mensaje nuevo tiene que conservar esa propiedad, igual que en
Node-RED.

- **Destino dinámico.** `msg.target` es el id o el nombre de un `link in`.
  Primero se busca por id; después, por nombre en la pestaña del `link call` (o
  en su instancia de subflujo) y, si allí no hay exactamente uno, en todas las
  pestañas, sin mirar dentro de los subflujos. Si no existe o el nombre se repite,
  el error va a `catch`.
- **Sin respuesta** en el tiempo máximo (30 s si no se indica), `catch` recibe
  el mensaje como entró con el error `timeout`. Una respuesta que llega tarde, o
  la segunda de una misma llamada, sale igualmente por la salida.
- **No espera en fila**: mientras una llamada está pendiente se atienden las
  siguientes, y las respuestas salen en el orden en que llegan.
- **`complete`** se dispara cuando llega la respuesta, y con ella, no cuando
  entra el mensaje. No se dispara si se agota el tiempo.

Diferencias con Node-RED:

- El tiempo máximo cuenta también lo que el mensaje tarda en entrar en el
  destino si este tiene la cola llena (en Node-RED las colas no se llenan). Si
  se agota ahí, el mensaje no llega a entrar.
- Con 256 respuestas sin entregar porque lo que va detrás es lento, `link call`
  deja de aceptar mensajes hasta que salgan.
- Un tiempo máximo que no es un número, es negativo o pasa de 2 147 483 s falla
  al desplegar; Node-RED usa 30 s o caduca en el acto. También falla un `mode` o
  un `linkType` desconocido.
- El error `timeout` no añade al mensaje un `_linkSource` vacío.

## La cola en memoria

`memory-queue` (la cola, un nodo de configuración) y `memqueue in`, `memqueue out`,
`memqueue ack` y `memqueue resend` leen los campos de
[node-red-contrib-memory-queue](https://flows.nodered.org/node/node-red-contrib-memory-queue)
3.0.0 y hacen lo mismo:

- **`memqueue in`** guarda una copia del mensaje y lo reenvía por su salida, quepa o no.
- **`memqueue out`** saca el primero y espera. Si hay varios, sale por todos.
- **`memqueue ack`** quita el primero y saca el siguiente. Con la cola vacía no hace
  nada. Le vale cualquier mensaje: no mira cuál es.
- **`memqueue resend`** vuelve a sacar el primero sin quitarlo.
- **Llena** (`size`; vacío o 0, sin límite): con `discard` cae el más viejo; sin él,
  el nuevo no entra y el estado del `memqueue in` es «queue full».

Conviene saber que con `discard` el más viejo puede ser el que ya ha salido y espera su
`ack`. Ese `ack`, cuando llegue, quita el siguiente, que no llega a salir. Pasa
igual en el nodo original: si no se puede perder nada, mejor una cola que no se
llene.

Diferencias con el original:

- Los bytes siguen siendo bytes al salir; el original los convierte en
  `{"type": "Buffer", "data": [...]}`.
- El estado del `memqueue out` se publica cuando cambia cuántos hay, y varios
  cambios muy seguidos pueden salir como uno.
- Un nodo sin cola, o con una que no existe, falla al desplegar.
- La cola se vacía en cada despliegue; en Node-RED, si se despliegan solo los nodos
  cambiados, sigue como estaba.

## cronplus

`cronplus` lee los campos de
[node-red-contrib-cron-plus](https://flows.nodered.org/node/node-red-contrib-cron-plus)
3.2.0: las programaciones fijas (`options`), la propiedad de salida y por dónde salen
las respuestas (la misma salida, una segunda, o una por programación).

Las expresiones tienen 5 campos, 6 (con los segundos delante) o 7 (con el año
detrás), y da igual cuántos espacios los separen. Se evalúan con la hora del sistema.

Las órdenes van en `msg.payload`, una o una lista de ellas:

```json
[{"command": "add", "name": "bomba", "expression": "0 */5 * * * *", "expressionType": "cron", "payloadType": "default"}]
```

| Orden | Qué hace |
|---|---|
| `add`, `update` | añade una programación y la arranca; si ya hay una con ese nombre, la cambia |
| `start`, `stop`, `pause` | arranca o para; `stop` pone además la cuenta a cero |
| `remove`, `delete`, `clear` | quita una; `clear`, todas |
| `trigger` | dispara ya |
| `list`, `status`, `export`, `debug`, `next`, `describe` | responde con la configuración y el estado |

Las que llevan un nombre también se dan con la orden en `msg.topic` y el nombre en
`msg.payload`. Con `-all` detrás van a todas (`stop-all`, `list-all-dynamic`,
`pause-all-static`), y las de consulta, `trigger` y `remove` también admiten
`-active` e `-inactive`. Un mensaje sin `payload` ni `topic` dispara la primera.

No se admiten, y dan un error al desplegar o al llegar la orden: una zona horaria
propia (haría falta otra dependencia; se puede arrancar ferrored con la variable `TZ`),
los eventos solares y lunares, las fechas sueltas, guardar el estado entre arranques y el
payload JSONata. `describe` no admite `time` ni `timeZone`.

Otras diferencias:

- Una programación mal escrita en `options` impide desplegar. En una orden, es
  un error que recoge un `catch` (en el original, solo un aviso), y las órdenes que van
  detrás se hacen igual. Una orden que no existe también es un error.
- Las fechas de las respuestas son textos ISO, no objetos `Date`. La zona horaria es un
  desfase (`+01:00`), y la descripción de la expresión tiene otra redacción.
- `next` solo cuenta las que están en marcha.
- Si lo que hay detrás del nodo se satura, el disparo sale tarde y los que se
  pierdan mientras no se recuperan. Lo mismo si el reloj cambia o el equipo se suspende.
- No se publican los estados «Running…» ni «Schedule Started», que duran un instante.

## Los nodos split y join

`split` y `join` leen la misma configuración que los del núcleo de Node-RED
4.x y rellenan y leen `msg.parts` igual (`id`, `index`, `count`, `type`, `ch`,
`key`, `len`, `property` y, si el mensaje ya era parte de otra secuencia, la
de fuera en `parts.parts`), así que se pueden combinar con nodos de Node-RED
o con `file in`. Diferencias:

- `split` en trozos de longitud fija cuenta caracteres Unicode; Node-RED
  cuenta unidades UTF-16, así que un emoji ocupa allí dos posiciones.
- `split` de bytes por separador: si los bytes acaban en el separador,
  ferrored envía también el último trozo, vacío. Node-RED lo cuenta en
  `parts.count` pero no lo envía, y el `join` automático se queda esperándolo.
- `join` de una cadena partida con un separador binario une con esos bytes
  como texto; Node-RED une con los números separados por comas (`"13,10"`).
- `join` como cadena convierte los objetos y arrays en JSON (Node-RED pone
  `[object Object]` o los elementos separados por comas).
- Una configuración inválida (longitud 0, separador binario que no es un
  array de bytes o está vacío) falla al desplegar; Node-RED deja el nodo sin
  funcionar con un error en el log. `accumulate` admite también `"true"` como
  cadena.
- `split` con `msg.payload` a `null` envía el error al `catch`, como Node-RED;
  los números y booleanos se descartan en silencio.
- Los avisos de `join` (mensaje sin `msg.parts` en modo automático, sin
  clave al construir un objeto, mezclar algo que no es un objeto) van al log,
  no a la barra de depuración.
- El nodo `complete` se dispara al procesar cada mensaje; Node-RED, en modo
  stream o al juntar, espera a que salga la secuencia. No hay límite de
  mensajes pendientes (`nodeMessageBufferMaxLength`).

### El modo «reduce» de join

Con `mode: "reduce"`, `join` guarda los mensajes de cada secuencia (por
`msg.parts.id`) hasta tener `msg.parts.count` y entonces aplica la
expresión JSONata de `reduceExp` a cada uno, en orden de `msg.parts.index`
(al revés con `reduceRight`). En la expresión, `$A` es el acumulador, `$I`
el índice de la parte y `$N` el número de partes, y los campos del mensaje se
leen directamente (`$A + payload`). El acumulador empieza con `reduceInit`
(de tipo `num`, `str`, `bool`, `json`, `bin`, `date`, `flow`, `global`,
`env` o `jsonata`), y `reduceFixup`, si lo hay, se aplica al final con `$A`
y `$N` (`$A / $N` da la media). Sale el último mensaje del recorrido con el
resultado en `msg.payload`; un mensaje sin `msg.parts` pasa tal cual.

Las expresiones se analizan al desplegar: una expresión no válida hace
fallar el despliegue con el error de JSONata. Un error al evaluar (por
ejemplo, sumar un texto) va al `catch` con el mensaje que completó la
secuencia, y la secuencia se descarta. Además de las funciones de JSONata
están `$flowContext(clave[, almacén])`, `$globalContext(clave[, almacén])` y
`$env(nombre)`, como en Node-RED.

El motor es [jsonata-rs](https://crates.io/crates/jsonata-rs) (Apache-2.0,
Rust puro, suma unos 1,9 MB al binario). Diferencias:

- `jsonata-rs` es una implementación incompleta de JSONata: faltan algunas
  funciones y detalles de la de JavaScript.
- Las claves de un objeto construido en la expresión salen ordenadas
  alfabéticamente: el motor no conserva el orden en que se crearon.
- Una evaluación se corta con un error (`U1001`) si pasa de 1 s o de una
  profundidad de 100 niveles (unas 30 llamadas anidadas de una función
  recursiva), para no bloquear el nodo ni desbordar la pila. Node-RED no
  tiene esos límites.
- Un resultado `undefined` deja el mensaje sin `msg.payload`.
- `msg.parts.index` se compara siempre como número, también si es un texto
  (Node-RED compara dos textos letra a letra: `"10"` antes que `"9"`). Un
  índice que falta o no es un número cuenta como igual a cualquier otro: el
  orden depende entonces solo de cómo llegaron los mensajes, y puede no ser
  el mismo que en Node-RED, donde lo decide el algoritmo de V8. Si no es
  válido ninguno, se quedan como llegaron.
- Los bytes llegan a la expresión como en Node.js al pasarlos a JSON:
  `{"type": "Buffer", "data": [...]}`.
- Las demás propiedades de tipo JSONata (en `change`, `switch`, `inject`…)
  siguen sin estar soportadas.

## El nodo sort

`sort` usa los mismos campos que el del núcleo de Node-RED 5.x
(`18-sort.js`). Con `targetType: "msg"` ordena el array de la propiedad
`target`; un mensaje en el que no hay un array ahí se descarta en silencio.
Con `targetType: "seq"` guarda los mensajes de cada secuencia (por
`msg.parts.id`) hasta tener `msg.parts.count` y los envía en orden, con
`msg.parts.index` renumerado; un mensaje sin `msg.parts.id` o
`msg.parts.index` se descarta. Las claves se comparan como en JavaScript: dos
textos, letra a letra (`"10"` va antes que `"9"`) y lo demás, como números;
con `as_num`, todo como números. Un error de la expresión JSONata va al
`catch` (en una secuencia, con el mensaje que la completó, y la secuencia se
descarta). Vale lo dicho de [JSONata en `join`](#el-modo-reduce-de-join).

Diferencias con Node-RED:

- Las claves que no se pueden comparar entre sí (un texto con un número, dos
  objetos, una clave que falta) cuentan como iguales y conservan el orden en
  que llegaron; en Node-RED el orden depende entonces del algoritmo de V8.
- No hay límite de mensajes pendientes (`nodeMessageBufferMaxLength`), que
  en Node-RED tampoco está puesto por defecto: una secuencia a la que le
  falte un mensaje se queda en memoria hasta parar o volver a desplegar.
- Un `order`, `targetType` o tipo de clave desconocido falla al desplegar.
- El nodo `complete` se dispara al llegar cada mensaje, no al salir la
  secuencia.

## range, trigger y filter

Los tres usan los mismos campos que los nodos del núcleo de Node-RED 4.x
(`16-range.js`, `89-trigger.js` y `rbe.js`), así que se exportan del editor
sin cambios. El nodo «filter» de la paleta se guarda en flows.json con el
tipo `rbe`.

- **`range`** convierte números, booleanos (1 y 0) y textos numéricos; un
  mensaje sin la propiedad pasa tal cual. Como en Node-RED, un rango de
  entrada al revés (mínimo mayor que máximo) se endereza junto con el de
  salida y, con redondeo, el rango de salida se ajusta a enteros.
- **`trigger`** envía el primer valor al llegar un mensaje y el segundo al
  acabar la espera. El segundo valor se calcula al disparar, salvo los de
  `flow`, `global` y la fecha, que se leen al acabar la espera. Con
  «alargar» (`extend`) el segundo envío sale del último mensaje recibido. Con
  `overrideDelay`, `msg.delay` da la espera en milisegundos. El estado es un
  punto azul mientras hay esperas y, si hay varias (por topic), cuántas.
- **`rbe`** recuerda el último valor de cada topic (`topi`) o, sin
  `septopics`, uno solo. Los objetos, arrays y bytes se comparan por
  contenido. Un mensaje con `msg.reset` olvida su topic (o todo, si no tiene)
  y después se filtra como cualquier otro.

Diferencias con Node-RED:

- `range` descarta un valor que no es un número y lo apunta en el log, como
  Node-RED, pero aquí también cuentan como no numéricos `null`, los bytes y
  los números infinitos. Un rango de entrada vacío (mínimo igual a máximo) falla al desplegar; Node-RED da `NaN`.
- `rbe`, en los modos de banda, avisa en el log (y en la barra de depuración
  del editor) de un valor que no es un número, como Node-RED, pero un array
  siempre cuenta como no numérico (Node-RED toma el primer número de
  `String(array)`). `msg.reset` olvida el topic leído de `topi`; Node-RED
  usa siempre `msg.topic`.
- `trigger` no admite los formatos de fecha `iso` y `object` ni las
  secciones de mustache (`{{#…}}`): fallan al desplegar. En las plantillas,
  un objeto sale como `[object Object]` y un array con sus elementos
  separados por comas, como en mustache.js. `overrideDelay` guardado como el
  texto `"false"` se toma como falso (Node-RED lo tomaría como verdadero) y
  un valor de reset numérico se compara como texto (Node-RED ignora el 0).
- Unidades, modos o tipos desconocidos fallan al desplegar en los tres
  nodos; Node-RED los trata como el valor por defecto o los ignora.

## El nodo batch

`batch` usa los mismos campos que el del núcleo de Node-RED 5.x
(`19-batch.js`) y convierte los mensajes que llegan en secuencias nuevas: pone
en `msg.parts` el `id` (el `_msgid` del primer mensaje), el `index` y el
`count`, y deja los demás campos que hubiera.

- **`count`**: cada `count` mensajes. Con `overlap`, los últimos de un grupo
  empiezan también el siguiente. Con `honourParts`, el último mensaje de una
  secuencia de entrada cierra el grupo aunque no esté lleno.
- **`interval`**: cada `interval` segundos, con lo que haya llegado. Si no ha
  llegado nada no envía nada o, con `allowEmptySequence`, un mensaje con
  `msg.payload` nulo.
- **`concat`**: guarda las secuencias de los topics de la lista y, cuando la
  más antigua de cada topic está completa, las envía como una sola, en el
  orden de la lista. Un topic que no está en ella se descarta y un mensaje
  sin `msg.parts` va al `catch`.

En los tres modos, un mensaje con `msg.reset` olvida lo pendiente (y empieza
de nuevo el intervalo).

Diferencias con Node-RED:

- No hay límite de mensajes pendientes (`nodeMessageBufferMaxLength`), que
  en Node-RED tampoco está puesto por defecto.
- Fallan al desplegar un número de mensajes que no es un entero mayor que 0, un
  solape mayor o igual, y un intervalo que no es mayor que 0 (o de más de 24
  días); Node-RED deja el nodo sin enviar nada.
- Un mensaje con un `msg.parts` que no es un objeto va al `catch` y no
  afecta al resto del grupo.
- Un topic repetido en la lista de `concat` cuenta una sola vez.
- El nodo `complete` se dispara al llegar cada mensaje, no al salir su grupo.

## Los nodos OPC UA

Son clientes OPC UA con los mismos nombres y campos que
[node-red-contrib-opcua](https://flows.nodered.org/node/node-red-contrib-opcua),
así que un flujo exportado de Node-RED con esos nodos funciona tal cual en lo
que está soportado. El protocolo lo pone
[async-opcua](https://github.com/freeopcua/async-opcua), una implementación
en Rust puro. Se pueden quitar al compilar con `--no-default-features`, y el
binario pasa de unos 23 MB a 13 MB.

- **`OpcUa-Endpoint`** es el nodo de configuración: dirección
  (`opc.tcp://…`), política y modo de seguridad, e identidad. Node-RED no
  exporta las credenciales, así que para entrar con usuario hay que ponerlas en
  el [diseñador](#el-diseñador-de-ferrored) o a mano en el nodo: `"credentials": {"user": "…", "password": "…"}`. Con
  certificado de usuario (`usercert`), `usercertificate` y `userprivatekey`
  son las rutas del certificado y de su clave (PEM o DER). El cliente
  acepta el certificado de cualquier servidor, como node-red-contrib-opcua, y
  guarda el suyo en `./pki` (se genera la primera vez); con
  `"certificate": "l"` en el OpcUa-Client usa en su lugar los ficheros
  `localfile` y `localkeyfile`.
- **`OpcUa-Item`** pone el NodeId en `msg.topic`, el tipo en `msg.datatype`
  (también `Extension Object`) y el nombre en `msg.browseName`. Si tiene un valor y el payload llega vacío,
  lo usa como payload.
- **`OpcUa-Client`** abre una sesión al desplegar y la mantiene: si se pierde la
  conexión, abre otra y recrea las suscripciones (ver
  [cortes](#cortes-y-reconexión)). El NodeId va en `msg.topic`
  (`ns=2;s=Temperatura`, `i=2258`…) o como ruta desde la carpeta raíz
  (`br=/Objects/3:Simulation/3:Counter`; `/` sigue referencias jerárquicas y
  `.` propiedades y componentes), y la acción del nodo se puede cambiar en un
  mensaje con `msg.action` o `msg.payload.action`. Tiene tres salidas, como el
  original: datos, errores (`{error, endpoint, status}`, que además llegan a
  los `catch`) y, solo para `readmultiple`, todos los valores en un mensaje.
  Con `useTransport` aplica `maxChunkCount`, `maxMessageSize`,
  `receiveBufferSize` y `sendBufferSize`.

| Acción | Entrada | Salida |
|---|---|---|
| `read` | `msg.topic`; opcional `msg.payload.range` (`"2"`, `"2:5"`) para leer parte de un array | `msg.payload` con el valor, `msg.statusCode`, `msg.sourceTimestamp`, `msg.serverTimestamp` |
| `write` | `msg.topic`, `msg.payload` y el tipo en `msg.datatype` o en el topic (`…;datatype=Int32`); una estructura, como objeto (ver [estructuras](#estructuras-extensionobject)) | `msg.payload` con el código de estado |
| `subscribe` | `msg.topic`; opcionales `msg.interval` (ms) y `msg.queueSize` | un mensaje `{topic: "subscriptionId"}` al crear la suscripción y luego, por cada cambio, una copia del mensaje de entrada con el valor como en `read` |
| `subscribe` varios | `msg.topic = "multiple"` y `msg.payload = [{nodeId}, …]` | por cada cambio, `{topic: nodeId, payload: {value, statusCode, sourceTimestamp, serverTimestamp}}` |
| `monitor` | como `subscribe`; la banda muerta, del nodo (`deadbandtype` `a`/`p`, `deadbandvalue`) o de `msg.deadbandType` y `msg.deadbandValue`; el intervalo, de `msg.interval` o `msg.payload` si pasa de 100 ms | por cada cambio, un mensaje nuevo `{topic, payload, statusCode, sourceTimestamp, serverTimestamp}` |
| `events` | `msg.topic` con el nodo que avisa (el objeto Server es `i=2253`), `msg.eventTypeIds` con el tipo de evento y, opcional, `msg.customEventFields` | por cada evento, `msg.payload` con un campo por nombre (`EventId` en hexadecimal y en bytes en `_EventId`, `Message`, `Severity`…) y `msg.topic` con `ConditionId`, `EventId` o `EventType` |
| `unsubscribe` | `msg.topic` | nada |
| `deletesubscription` | | nada |
| `browse` | `msg.topic` (por defecto, la carpeta Objects) | `msg.payload = [{item: {nodeId, browseName, displayName, nodeClass, value, dataType, …}}]` |
| `readmultiple` | cada `msg.topic` (y `msg.browseName`) se guarda; `msg.topic = "readmultiple"` los lee (o lee los NodeId del array de `msg.payload`); `"clearitems"` los olvida | por la salida 1, un mensaje por variable como en `read`; por la 3, `{topic: [{nodeId, browseName}], payload: [DataValue]}`; con `msg.payload = "ALL"`, solo este último por la salida 1, con la lista en `msg.items` |
| `writemultiple` | cada `msg.topic` con su `msg.payload` (y tipo) se guarda; `"writemultiple"` los escribe y `"clearitems"` los olvida; o `msg.payload = [{nodeId, datatype, value, timestamp}]` | `msg.payload` con un código de estado por variable |
| `info` | `msg.topic` | el mensaje con todos los atributos del nodo: `nodeId`, `nodeClass`, `browseName`, `displayName`, `dataType`, `value`, `accessLevel`… y `statusCode` |
| `method` | `msg.objectId`, `msg.methodId` y `msg.inputArguments = [{dataType, value, valueRank}]`; una estructura, `{dataType: "ExtensionObject", typeid, value}` | `msg.payload` con el valor de salida (o un array si hay varios), `msg.output = [{dataType, arrayType, value}]` y `msg.result` |
| `history` | `msg.topic`, `msg.aggregate` (`raw`, `min`, `max`, `ave`, `interpolative`), `msg.start` y `msg.end` (ms o ISO 8601; por defecto, la última hora); para `raw`, `msg.numValuesPerNode` y `msg.returnBounds` | `msg.payload = {statusCode, continuationPoint, historyData: {dataValues}}` |
| `register`, `unregister` | `msg.payload` con un array de NodeId | nada |
| `acknowledge` | `msg.topic` con la condición (la alarma), el EventId en `msg.eventId` (bytes o hexadecimal, como lo da `events`) o en la variable de `msg.conditionId`, y `msg.comment` | nada; el estado del nodo pasa a `Event: … acknowledged`, o a `… already acknowledged` si `AckedState/Id` ya era `true` (y entonces no se llama al método) |
| `readfile` | `msg.topic` con un objeto FileType | el mensaje con el contenido en `msg.payload` (bytes) |
| `writefile` | `msg.topic` con un objeto FileType y el contenido en `msg.payload` (bytes o texto) o en el fichero local `msg.fileName` | nada; el estado del nodo pasa a `File written` |
| `build` | `msg.topic` con el NodeId de un tipo de estructura | un mensaje nuevo `{topic, payload}` con la estructura con sus valores por defecto |
| `connect`, `disconnect`, `reconnect` | | nada; el estado del nodo pasa a `connected` o `disconnected` |

Al escribir sin tipo, se lee antes la variable y se escribe un valor del mismo
tipo. Los nombres de tipo son los del nodo OpcUa-Item (`Boolean`, `Int32`,
`UInt16`, `Float`, `Double`, `String`, `DateTime`, `ByteString`,
`LocalizedText`, `Double Array`…). Los números pueden llegar como texto
(`"42"`), pero un valor que no cabe en el tipo es un error: no se recorta.

Los valores que llegan del servidor se convierten así:

| OPC UA | `Variant` |
|---|---|
| Boolean, enteros, Float, Double | booleano y número |
| String, XmlElement, Guid, NodeId | texto (`ns=2;s=Temperatura`) |
| ByteString | bytes |
| DateTime | texto ISO 8601 en UTC (`2026-12-12T10:00:00.000Z`), como un `Date` en JSON |
| StatusCode | `{"value": 2150891520, "name": "BadNodeIdUnknown"}` |
| LocalizedText, QualifiedName | `{"locale", "text"}`, `{"namespaceIndex", "name"}` |
| Arrays | arrays; los multidimensionales, anidados |
| ExtensionObject | un objeto con un campo por campo de la estructura (ver abajo); si el servidor no da la definición del tipo, solo `{"typeId", "type"}` |

### Cortes y reconexión

El cliente pregunta al servidor cada 5 s si sigue ahí. Si se cierra la
conexión, si pasa 20 s sin recibir nada (un cable suelto, un PLC sin
corriente) o si el servidor ya no reconoce la sesión, abre una nueva, y lo
intenta sin límite, con esperas de 1 a 15 s.

- Durante el corte el estado del nodo es `disconnected` (o `connecting`), y los
  mensajes que llegan fallan en el momento por la salida de errores y los
  `catch`. No se guardan ni se repiten: una escritura que falla la tiene que
  repetir el flujo, si le conviene. Una que estaba a medias al cortarse pudo
  llegar al servidor o no.
- Al volver, las suscripciones se crean otra vez y llega el valor actual de cada
  variable. Los cambios y los eventos que hubo durante el corte se pierden.
- Si el servidor rechaza alguna suscripción porque todavía no tiene la variable,
  las demás funcionan, sale un aviso por la salida de errores y los `catch`, y
  el estado pasa a `connected (1 subscription pending)`. Se reintenta hasta que
  la acepta.
- Lo que se cierra con `disconnect` o `reconnect` no se recupera: hay que enviar
  otra vez las suscripciones.

### Estructuras (ExtensionObject)

Las estructuras se leen y se escriben como objetos con un campo por cada
campo de la estructura, con el nombre en lowerCamelCase como node-opcua
(`EURange` → `euRange`, `BuildInfo` → `buildInfo`); al escribir vale también
el nombre original. Sirve para las estándar (`i=2256`, el estado del
servidor) y para las propias del servidor: la primera vez que llega o hay que
escribir una estructura, el cliente lee del servidor el árbol de tipos de
datos con su definición (atributo `DataTypeDefinition`, OPC UA 1.04) y lo
guarda mientras dure la sesión.

- `read`, `subscribe`, `monitor`, `readmultiple`, `browse`, `info`, `method`
  e `history` entregan las estructuras como objetos.
- `write` las construye desde un objeto; los campos que faltan toman su valor
  por defecto, como hace node-red-contrib-opcua al mezclar el payload con
  `constructExtensionObject`. El tipo sale del sufijo `;typeId=…` del topic
  (`ns=3;s=Punto;datatype=ExtensionObject;typeId=ns=3;i=3003`) o, si no
  está, del atributo DataType de la variable. Con `ExtensionObject Array`,
  `msg.payload` es un array de objetos (o `{value: [...]}`, como el original).
- `build` devuelve la estructura del tipo de `msg.topic` con sus valores por
  defecto (ceros, textos nulos, fechas a 1601-01-01, arrays vacíos), para
  rellenarla y escribirla.

No están soportadas las estructuras con campos de subtipos (OPC UA 1.05), los
campos que son arrays de varias dimensiones al escribir, ni los servidores
que solo publican el diccionario de tipos antiguo (OPC UA 1.03, sin
`DataTypeDefinition`): con estos, las estructuras se leen como
`{"typeId", "type"}` y escribirlas es un error.

Diferencias con node-red-contrib-opcua:

- **Sin implementar**: cambiar de servidor con `msg.OpcUaEndpoint` y las
  estructuras en `writemultiple`.
- `acknowledge`, `readfile` y `writefile` buscan primero los métodos (Open,
  Read, Acknowledge…) en el propio objeto y, si no los tiene, llaman a los
  del tipo (FileType, AcknowledgeableConditionType). Como el original,
  `writefile` abre el fichero en modo escritura sin borrarlo antes (un
  contenido más corto deja el resto del anterior) y `readfile` lo lee en
  bloques hasta el final en vez de pedir el tamaño. `writefile` cambia el
  estado del nodo al terminar (el original no) y sus errores van a la
  salida de errores (el original solo los escribe en el log).
- La comprobación de `acknowledge` de si la alarma ya está reconocida sigue
  la ruta `AckedState/Id` desde la condición; el original lee el NodeId
  `…/0:AckedState/0:Id` formado con texto, que solo funciona en servidores
  con NodeId de texto de esa forma.
- Los **DataValue** (en `readmultiple`, `subscribe` con `multiple` e
  `history`) llevan el valor ya convertido en `value`, no el
  `{dataType, value}` de node-opcua.
- `events` no llama a `ConditionRefresh` al empezar y deja los campos con el
  nombre que tienen en el tipo de evento (el original renombra los que
  contienen un NodeId con el nombre del nodo al que apuntan).
- `monitor` aplica el `deadbandtype` del nodo; el original, por una errata,
  siempre usa la banda absoluta salvo que llegue `msg.deadbandType`.
- `unregister` anula el registro (el original vuelve a registrar los nodos).
- Los errores de `readmultiple`, `writemultiple`, `register`, `history` y
  `method` (falta de datos en el mensaje, NodeId no válido, fallo del
  servidor) van a la salida de errores y a los `catch`; el original a veces
  solo los escribe en el log. `history` sin `msg.aggregate` es un error (el
  original no hace nada) y `method` sin `msg.inputArguments` llama al método
  sin argumentos.
- `setstatusandtime` y `keepsessionalive` no tienen efecto: la sesión se
  mantiene siempre.

## SQL Server

Los nodos `MSSQL` y `MSSQL-CN` usan los mismos nombres y campos que
[node-red-contrib-mssql-plus](https://flows.nodered.org/node/node-red-contrib-mssql-plus)
(0.13), así que sus flujos funcionan tal cual en lo que está soportado. El
protocolo (TDS) lo pone [tiberius](https://github.com/prisma/tiberius), en
Rust puro, con un pool [bb8](https://github.com/djc/bb8). Van en la feature
`mssql`, que no está activa por defecto: se compilan con `cargo build --features mssql`
(el binario de release crece unos 6 MB).

- **`MSSQL-CN`** es la conexión: servidor (`host`, `host\instancia` o
  `host,puerto`), puerto, base de datos, cifrado (`encyption`, con la errata
  del original), confiar en el certificado, `useUTC`, tiempos de conexión y de
  petición, tamaño del pool, `parseJSON`, `readOnlyIntent`. Con
  `host\instancia`, el puerto se le pregunta a SQL Browser (UDP 1434) y, como en
  el original, el del nodo no cuenta; `host\instancia,puerto` va directo a ese
  puerto. Como en Node-RED,
  `{{VARIABLE}}` en cualquier campo se sustituye por la variable de entorno.
  Las credenciales, que Node-RED guarda aparte, se ponen en el diseñador o en el propio nodo:
  `"credentials": {"username": "sa", "password": "{{MSSQL_SA_PASSWORD}}"}`.
  Todos los nodos que la usan comparten el pool, que no conecta hasta la
  primera petición.
- **`MSSQL`** ejecuta, por cada mensaje, una consulta (`query`: SELECT,
  INSERT/UPDATE/DELETE, varias sentencias…) o un procedimiento almacenado
  (`execute`, con el nombre en la consulta). El modo, la consulta y los
  parámetros salen del editor o del mensaje (`msg.queryMode`, `msg.payload`,
  `msg.queryParams`…). Cada parámetro es `{name, type, value, output}`; en
  SQL se usa como `@name`. Atiende a la vez tantos mensajes como conexiones
  tiene el pool.

La salida va a `msg.payload` (o al campo de `outField`). Con «salida
original» (`returnType` 0) es el primer conjunto de filas, un array de
objetos. Con «salida del driver» (`returnType` 1) es todo:

```json
{"recordsets": [[{"id": 1}], [{"n": 3}]], "recordset": [{"id": 1}],
 "output": {"total": 42}, "rowsAffected": [1, 1], "returnValue": 0}
```

`returnValue` solo está en los procedimientos. Los parámetros de salida
también se apuntan en `msg.queryParams`. Si algo falla, `msg.error` lleva
`{message, number, class, state, lineNumber, procName, serverName, code}` y,
con «lanzar errores», el mensaje va a los `catch` en vez de a la salida.

| SQL Server | `Variant` |
|---|---|
| `bit` | booleano |
| enteros, `float`, `real` | número |
| `decimal`, `numeric`, `money` | número (`f64`: más de 15 cifras pierden precisión) |
| `char`, `varchar`, `nchar`, `nvarchar`, `text`, `xml` | texto |
| `binary`, `varbinary`, `image` | bytes |
| `uniqueidentifier` | texto en mayúsculas |
| `date` | texto `2024-03-01` |
| `time` | texto `10:20:30.500` |
| `datetime`, `datetime2`, `smalldatetime` | texto ISO 8601 en UTC (`2024-03-01T10:20:30.123Z`); sin zona se entienden en UTC o en hora local según `useUTC` |
| `datetimeoffset` | texto ISO 8601 pasado a UTC |
| `FOR JSON` | con `parseJSON`, el JSON ya interpretado; sin él, el texto entero en una fila |

Los tipos de los parámetros se escriben como en el original (`int`,
`nvarchar(50)`, `decimal(10,2)`, `varbinary(max)`, `datetime2`…) y el valor
se convierte a ese tipo: las fechas pueden ir como texto ISO 8601 o en
milisegundos desde 1970, y los bytes como bytes, un array de números o un
Buffer serializado. Sin tipo, se deduce del valor.

Diferencias con el original:

- Todas las consultas van por `sp_executesql`, con o sin parámetros. Una
  tabla temporal (`#t`) dura lo que la consulta que la crea.
- Un parámetro de salida necesita tipo, y los de texto pueden devolver como
  mucho 4000 caracteres. Los de texto, binario y fecha no empiezan en `NULL`
  sino vacíos (cadena vacía, 1900-01-01…), por si el procedimiento los lee.
- `rowsAffected` incluye un 0 por cada sentencia que no cuenta filas (un
  `CREATE TABLE`, por ejemplo).
- `msg.sqlInfo` siempre está vacío (tiberius no expone los PRINT) y las
  plantillas `{{…}}` solo admiten variables, no secciones.
- Si una petición se pasa del tiempo, su conexión se descarta.

Los tests de SQL Server necesitan un servidor, así que están marcados como
`#[ignore]`:

```sh
docker run -d --name mssql -e ACCEPT_EULA=Y -e 'MSSQL_SA_PASSWORD=Ferrored.2026' \
    -p 1433:1433 mcr.microsoft.com/mssql/server:2022-latest
cargo test --features mssql --test mssql -- --ignored
```

## Errores, estado y parada

- **Errores.** Si un nodo falla al procesar un mensaje, los `catch` que le
  escuchan reciben ese mensaje con `msg.error = {message, source: {id, type,
  name, count}}`. Si nadie lo recoge, el error va al log. Un mensaje que
  vuelve a fallar en el mismo nodo a través de un `catch` se corta a la
  décima vez.
- **Estado.** Sin editor, el estado de un nodo solo es visible a través de
  nodos `status`; con el [editor](#el-editor-de-node-red), también debajo de cada nodo. De los nodos incluidos, lo publican `function`, `rhai`,
  los de TCP y MQTT, `OpcUa-Client`, `MSSQL`, `trigger` y `exec`.
- **Completado.** Un `complete` recibe el mensaje tal como entró en el nodo
  al que escucha, cuando este termina de procesarlo sin error, con
  `msg.complete = {source: {id, type, name}}`: qué nodo lo ha terminado. Si el
  mensaje traía otro `msg.complete`, esa copia lo pierde; el que sigue por los
  cables no cambia. En `delay` termina al encolar el mensaje, no al soltarlo. En
  `link call`, al llegar la respuesta, que es lo que recibe.
- **Parada.** Con Ctrl-C los nodos dejan de recibir mensajes, cada uno ejecuta
  su parada y después se cortan temporizadores y tareas pendientes. Los
  mensajes que estuvieran en camino se pierden.

## Los nodos HTTP

`http in`, `http response` y `http request` usan los mismos campos que los del
núcleo de Node-RED (versión 4), así que un API dibujado allí funciona sin
cambios. Van detrás de la feature `http`, que no está entre las de por
defecto:

```sh
cargo run --features http -- examples/http.json
```

Como en Node-RED, los `http in` comparten un único servidor, que solo
se abre si el flujo tiene alguno; escucha en `0.0.0.0:1880` (el puerto del
editor de Node-RED) o donde diga `--http`:

```sh
cargo run --features http -- --http 8080 examples/http.json             # todas las interfaces, puerto 8080
cargo run --features http -- --http 127.0.0.1:8080 examples/http.json   # solo local
```

Para pedir URL `https` con `http request` hay que compilar con la feature
`https` (rustls; ya incluye `http` y suma unos 4,5 MB más al binario):

```sh
cargo run --features https -- examples/http.json
```

Con las features `https` y `tls` (esta última, de las de por defecto), el
`http request` usa el `tls-config` al que apunte su campo `tls` (CA,
certificado y clave del cliente, `servername`, `verifyservercert` y
`alpnprotocol`; ver [TLS](#tls)). Como en Node-RED, entonces una URL sin
esquema es `https://…` y `msg.rejectUnauthorized` no cuenta: manda el
`verifyservercert` del `tls-config`. Sin esas features, un `http request` con
`tls-config` falla al desplegar.

Para subir ficheros, pon la cabecera `content-type: multipart/form-data` (en
`msg.headers` o en el nodo) y en `msg.payload` un objeto con los campos del
formulario, como en Node-RED:

```js
msg.headers = {"content-type": "multipart/form-data"};
msg.payload = {
    equipo: "bomba 3",
    foto: {value: bytes, options: {filename: "bomba.jpg", contentType: "image/jpeg"}},
};
```

Los textos, los números y los bytes van tal cual; un objeto con `value`, con el
nombre de fichero y el tipo de sus `options`; cualquier otra cosa, como JSON; y
lo que es `null` se omite. ferrored cambia la cabecera por la que lleva el
separador (`boundary`). De las `options` se leen `filename`, `filepath` y
`contentType`; sin este último, el tipo sale de la extensión, para las más
corrientes.

Una respuesta con un estado que no es 2xx (400, 401, 500…) no es un error: sale
por la salida como las demás, con su `msg.statusCode`, y no pasa por los
`catch`. Solo hay error si la petición falla (sin conexión, tiempo agotado…).
Entonces los `catch` reciben el mensaje tal como llegó al nodo, con
`msg.error`, y por la salida sale otro con el error en `msg.payload` y el
código (`ECONNREFUSED`, `ETIMEDOUT`…) en `msg.statusCode`. Con `senderr`
ese segundo mensaje no sale. En el editor de Node-RED esa opción se llama «Only
send non-2xx responses to Catch node», pero hace esto mismo, no lo que dice.

Diferencias con Node-RED:

- `msg.res` no es el objeto de Express sino `{"_res": "<id>"}`, el id de la
  petición que espera respuesta. Se puede copiar y pasar por un `function`
  como cualquier otro valor; el `http response` lo usa para contestar.
  `msg.req` es un objeto con `method`, `url`, `originalUrl`, `path`,
  `hostname`, `ip`, `protocol`, `headers`, `params`, `query`, `cookies` y
  `body`, sin los métodos de Express.
- Si nadie contesta una petición en 120 s, el cliente recibe un 503 (en
  Node-RED la conexión queda abierta hasta que la corta Node.js).
- La consulta se lee como `a=1&a=2` → `["1", "2"]`, pero sin la sintaxis
  anidada de `qs` (`a[b]=1`).
- Las respuestas no llevan `X-Powered-By` ni `ETag`, y no hay ruta para
  `OPTIONS`/CORS (`httpNodeCors`) ni `httpNodeMiddleware`.
- Un `http request` hace sus peticiones de una en una, en orden de llegada;
  Node-RED las lanza a la vez.
- `msg.headers["x-node-red-request-node"]` es un resumen calculado de otra
  forma que en Node-RED, pero cumple la misma función: si las cabeceras de una
  respuesta llegan sin tocar a otro nodo HTTP, se descartan.
- En un formulario `multipart/form-data` no se admite `options.header`, y un
  objeto como `value` es un error, que llega a los `catch`. Si `msg.payload` son
  bytes o texto, se envían tal cual, con la cabecera que haya.
- Las credenciales de la autenticación del nodo viven en `flows_cred.json`,
  que ferrored no lee: con `authType` el despliegue falla. Pon la cabecera
  `Authorization` a mano o el usuario en la URL.
- Con el `servername` de un `tls-config`, el certificado del servidor se
  comprueba con ese nombre, pero el nombre que se envía en el saludo (SNI) es
  el host de la URL. Si el `tls-config` no indica `alpnprotocol`, se ofrece
  `http/1.1`.

## Los nodos WebSocket

`websocket in`, `websocket out` y sus nodos de configuración
`websocket-listener` (servidor) y `websocket-client` (cliente) usan los mismos
campos que los del núcleo de Node-RED (versión 4). Van detrás de la feature
`websocket`, que no está entre las de por defecto e incluye la feature
`http` (en el binario de release, 1 MB más que solo con `http`: unos
600 KB los nodos WebSocket y 400 KB MQTT sobre websockets):

```sh
cargo run --features websocket -- examples/websocket.json
```

Como en Node-RED, un `websocket-listener` no abre un puerto propio: atiende
en su ruta del mismo servidor que los `http in` (`0.0.0.0:1880` o lo que diga
`--http`) o, con `--admin`/`--editor`, en el de la API de administración,
igual que el puerto 1880 de Node-RED sirve el editor, los `http in` y los
WebSocket. Las peticiones a esa ruta que no piden WebSocket siguen yendo a los
`http in`. Un `websocket-client` conecta, si lo usa algún nodo, en cuanto han
arrancado los nodos WebSocket del despliegue (puede llamar a uno de sus
`websocket-listener`). Si se pierde la conexión (o no hay latido: `hb`), lo
vuelve a intentar cada 3 s.

Lo que llega por una conexión sale de cada `websocket in` del mismo nodo de
configuración como `msg.payload` (el texto como cadena y lo binario como
bytes) con `msg._session = {type: "websocket", id}`; con «mensaje entero»
(`wholemsg`), el JSON recibido es el mensaje y lo que no sea un objeto va en
`payload`. Un `websocket out` envía `msg.payload` (los bytes como binario, lo
demás como texto; un texto vacío no se envía) o, con `wholemsg`, el mensaje
entero sin `_session` como JSON; si el mensaje trae `msg._session`, solo a esa
conexión del servidor. Como en Node-RED, un `websocket-client` no contesta a
una `_session` (no la conoce): para enviar por él, quita antes `msg._session`.
El estado de los nodos dice `conectado`, cuántas conexiones hay
(`2 conectados`), `desconectado` o `error`, con `event` y `_session` como en
Node-RED.

Diferencias con Node-RED:

- La ruta de un `websocket-listener` no puede ser una URL `ws://` ni la de un
  `websocket-client` una ruta: Node-RED decide si es servidor o cliente por
  la forma de la ruta, no por el tipo de nodo; aquí falla al desplegar.
- No hay `httpNodeRoot`: las rutas cuelgan de `/`. Dos `websocket-listener`
  en la misma ruta: el segundo no arranca (error en el log), como en Node-RED.
- No hay `wss://` en el servidor (el servidor HTTP de ferrored no tiene TLS)
  ni `webSocketNodeVerifyClient`, y el cliente no usa proxy (`http_proxy`).
- Las cabeceras de tipo `env` se leen al desplegar y solo con el nombre de
  la variable (sin `${…}`).
- Enviar por un cliente desconectado deja un aviso en el log (en Node-RED, en
  la barra de depuración); como en Node-RED, no llega a un `catch`.
- Al parar o volver a desplegar, las conexiones se cierran con orden (trama
  de cierre); Node-RED corta las del servidor.
- Los mensajes de más de 64 MiB (16 MiB por trama) se rechazan; en Node-RED
  el límite es 100 MiB.

Con la feature `websocket`, el nodo `mqtt-broker` también se conecta por
websockets si su dirección es una URL `ws://…` o `wss://…` (por ejemplo
`ws://localhost:8080/mqtt`), como en Node-RED: el puerto sale de la URL y el
`tls-config` se aplica a `wss://` como a `mqtts://`. Lo hace rumqttc, que
comparte con estos nodos la implementación de WebSocket (tungstenite). Sin
la feature, una dirección así falla al desplegar.

## Los nodos de ficheros

`file` y `file in` leen la misma configuración que los nodos de
almacenamiento de Node-RED, así que se exportan del editor sin cambios
(también los flujos anteriores a Node-RED 3, sin `filenameType`). Diferencias:

- Las rutas relativas son relativas al directorio desde el que se lanza
  ferrored; no existe el ajuste `fileWorkingDirectory`.
- Solo están las codificaciones de la tabla. Una que no lo esté falla al
  desplegar; con «según msg.encoding», el mensaje va al `catch`. Con salida
  por líneas solo valen las que conservan el byte `\n` (`none`, `utf8`,
  `ascii`, `binary`/`latin1`).
- `file` en modo añadir abre y cierra el fichero con cada mensaje (Node-RED
  deja abierto el de nombre fijo y vigila si lo borran). Los bytes se escriben
  siempre tal cual, sin pasar por la codificación.
- `file in` parte las líneas sobre bytes, así que un carácter UTF-8 no se
  rompe entre dos trozos de lectura. El texto de los errores está en español
  y `msg.error` lleva `message` y `code` (`ENOENT`, `EACCES`…).
- No se publica el estado gris con el nombre del fichero.

## El nodo exec

`exec` ejecuta comandos del sistema, con los mismos campos que el del núcleo de
Node-RED 5.x (`90-exec.js`). Va tras la feature `exec`, que **no** está en las
de por defecto:

```sh
cargo run --features exec -- examples/exec.json
```

**Ojo con la seguridad.** Con esta feature, quien pueda desplegar flujos (con
el [editor](#el-editor-de-node-red) o cambiando flows.json) puede ejecutar
cualquier cosa en la máquina con los permisos de ferrored. Además, en modo
`exec` lo que venga de `msg` se pega al comando tal cual y lo interpreta el
shell: si el payload llega de fuera, `; rm -rf ~` también es un payload. Para
datos ajenos, mejor el modo `spawn`, que no usa shell (aunque un payload con
espacios son varios argumentos). Sin la feature, un nodo `exec` se trata como
cualquier tipo que no existe: aviso y se ignora.

- **Modo `exec`** (`useSpawn: "false"`): el comando va a `/bin/bash` (o a
  `/bin/sh`, si no está) y, cuando termina, sale todo a la vez: stdout por la
  primera salida, stderr por la segunda (si hay) y `{code, message, signal}`
  por la tercera; el mismo código va en `msg.rc` de las otras dos. Si stdout o
  stderr pasan de 10 MB, el comando se mata.
- **Modo `spawn`** (`useSpawn: "true"`): el comando se parte por espacios
  (las comillas dobles agrupan) y se lanza sin shell. Cada trozo de salida es un
  mensaje, según llega, y al final sale `{code, signal}`. Un comando que no
  existe da el código -2.
- La salida es texto si es UTF-8 y, si no, bytes. En modo `spawn`, un trozo
  puede cortar un carácter por la mitad, y entonces también son bytes.
- `timer` (segundos) termina el comando con SIGTERM. `msg.kill` manda la
  señal que diga (`"SIGINT"`; SIGTERM si no es el nombre de una) al proceso
  `msg.pid`, o al único que haya. El pid sale en el estado del nodo.
- Cada mensaje lanza su proceso, sin esperar a los anteriores.

Al parar o al volver a desplegar no queda nada en marcha: cada comando va en su
propio grupo de procesos, y el grupo entero recibe SIGTERM y, si a los 3
segundos queda alguien, SIGKILL. Solo escapa lo que cambie de grupo o de sesión
a propósito (`setsid`), y todo si a ferrored lo matan con SIGKILL.

Diferencias con Node-RED:

- Las señales de `timer`, de `msg.kill` y de la parada van al grupo entero;
  en Node-RED, solo al shell, y lo que este hubiera lanzado sigue en marcha
  (y en modo `exec`, el nodo sin responder).
- Un programa dejado en segundo plano (`servidor &`) sigue en marcha cuando
  termina el comando, pero también muere al parar o volver a desplegar.
- Un `complete` recibe el mensaje al lanzar el comando, no al terminar.
- Si no se puede lanzar el shell, el error va al `catch`.
- Un `timer` que no es un número, o negativo, falla al desplegar.
- `winHide` se admite, pero solo tiene sentido en Windows, donde este nodo no
  está.

## TCP y MQTT

Se configuran con los mismos campos que en Node-RED, así que los flujos se
dibujan allí y se exportan sin cambios. Algunas diferencias:

- `tcp request` abre una conexión por petición (salvo en «mantener
  conectado») y atiende las peticiones a un mismo destino de una en una.
- Con «mantener conectado», si el otro extremo cierra la conexión (o solo su
  mitad de escritura), se acaba de enviar lo pendiente y la petición siguiente
  abre otra, como en Node-RED. TCP no avisa de los datos que el otro extremo ya
  no llega a leer: una petición que sale antes de que el nodo haya visto el
  cierre se puede perder. En Node-RED pasa igual, pero si el otro extremo
  responde con un corte (RST) allí hay un error y aquí no. Si no se puede
  perder ninguna, hace falta que el protocolo las confirme, o una conexión por
  petición.
- Lo que se escribe en un socket o se publica: los bytes van tal cual, el
  texto en UTF-8 y los objetos como JSON (en `tcp out` Node-RED escribiría
  `[object Object]`).
- La división por líneas de `tcp in` y de la conexión permanente de
  `tcp request` trabaja sobre bytes, así que un carácter UTF-8 partido entre
  dos paquetes no se rompe.
- `tcp in` tiene un tope de lo que acumula por conexión mientras espera el
  separador (por líneas) o el cierre (un mensaje al cerrar): 64 MiB, o lo que
  se diga con `--tcp-limite <MiB>`. Si un mensaje lo supera, se descarta, se
  cierra la conexión en el acto (sin acabar de enviar las respuestas que un
  `tcp out` tuviera pendientes en ella) y el error llega a los `catch` (sin `payload`, con la
  `ip`, el `port` y la `_session` de la conexión); en modo cliente, se vuelve a
  conectar a los 10 s. Node-RED acumula sin límite, así que una sola conexión
  puede agotar la memoria.
- `tcp request` tiene ese mismo tope para cada respuesta: por tiempo, por
  carácter y por número de bytes (pedir más bytes que el tope no se puede
  cumplir) y, con la conexión permanente y un separador, para cada registro;
  ni el separador ni el carácter de fin cuentan. Al superarlo se descarta lo
  acumulado, se cierra la conexión y el error llega a los `catch` con el
  mensaje de la petición; la siguiente petición abre otra conexión. En
  Node-RED, por tiempo y por carácter la respuesta va a un búfer fijo de
  64 KiB y lo que pasa de ahí llega como ceros, sin aviso; la conexión
  permanente acumula sin límite.
- Las credenciales del broker, que Node-RED guarda aparte en
  `flows_cred.json`, se pueden poner en el propio nodo:
  `"credentials": {"user": "…", "password": "…"}`.
- Los tests de MQTT arrancan un broker `rumqttd` dentro del propio test.

### MQTT 5

Con «MQTT V5» en el `mqtt-broker` (`"protocolVersion": "5"`) los nodos
hablan MQTT 5 y usan sus propiedades con los mismos nombres que Node-RED:

- `mqtt in` pone en `msg` las que traiga cada mensaje: `responseTopic`,
  `correlationData` (bytes), `contentType`, `messageExpiryInterval`,
  `payloadFormatIndicator` y `userProperties` (una propiedad de usuario
  repetida queda como un array JSON en texto). En las salidas auto y
  auto-detect, el tipo de contenido manda como en Node-RED:
  `application/json` se interpreta (y si no es JSON va a `catch`),
  `text/plain` y similares quedan como texto y `application/octet-stream`,
  imágenes, etc. como bytes. Las opciones de suscripción «no local» (`nl`),
  «mantener retenido» (`rap`) y «tratamiento de retenidos» (`rh`) se envían
  al broker.
- `mqtt out` envía las del nodo (`respTopic`, `correl`, `contentType`,
  `expiry`, `userProps`) y, las que el nodo no tenga, de `msg`
  (`msg.responseTopic`, `msg.correlationData`, `msg.contentType`,
  `msg.messageExpiryInterval`, `msg.userProperties`,
  `msg.payloadFormatIndicator`). Sin tema, publica en el de respuesta.
- `mqtt out` publica con alias de tema si `msg.topicAlias` es un número
  (o un texto numérico) entre 1 y el máximo que anuncia el broker al
  conectar (Topic Alias Maximum): como en Node-RED, la primera vez se envían
  el tema y el alias y, mientras ese alias siga siendo de ese tema, solo el
  alias con el tema vacío; un alias de otro tema lo reasigna. Un alias fuera
  de rango (o un broker que no admite alias) se ignora y se publica con el
  tema entero. El nodo no tiene opción para el alias (en Node-RED tampoco),
  no se usa al publicar en el tema de respuesta y los alias se olvidan al
  reconectar.
- `mqtt in` resuelve los alias de tema que use el broker, así que
  `msg.topic` siempre trae el tema entero.
- `mqtt-broker` envía al conectar sus propiedades de usuario (`userProps`) y
  la duración de la sesión (`sessionExpiry`), y los mensajes de nacimiento,
  cierre y última voluntad llevan las suyas (`birthMsg`, `closeMsg`,
  `willMsg`, con el retraso `delay` en la última voluntad).

Diferencias con Node-RED:

- El `mqtt-broker` admite `"topicAliasMaximum"` (sin campo en el editor de
  Node-RED, hay que ponerlo en el JSON): con MQTT 5 se anuncia al conectar y
  el broker puede enviar hasta ese número de alias de tema. Node-RED guarda
  ese campo pero no lo envía, así que su broker nunca le manda alias.
- Si se pierde la conexión con publicaciones pendientes que usaban un alias,
  se reenvían con el tema entero y sin alias (la nueva conexión no conoce
  los alias).
- Con MQTT 5 el keepalive mínimo es de 5 segundos (lo exige rumqttc); uno
  menor se sube a 5.
- Al conectar se anuncia un tamaño máximo de paquete de 256 MB, el mismo
  límite que se usa con 3.1.1.
- Si varios `mqtt in` del mismo broker usan el mismo filtro, al broker se le
  pide una sola vez, con el QoS más alto y las opciones `nl`/`rap`/`rh` del
  primero que lo pidió con ese QoS.
- Los tests de MQTT 5 usan `rumqttd`, que no aplica `nl`, `rap` ni `rh`: de
  esas opciones solo se prueba que se leen.

### TLS

Los nodos TCP (`tcp in`, `tcp out` y `tcp request`, como cliente y como
servidor) y el `mqtt-broker` cifran la conexión con TLS cuando apuntan a un
nodo `tls-config`, igual que en Node-RED; también el `http request` en sus
URL https si además se compila con la feature `https` (ver
[Los nodos HTTP](#los-nodos-http)). Va detrás de la feature `tls`
([rustls](https://github.com/rustls/rustls) con su proveedor criptográfico
por defecto, aws-lc-rs, el mismo que usa `https`), que está entre las de
por defecto y suma unos 4,8 MB al binario. Para compilar sin ella (un nodo
con TLS fallará entonces al desplegar):

```sh
cargo build --no-default-features --features opcua
```

- El `tls-config` lee el certificado, la clave y la CA de las rutas de
  `cert`, `key` y `ca` o, si no hay ninguna ruta, de los ficheros subidos
  desde el editor. Node-RED guarda estos últimos aparte, en
  `flows_cred.json`, así que hay que ponerlos en el propio nodo:
  `"credentials": {"certdata": "-----BEGIN CERTIFICATE-----…", "keydata": "…", "cadata": "…"}`.
  Solo ficheros PEM: los tipos de certificado `pfx` y `env` (`certType`) y
  las claves cifradas con frase de paso (`passphrase`) fallan al desplegar.
- Sin CA se verifica el servidor con los certificados raíz del sistema
  (Node.js trae su propia lista de Mozilla). Con `verifyservercert`
  desactivado no se comprueba el certificado del servidor.
- Los servidores TLS (`tcp in` y `tcp out` en modo servidor) necesitan
  certificado y clave y, como en Node-RED, no piden certificado a los
  clientes. Si un cliente falla el saludo TLS, se anota en el log.
- En el `mqtt-broker`, el `tls-config` solo cuenta con «Usar TLS» (`usetls`)
  marcado; una dirección `mqtts://…` usa TLS aunque no lo esté. Como en
  Node-RED, si no hay `tls-config` (o no dice nada de `verifyservercert`),
  el certificado del broker solo se comprueba si lo pide el
  `verifyservercert` del propio `mqtt-broker`, que traen las configuraciones
  antiguas; si no, no se comprueba. Con `servername`, el certificado del broker se
  comprueba con ese nombre, pero el nombre que se envía en el saludo (SNI) es
  el host del broker.

## El editor de Node-RED

Con la feature `http`, ferrored abre la API de administración de Node-RED (la
que usa su editor) y el editor oficial se conecta a él: se dibuja, se pulsa
«Deploy» y los flujos se despliegan en caliente en ferrored, sin reiniciarlo.
Los botones de `inject` y `debug`, la barra de depuración, el estado de los
nodos y la barra de contexto funcionan igual que en Node-RED.

ferrored no trae el editor (es código de Node-RED): lo sirve de una carpeta
donde se haya instalado Node-RED con npm. Basta con instalarlo, no hace falta
arrancarlo:

```sh
mkdir ~/node-red && cd ~/node-red && npm install node-red   # una vez
cargo run --features http -- --editor ~/node-red mis-flujos.json
```

y abrir <http://localhost:1880>. El fichero de flujos se lee al arrancar (si
no existe, se empieza en blanco) y se reescribe en cada despliegue. Si un nodo
está mal configurado, ferrored arranca con los flujos parados y dice en el log
cuál es; se corrige en el editor y se despliega. Sin la API de administración,
en cambio, termina con ese error. Los nodos
de terceros instalados en esa misma carpeta (`npm install
node-red-contrib-opcua`, por ejemplo) aparecen también en la paleta.

Opciones:

```sh
cargo run --features http -- --editor ~/node-red --admin 0.0.0.0:1880 flows.json   # accesible desde otras máquinas
cargo run --features http -- --admin 1880 flows.json                              # solo la API, sin editor
cargo run --features http -- --editor ~/node-red --http 8080 flows.json          # http in en otro puerto
cargo run --features http -- --editor ~/node-red --admin-usuarios usuarios.json flows.json   # con usuario y contraseña
```

`--editor` sin `--admin` escucha solo en local (`127.0.0.1:1880`). Como en
Node-RED, los `http in` comparten el puerto del editor salvo que se indique
otro con `--http`.

La API (`src/admin/`) atiende `GET/POST /flows` (versiones 1 y 2 de la API,
con la revisión para detectar despliegues de otro y `reload` para releer el
fichero), `/flows/state`, `/settings`, `/settings/user`, `/nodes`,
`/nodes/messages`, `/icons`, `/locales`, `/plugins`, `/credentials`,
`/context`, `POST /inject/<id>`, `POST /debug/<id>/<enable|disable>` y el
WebSocket `/comms`; con usuarios, también `/auth/login`, `/auth/token` y
`/auth/revoke`.

### Usuarios y contraseñas

Sin más opciones la API **no pide contraseña**: cualquiera que llegue al
puerto puede leer y desplegar flujos (y, con un nodo `file`, escribir
cualquier fichero). Por eso `--editor` escucha en local si no se dice otra
cosa, y ferrored avisa al arrancar si la API escucha en otra dirección.

Con `--admin-usuarios <fichero.json>` hay que entrar con usuario y contraseña,
como con `adminAuth` en Node-RED, y el editor enseña su pantalla de acceso. El
fichero es ese mismo objeto, en JSON:

```json
{
  "type": "credentials",
  "users": [
    {"username": "ana", "password": "$2b$08$…", "permissions": "*"},
    {"username": "panel", "password": "$2b$08$…", "permissions": "read"}
  ],
  "sessionExpiryTime": 604800
}
```

- `password` es el hash bcrypt de la contraseña, el que da
  `npx node-red admin hash-pw` (`$2a$`, `$2b$` o `$2y$`).
- `permissions` es `*` (todo) o `read` (ver los flujos, el contexto, la barra
  de depuración y el estado, sin cambiar ni pulsar nada).
- `sessionExpiryTime` son los segundos que dura una sesión; si no está, una
  semana, como en Node-RED.
- Cualquier otra cosa (`default` para el acceso anónimo, `strategy` para
  OAuth, `tokens`, permisos sueltos como `flows.read`…) no está soportada y
  ferrored no arranca. El fichero solo se lee al arrancar.
- Tras 5 fallos con un usuario desde una misma dirección, o 50 desde
  cualquiera, ese usuario no puede entrar desde ahí (o desde ningún sitio)
  hasta 10 minutos después del primero.
- **Los `http in` no piden contraseña**, aunque compartan el puerto: `adminAuth`
  tampoco los protege en Node-RED. También son públicos los ficheros del
  editor (la página, sus scripts, textos e iconos), que se cargan antes de
  entrar.
- ferrored no sirve HTTPS: fuera de una red de confianza, las contraseñas
  necesitan delante un proxy que lo ponga (y `--admin-host` con su nombre).
  Detrás de un proxy, todas las conexiones parecen venir de su dirección, y el
  límite de 5 fallos cuenta para todos los que prueben ese usuario.

### Diferencias con Node-RED

- **Autenticación**: las sesiones se guardan solo en memoria, así que al
  reiniciar ferrored hay que volver a entrar (Node-RED las guarda en
  `.sessions.json`). Un usuario puede tener 100 abiertas; al pasarse, se cierra
  la más antigua. El token solo se admite en la cabecera `Authorization`, no
  en `?access_token=`. Quien solo tiene `read` no ve el valor de ninguna
  credencial de los nodos, solo si está puesta; en Node-RED ve las que no son
  de tipo contraseña.
- **Protección frente a webs ajenas**: aunque escuche en `127.0.0.1`, el
  navegador también llega a la API. Para que una página cualquiera no pueda
  desplegar flujos (CSRF), abrir `/comms` ni leer la API con DNS rebinding,
  las peticiones que cambian algo y el WebSocket deben venir del mismo origen
  (cabecera `Origin`), y la cabecera `Host` debe ser una IP, `localhost` o un
  nombre `.local`. Otros nombres (un dominio propio, un proxy inverso) se
  permiten con `--admin-host <nombre>`, que se puede repetir. Node-RED no hace
  estas comprobaciones.
- Todo despliegue es completo: «solo flujos modificados» y «solo nodos
  modificados» paran y arrancan todos los nodos. El contexto se conserva.
- Si un nodo no se puede desplegar (configuración no soportada), se rechaza
  el despliegue entero con el error, el editor lo muestra y sigue en marcha
  lo anterior. Node-RED despliega lo demás y deja ese nodo con error. Los
  tipos de nodo que ferrored no conoce se aceptan y se ignoran, con un aviso.
- Las credenciales se guardan dentro de flows.json (`"credentials"` en cada
  nodo, sin cifrar) y no en `flows_cred.json`. El editor nunca las recibe:
  ve `has_<campo>` y los campos que no parecen secretos (sin `pass`, `pwd`,
  `secret`, `token` ni `key` en el nombre), porque ferrored no conoce las
  definiciones de los nodos.
- La paleta muestra todos los nodos de la instalación de Node-RED, también
  los que ferrored no sabe ejecutar. No se pueden instalar nodos desde el
  editor, no hay biblioteca, proyectos, diagnósticos ni `/flow/<id>`.
- El botón de un `inject` lo dispara con sus propiedades: no admite las que
  se cambian en el momento («inject now» con valores distintos).
- Las rutas de la API van antes que las de los `http in`: un `http in` en
  `/flows` o en `/` no es alcanzable si comparte el puerto con el editor.
- Los errores de los nodos llegan a la barra de depuración; los avisos del
  runtime, no (van a stderr).

## El diseñador de ferrored

Con la feature `disenador` (que incluye `http`), ferrored lleva dentro su
propio diseñador de flujos: no hace falta Node-RED ni Node.js.

```sh
cargo run --features disenador -- --disenador mis-flujos.json
```

y abrir <http://localhost:1880>. Usa la misma API de administración que el
[editor de Node-RED](#el-editor-de-node-red), así que valen las mismas opciones
(`--admin`, `--admin-host`, `--admin-usuarios`, `--http`) y las mismas
advertencias sobre abrirlo a la red. No se puede usar a la vez que `--editor`.

- **Añadir nodos**: arrástralos de la paleta, o haz doble clic en el lienzo y
  escribe su nombre. Soltar uno sobre un cable lo intercala, y tirar de un
  puerto hasta un hueco ofrece los nodos que se pueden conectar ahí.
- **Configurar**: al elegir un nodo se abre su formulario, y lo que se escribe
  se guarda en el acto. Los [nodos con formulario](#nodos-con-formulario) son
  los de la paleta; los demás se editan como JSON.
- **Nodos de configuración** (un `tls-config`, un panel…): se crean y se cambian
  desde el formulario del nodo que los usa, con «+ Nuevo» y «Editar».
- **Contraseñas, claves y certificados**: el formulario dice si hay uno guardado,
  pero no lo enseña ni lo pide a ferrored. No tocarlo lo deja como está; para quitarlo
  está «Borrar lo guardado». Lo que se escribe no va al borrador del navegador ni a
  lo que se copia: si se recarga la página antes de desplegar, hay que
  volver a escribirlo.
- **Paneles**: ver [más abajo](#dibujar-un-panel).
- **Teclado**: Ctrl+Z y Ctrl+Mayús+Z deshacen y rehacen, Ctrl+C, Ctrl+X y
  Ctrl+V copian, cortan y pegan (el mismo JSON que exporta e importa Node-RED),
  Supr borra, Ctrl+A lo elige todo y las flechas mueven lo elegido.
- **Moverse**: la rueda desplaza, con Ctrl acerca y aleja, y con el botón
  central o derecho se arrastra el lienzo.
- **Desplegar**: si ferrored rechaza el flujo, el nodo culpable queda en rojo y
  sigue en marcha lo anterior. Lo que falta por desplegar se guarda en el
  navegador, sin contraseñas, y se recupera al volver a abrirlo.
- **Probar**: el botón de `inject` envía su mensaje, y el de `debug` lo activa o
  lo calla. Los mensajes y los errores salen abajo, con el nodo que los envía, y
  el estado de cada nodo, debajo de su dibujo.
- **Ocultar la depuración**: el botón «Depuración», arriba, quita ese panel y deja
  su sitio al lienzo. Los mensajes se siguen guardando (los 500 últimos), y el
  botón dice cuántos han llegado y cuántos son errores. El navegador recuerda la
  elección.
- **Arreglar un fichero que no arranca**: si un nodo de `flows.json` está mal
  configurado, el diseñador se abre igual, con los flujos parados, y dice qué
  nodo es. Al corregirlo y desplegar, arrancan.
- **[Subflujos](#subflujos)**: «+ Subflujo nuevo», en la paleta o en el formulario de
  la pestaña, crea uno vacío y lo abre. Dentro se trabaja como en una pestaña, y
  encima del lienzo se ve qué subflujo es, cuántas instancias tiene y el botón para
  volver. Sin nada elegido, el formulario pone y quita la entrada, las salidas y la
  salida de estado, que se mueven, se cablean y se borran como un nodo; también se
  conectan desde su propio formulario, sin ratón. Al quitar una salida, los cables de
  todas las instancias siguen a la suya. Se usan desde la paleta (el lápiz de al lado
  los abre) o desde el buscador del lienzo, y no dejan meter uno dentro de sí mismo.
  Borrar un subflujo borra sus instancias, después de preguntar. `category`, `color`,
  `icon` y `meta` se conservan sin enseñarse. Lo que mandan los `debug` de
  dentro sale con el nombre de la instancia delante. Un `inject` de dentro no tiene
  botón: el que está en marcha es el de cada instancia.
- **Convertir en subflujo**: el botón del formulario mete los nodos elegidos en un
  subflujo nuevo y deja en su sitio una instancia con los mismos cables. Los de fuera
  tienen que llegar a un solo nodo; si no, lo dice y no cambia nada. Como en Node-RED,
  los enlaces `link` que cruzan el borde se quitan y los ámbitos de `catch`, `status` y
  `complete` se quedan como estaban; el diseñador avisa de lo que deja de funcionar.
- **Copiar subflujos**: una instancia se copia con su subflujo y los que tenga dentro.
  Al pegarla donde ya están, se usan los que hay; si el que hay es distinto, no se toca:
  lo pegado trae el suyo aparte, con el mismo nombre, y se avisa. Los nodos de
  configuración de fuera del subflujo no van en la copia.
- **Variables de un subflujo**: la lista está en su formulario, con los valores por
  defecto, y el de cada instancia enseña las mismas con lo que vale allí. Lo que no se
  cambia sigue al valor por defecto y no se escribe en la instancia; lo cambiado se
  marca y se puede devolver. Un valor puede ser también un nodo de configuración, que
  se elige de una lista. Al cambiar el nombre de una variable, las instancias conservan
  su valor (en Node-RED se pierde); lo que la nombre dentro hay que cambiarlo a mano.
  Las que una instancia tenga y el subflujo ya no, se ven aparte y se pueden quitar. Si
  la variable trae una etiqueta (`ui.label`), es la que se enseña; el resto de `ui` se
  conserva. Las de tipo `cred` y `jsonata` no se ofrecen: si vienen en un fichero se
  conservan, sin enseñar su valor, y se avisa de que no dejan desplegar.
- **Grupos**, los de Node-RED (nodos `group`): «Agrupar» (Ctrl+Mayús+G) mete lo
  elegido en un grupo nuevo y «Desagrupar» (Ctrl+Mayús+U) lo deshace sin tocar los
  nodos. Un grupo se elige por el borde, el fondo o el nombre; al arrastrarlo,
  moverlo con las flechas, copiarlo o borrarlo va con todo lo que contiene,
  también los grupos de dentro. Un nodo suelto entra al soltarlo dentro y, para
  sacarlo o llevarlo a otro grupo, están los botones del formulario. Solo se agrupa
  lo que está al mismo nivel, y un grupo que se queda vacío desaparece. Se cambian
  el nombre y el estilo; `env` e `info` se conservan sin enseñarse. Si el color del
  nombre no se lee sobre su fondo, se dibuja en claro o en oscuro sin cambiar el
  fichero.
- **Variables de la pestaña**: sin nada elegido, el formulario es el de la
  pestaña, con la lista de sus [variables de entorno](#variables-de-la-pestaña).
  Avisa de los nombres repetidos y de los valores que no valen. De una credencial
  solo se ve si está puesta: no se enseña, no se copia y no va al borrador del
  navegador, y al cambiarle el nombre hay que volver a escribirla.
- **Lo que no conoce lo conserva**: los nodos de terceros vuelven al fichero tal
  como estaban.

La página (`disenador/`) son módulos de JavaScript sin compilación ni
dependencias, incrustados en el binario. Al compilar sin `--release` se leen
del código fuente en cada petición: basta con recargar la página para ver un
cambio. Los nodos se describen con un JSON junto a su código
(`src/nodes/json.json`, por ejemplo); el formato está en
`src/nodes/descriptions.rs`.

Las pruebas de la página van aparte de `cargo test`:

```sh
node --test disenador/pruebas/modelo.test.mjs      # el modelo, sin navegador
npm install --no-save playwright && npx playwright install chromium
cargo build --features disenador,panel && node --test disenador/pruebas/*.test.mjs
```

### Nodos con formulario

La paleta tiene los nodos del binario que se ejecuta, así que algunos dependen de
las [features](#uso) con que se compile:

| Grupo | Nodos | Feature |
|---|---|---|
| Comunes | `inject`, `debug`, `catch`, `status`, `complete`, `cronplus` | |
| Enlaces | `link in`, `link out`, `link call` | |
| Proceso | `function`, `change`, `switch`, `delay`, `range`, `rbe`, `trigger`, `template`, `json`, `csv`, `xml`, `rhai` | |
| Secuencias | `split`, `join`, `batch`, `sort` | |
| Cola en memoria | `memqueue in`, `memqueue out`, `memqueue ack`, `memqueue resend`, `memory-queue` | |
| Ficheros y programas | `file in`, `file` y, con `exec`, `exec` | `exec` |
| TCP | `tcp in`, `tcp out`, `tcp request` y, con `tls`, `tls-config` | `tls` (de serie) |
| MQTT | `mqtt in`, `mqtt out`, `mqtt-broker` | |
| HTTP y WebSocket | `http in`, `http response`, `http request` (elegir certificados pide `https`) | |
| HTTP y WebSocket | `websocket in`, `websocket out`, `websocket-listener`, `websocket-client` | `websocket` |
| OPC UA | `OpcUa-Item`, `OpcUa-Client`, `OpcUa-Endpoint` | `opcua` (de serie) |
| SQL Server | `MSSQL`, `MSSQL-CN` | `mssql` |
| Paneles | los `ui-*` | `panel` |

Cada nodo tiene su icono, y los de un mismo grupo, el mismo color. Los dos salen de
su descripción (`icon` y `category`): los campos `icon` y `color` que traiga un nodo
de Node-RED se conservan en el fichero, pero no cambian el dibujo.

Para verlos todos:

```sh
cargo run --release --features disenador,panel,websocket,https,mssql,exec -- --disenador
```

Los formularios ofrecen lo que ferrored soporta. Si un flujo importado trae otra
cosa, se conserva y se ve en «Editar como JSON».

### Lo que añade a la API

Añade tres cosas a la API: `GET /disenador/nodos`, con las descripciones de los
nodos de ese binario y si las páginas de los flujos están en su mismo puerto
(`mounted`); el campo `node` (el id del nodo culpable) en la
respuesta a un despliegue rechazado, y `?valores=user` en `GET /credentials/…`, que
limita a esos campos los valores que se envían (de los demás, solo si están puestos). `GET /flows/state` dice `stop` cuando los
flujos no han podido arrancar, con el motivo (`message`) y el nodo (`node`).

## Los paneles

Con la feature `panel` (que incluye `http`), ferrored sirve páginas para ver lo
que hacen los flujos desde un navegador, también el del móvil:

```sh
cargo run --features panel -- examples/panel.json   # http://localhost:1880/dashboard
```

Son los nodos `ui-*` de Dashboard 2 de FlowFuse
(`@flowfuse/node-red-dashboard` 1.41.0) y su `ui-led`, con sus mismos campos: un panel hecho
en Node-RED se abre en ferrored sin tocar su JSON, y al revés. La página es
propia (carpeta `panel/`, JavaScript sin compilación, dentro del binario). Su
única dependencia es [uPlot](https://github.com/leeoniya/uPlot) 1.6.32 (MIT),
para las gráficas, que va tal cual en `panel/vendor/`. No hay ninguna opción
para encenderlos: si el flujo tiene un `ui-base`, el panel se abre en su ruta,
en el mismo servidor que los `http in`.

### Dibujar un panel

Con [el diseñador de ferrored](#el-diseñador-de-ferrored):

```sh
cargo run --features disenador,panel -- --disenador examples/panel.json
```

Los widgets están en la paleta, en «Paneles». Al poner el primero se crean su
panel, una página, un grupo y un tema. El botón «Paneles», arriba, enseña qué
hay en cada página y en qué orden sale: ahí se añaden páginas y grupos, se
ordenan, se cambian sus nombres, rutas, columnas y colores, y se abren en el
navegador (si no se sirven en otro puerto con `--http`). El formulario de cada
widget ofrece solo lo que ferrored soporta; lo demás que traiga un panel de
Dashboard 2 se conserva. Borrar una página o un grupo borra también los widgets
que tenga, después de preguntar.

También sirve el editor de Node-RED ([`--editor`](#el-editor-de-node-red)) con
`@flowfuse/node-red-dashboard` instalado en su carpeta.

### Quién puede entrar

Sin más, los paneles **solo responden a la propia máquina**, aunque el servidor
escuche en toda la red, y rechazan lo que llegue a través de un proxy. Para
abrirlos a la red hace falta un fichero de usuarios, con el mismo formato que
el de [`--admin-usuarios`](#usuarios-y-contraseñas) (puede ser el mismo):

```sh
ferrored --panel-usuarios usuarios.json mis-flujos.json
```

Con el permiso `read` solo se puede mirar; con `*`, también mandar. Los nombres
de host con los que se llega, si no son una IP, `localhost` o `.local`, se
indican con `--admin-host`, como en la API de administración. ferrored no tiene
HTTPS: fuera de una red de confianza, ponle delante un proxy que lo tenga.

Un panel no es un sistema de seguridad: una parada de emergencia no puede
depender de un navegador ni de la red.

### Cómo se comportan

- Cada navegador recibe, como mucho cada 100 ms, lo último de cada widget. Un
  dato muy rápido o una pantalla lenta no acumulan mensajes.
- Los valores se conservan de un despliegue a otro, pero no al reiniciar
  ferrored: hasta que llega un mensaje, el widget dice «sin datos todavía».
- Si se corta la conexión, la página lo dice arriba, atenúa los valores, que son
  de antes, y vuelve a conectar sola. Un corte sin cierre (un cable suelto) se
  nota en unos 12 segundos, o en 2 si se intenta mandar algo.
- `msg.enabled` y `msg.visible` deshabilitan y esconden cualquier widget, y
  `msg.ui_update` cambia en marcha su texto, sus colores, sus límites o sus
  opciones, con los nombres de Dashboard 2.

### Las órdenes

Un botón, un interruptor, un deslizador o una lista no se quedan donde los pone
el dedo: enseñan lo que ferrored confirma. Una orden vale 2 segundos. Si en ese tiempo
no se confirma, el mando vuelve atrás y la página dice si la orden no ha salido
o si no se sabe. Sin conexión los mandos se bloquean y **no se guarda nada para
después**: tres clics con la red cortada no mandan nada al volver.

Al pulsar, la página pide permiso y solo manda la orden si la respuesta llega a
tiempo, así que tampoco sale tarde una que se haya quedado atascada en la red.

ferrored comprueba cada orden (permiso, widget habilitado, valor dentro de los
límites, que la opción exista, que una fecha sea una fecha) sin fiarse de la
página, y la apunta en el registro con quién la ha dado. De un campo de
contraseña no apunta lo escrito. Al flujo le llega en `msg._client`: `socketId`, `socketIp` y, si hay
usuarios, `user.username`.

Lo que alguien va escribiendo solo está en su pantalla hasta que lo envía. No se
lo borran ni los mensajes que llegan, ni un corte de conexión, ni un despliegue
que no quite el widget; al volver la conexión no se manda solo.

Un botón que manda algo al apretar y otra cosa al soltar no sirve para mantener
una máquina en marcha mientras se pulsa: si se corta la red con el botón
apretado, la orden de soltar no llega.

### HTML con datos (`ui-template`)

Una `ui-template` enseña HTML relleno con el último mensaje. Tiene la sintaxis
de Dashboard 2, que es la de Vue, pero **ferrored no ejecuta código del flujo en
la página**: ni `<script>`, ni componentes de Vuetify, ni `send()`. Lo que se
escribe aquí funciona igual allí; al revés, solo la parte que enseña datos.

```html
<template>
  <div v-if="msg.payload">
    <h3 :title="msg.topic">{{ msg.payload.nombre }}</h3>
    <p v-if="msg.payload.temp > 30" class="alta">{{ msg.payload.temp.toFixed(1) }} °C</p>
    <p v-else>Normal</p>
    <span v-for="(kilos, envase) in msg.payload.envases" :key="envase"
      :style="{ width: kilos + 'px', background: 'teal' }">{{ envase }}</span>
    <img v-if="msg.payload.foto" :src="'data:image/jpeg;base64,' + msg.payload.foto" alt="">
  </div>
</template>
<style>.alta { color: crimson; }</style>
```

- **Directivas**: `{{ }}`, `v-if`, `v-else-if`, `v-else`, `v-for` (listas, objetos,
  números y textos), `v-show`, `v-text` y `:atributo`.
- **Expresiones**: `msg`, `value` (que es `msg.payload`) y las variables de `v-for`;
  operadores, `? :`, `??`, `?.`, textos con `` `${…}` ``, listas y objetos; los métodos
  `toFixed`, `toString`, `toUpperCase`, `toLowerCase`, `trim`, `slice`, `includes`,
  `startsWith`, `endsWith`, `indexOf`, `split`, `join`, `replace` (de un texto),
  `padStart` y `padEnd`; y `Number`, `String`, `Boolean`, `Math.round`, `floor`, `ceil`,
  `trunc`, `abs`, `min` y `max`, `Object.keys` y `values`, y `JSON.stringify`. Lo demás
  se calcula antes, en un `function`.
- **Etiquetas**: las de texto, listas, tablas, enlaces e imágenes, y `details`,
  `meter` y `progress`. De atributos, `class`, `style`, `title`, `lang`, `dir`,
  `role`, `hidden`, `aria-*` y los propios de cada una (`href`, `src`, `colspan`…).
- **Estilos**: los de `<style>` valen solo en esa template. En un atributo van
  como objeto (`:style="{ color: msg.color }"`), no como un texto.
- **Fotos**: van en el mensaje, en base64. La página no pide imágenes a otros
  sitios.

Lo que no se puede usar no impide desplegar: sale un aviso, también en
«Depuración», que dice qué hay que cambiar, y el resto se ve. Para mandar algo
están los botones y los demás mandos; para tablas, `ui-table`; para gráficas,
`ui-chart`, o unos recuadros de color con `v-for`.

El HTML se lee y se filtra en ferrored, y las expresiones las calcula ferrored. A
la página le llegan solo etiquetas, atributos y textos ya calculados, los crea de
uno en uno y vuelve a comprobar cada etiqueta. Un dato nunca se lee como HTML ni
como plantilla, y `msg.ui_update` no puede cambiar `format`: quien publique en un
tema MQTT no puede cambiar la página.

Límites: un mensaje de 10 MB; 8 MB de fotos por template, en base64 (unos 6 MB de
fichero); 5000 etiquetas y textos, y 200 KB sin contar las fotos. Una foto va a
cada pantalla a trozos, entre lo demás, y solo si ha cambiado. Con una red lenta
se salta las de en medio.

**Pasar una template del Dashboard antiguo** (`ui_template`, con AngularJS) a esta:

| Antes | Ahora |
| ----- | ----- |
| `ng-if="msg.ok"` y `ng-if="!msg.ok"` | `v-if="msg.ok"` y `v-else` |
| `ng-repeat="x in msg.payload"` | `v-for="x in msg.payload"` |
| `ng-repeat="(k, v) in msg.payload"` | `v-for="(v, k) in msg.payload"`: el valor va primero |
| `ng-src="data:image/jpeg;base64,{{msg.foto}}"` | `:src="'data:image/jpeg;base64,' + msg.foto"` |
| `ng-style="{color: msg.color}"`, `ng-class` | `:style="{ color: msg.color }"`, `:class` |
| `ng-bind-html="msg.payload"` | no hay: separa los datos y escribe el HTML en la template |
| `{{msg.temp \| number:1}}` | `{{ msg.temp.toFixed(1) }}` |
| `ng-click="send(…)"`, `<script>` | un `ui-button`, y los cálculos en un `function` |

Por ejemplo, esta:

```html
<div ng-if="msg.payload.hay">
  <b>Silo {{msg.payload.silo}}</b><br>
  <img ng-src="data:image/jpeg;base64,{{msg.payload.foto}}">
</div>
<div ng-if="!msg.payload.hay">Sin foto</div>
```

queda así:

```html
<template>
  <div v-if="msg.payload?.hay">
    <b>Silo {{ msg.payload.silo }}</b><br>
    <img :src="'data:image/jpeg;base64,' + msg.payload.foto" alt="Foto del silo">
  </div>
  <div v-else>Sin foto</div>
</template>
```

Si la foto sale de un `file in` o de un `http request` como bytes, pásala antes a
base64.

Otras diferencias con la de Dashboard 2:

- Lo que falta está vacío: `msg.payload.nombre` antes del primer mensaje no da un
  error. Para que funcione también allí, pon `msg.payload?.nombre` o un `v-if`.
- `msg` es el último mensaje entero. Dashboard 2 lo mezcla en la página con los
  anteriores, hasta que se recarga.
- Las etiquetas empiezan sin los estilos de Vuetify: sus clases (`text-h5`,
  `d-flex`…) no hacen nada.
- `storeOutMessages`, `resendOnRefresh` y `head` se conservan y no hacen nada: la template
  no manda mensajes, y el último valor siempre se enseña al recargar.
- Un objeto o una lista son iguales (`===`) a otros con lo mismo dentro.

### Diferencias con Dashboard 2

- El texto se enseña siempre como texto. Dashboard 2 interpreta el HTML de los
  mensajes, así que quien publique en un tema MQTT puede cambiar la página.
- `ui-template` solo enseña datos: ver [HTML con datos](#html-con-datos-ui-template).
- Los widgets de terceros, salvo `ui-led`, no están: su sitio lo ocupa un
  recuadro que dice qué nodo falta, y el resto del panel funciona.
- Las opciones que solo cambian el aspecto y no están soportadas (iconos, clases
  CSS, estilos de navegación) no impiden el despliegue: avisan en el
  registro y el panel se pinta lo más parecido posible.
- Un widget sin grupo, o en un grupo sin página, es un error al desplegar; en
  Dashboard 2 no se ve.
- Dashboard 2 guarda los clics hechos sin red y los envía al volver; ferrored no.
- Tras arrancar, un interruptor o un deslizador sin valor dicen «sin datos
  todavía» en vez de aparecer apagados o a cero. Al pulsar un interruptor así se
  manda el valor de encendido.
- Solo hay unos pocos iconos (`alert`, `arrow-*`, `bell`, `check`, `close`,
  `fire`, `home`, `lightbulb`, `lock`, `minus`, `pause`, `play`, `plus`, `power`,
  `refresh`, `stop`, `thermometer`, `water`); los demás no se pintan.
- En una lista solo se pueden elegir sus opciones; en Dashboard 2, si deja
  escribir, un texto cualquiera manda un mensaje sin `payload`. El cuadro para
  buscar sale con más de ocho opciones. Con «enviar al cerrar» solo sale algo si
  lo elegido ha cambiado, y Escape deja lo que había. Al quitar lo elegido se
  manda `null` (un array vacío si se pueden elegir varias).
- Salir de un campo sin haber cambiado nada no manda nada; Dashboard 2 repite el
  valor. Un correo mal escrito o un número fuera de los límites no se envían y el
  campo dice por qué; Dashboard 2 los envía, el número recortado. Borrar un campo
  con el aspa manda `null`, y vaciar un número, también.
- Lo escrito en un campo de contraseña (también en un formulario) sale hacia el
  flujo y nada más: no se enseña en otras pantallas, y lo que llega a la entrada
  para ese campo no se manda a los navegadores.
- En un formulario el botón de enviar está siempre activo: si falta algo, lo
  señala. Lo que llega a la entrada rellena los campos, también en las pantallas
  que se abren después, menos los que alguien ya ha tocado. Un campo sin nombre
  (`key`), o dos con el mismo, es un error al desplegar.
- Cada campo admite 10 000 caracteres, y una orden entera unos 60 KB.
- Una tabla guarda como mucho 1000 filas y 1 MB; una fila, 50 000 caracteres. Al
  añadir se van las más viejas; al sustituir, sobran las últimas y sale un aviso.
  Si las columnas salen de los datos, se enseñan 50.
- Al pulsar en una tabla sale la fila que tiene ferrored, no la que diga la
  página; si acaba de cambiar por otra, todavía vale unos segundos. Lo que se
  ordena, busca o elige es de cada pantalla.
- En una tabla, el HTML sale como texto y un enlace solo puede ser `http`,
  `https`, `mailto` o `tel`. La página no pide imágenes a otros sitios, salvo que
  una tabla tenga una columna de imágenes.
- Una tabla que se añade deja lo que había si llega un mensaje sin `payload`;
  Dashboard 2 la vacía. El corte de 576 píxeles para ponerla en fichas funciona;
  en Dashboard 2 no hace nada.
- Un aviso no pone el cursor en su campo si alguien está escribiendo en otro. Lo
  cierra quien lo tiene delante cuando ferrored confirma su orden. A quien solo
  puede mirar se le cierra sin mandar nada. Si la conexión se corta un momento, el
  último de cada nodo sale al volver (hasta 15 segundos después).
- Cada nodo tiene un aviso a la vez en cada pantalla, como en Dashboard 2, con
  10 000 caracteres como mucho. Los más viejos que los últimos 50 ya no se pueden
  contestar.
- `ui-progress` admite un número escrito como texto; Dashboard 2 se queda a cero.
- `ui-led` dice su valor también como texto (al pasar por encima y en los
  lectores de pantalla) y admite `msg.ui_update`, que el de FlowFuse no tiene.
  Sin `msg.payload` sigue como estaba; allí se pone gris. Un texto o un objeto de
  más de 10 000 caracteres no se compara: se queda gris y avisa.
  `allowColorForValueInMessage` se conserva y no hace nada, igual que allí.
- Un `msg.payload` que no es ninguna de las opciones da un aviso. Como en
  Dashboard 2, el grupo de botones se queda sin marcar y los demás no cambian.
- Los valores de un interruptor o un botón que salen del contexto se leen al
  mandar, no al desplegar. `msg.payload` no numérico en un deslizador da un aviso.
- `msg.ui_update` cambia los mismos campos que en Dashboard 2 y se queda tras un
  despliegue, hasta reiniciar ferrored. Pasa por las mismas comprobaciones que la
  configuración del nodo: si algo no vale (un mínimo mayor que el máximo, unas
  opciones que no son una lista), avisa y no cambia nada. Lo que Dashboard 2
  olvida al recargar la página, aquí se queda. Hasta 200 000 caracteres por
  widget. Con `msg._client.socketId` en un `ui-notification`, vale para ese aviso
  en esa pantalla.
- Con `msg._client.socketId`, un `ui-control` enseña y esconde solo en esa
  pantalla, hasta que se recargue o pierda la conexión. Dashboard 2 lo deja así
  además para las que se abran después.
- Si una parte del mensaje de un `ui-control` no vale (un nombre que no existe,
  un texto donde va una lista), esa parte no hace nada; las anteriores sí.
- Un grupo o un widget escondido no acepta órdenes, y una página deshabilitada
  deshabilita sus widgets. Esconder no es proteger: los valores llegan igual al
  navegador.
- Volver a cargar la página desde el flujo no recarga una en la que alguien está
  escribiendo. Un `ui-control` y un `ui-link` solo abren direcciones `http`,
  `https`, `mailto` y `tel`, o del mismo servidor. Si el navegador no deja abrir
  otra pestaña, sale un aviso con el enlace.
- Escape cierra cualquier ventana; en Dashboard 2, las de tipo `modal` solo se
  cierran con su botón. Lo que hay dentro sigue recibiendo valores mientras está
  cerrada, tenga o no `keepLoaded`, y lo que estaba a medio escribir se conserva.
  Volver de un corte la deja abierta. Los avisos salen por encima.
- Un botón que va a una página o abre una ventana lo hace cuando ferrored
  confirma su orden. A quien solo puede mirar también le funciona, sin mandar
  nada al flujo. Si la página o la ventana no existe, no se despliega.
- Un widget de una pestaña escondida no acepta órdenes, como los de un grupo
  escondido.
- `ui-event` y los cambios de página también cuentan los de quien solo puede
  mirar, pero sin la consulta de la dirección. Volver de un corte no cuenta como
  abrir la página otra vez, y cada pantalla cuenta como mucho uno cada 100 ms.
- `acceptsClientConfig` solo vale para `ui-notification` y `ui-control`; los
  mensajes a los demás widgets van a todas las pantallas.
- Un widget que alguien está usando (arrastrando, con la lista abierta) cambia de
  aspecto al soltarlo, y lo que se está escribiendo en él no se pierde.
- `msg._client` no lleva `clientId`.
- Las gráficas usan uPlot y no ECharts, así que `chartOptions` no vale. Las
  tartas y las rosquillas son un dibujo propio: la leyenda es una tabla con los
  valores, y sin ella cada trozo lleva su nombre al lado.
- Un histograma guarda las cuentas, no los puntos, y admite 500 tramos.
  `stackSeries` apila las series; en Dashboard 2 no hace nada. Con un tope de
  puntos cuentan solo los últimos de cada serie, 100 000 como mucho; en Dashboard
  2 ese tope no se nota hasta recargar la página.
- Una gráfica guarda como mucho 5000 puntos por serie, 50 series y 500
  categorías. Si una serie de tiempo se pasa, se aclara: queda el mínimo y el
  máximo de cada trozo, así que un pico no se pierde. En los demás ejes se van
  los puntos más viejos.
- Un punto o un valor sin número da un aviso; Dashboard 2 lo ignora.
- `ui-text` enseña los objetos como JSON y corta los textos de más de 10 000
  caracteres. `format` no se usa (Dashboard 2 tampoco lo usa).

Las pruebas de la página:

```sh
cargo build --features panel && node --test panel/pruebas/*.test.mjs   # con Chromium y playwright
```

## Cómo está hecho

- **Un nodo = una tarea de tokio.** Recibe sus mensajes por un canal y los
  procesa de uno en uno (`src/runtime.rs`).
- **Un cable = un `Sender`** hacia el canal de entrada del nodo destino. Si una
  salida va a varios nodos, cada uno recibe su copia del mensaje.
- **Los canales son acotados** (256 mensajes, y hasta 64 más que el nodo ya ha
  sacado para atenderlos de uno en uno): un nodo lento frena a quien le
  envía en vez de acumular memoria sin límite. Es una diferencia deliberada con
  Node-RED y tiene un coste: un bucle en el flujo que multiplique mensajes puede
  bloquearse.
- **El mensaje** es un objeto (`src/msg.rs`) con acceso por ruta:
  `payload.a.b`, `payload.items[0]`.
- **Los valores son un tipo propio, `Variant`** (`src/variant.rs`): lo mismo
  que cabe en JSON y, además, bytes, que son el `Buffer` de Node-RED. Los
  bytes viajan sin codificarse y copiar un mensaje no los duplica: todas las
  copias comparten la misma memoria. Al compararlos con un valor primitivo
  cuentan como su texto, igual que un `Buffer` en JavaScript. Para lo que de
  verdad necesite JSON está `Variant::to_json`, que los escribe como Node.js:
  `{"type": "Buffer", "data": [...]}`.
- **La configuración se compila al desplegar**: rutas, expresiones regulares y
  valores con tipo se validan una vez y no en cada mensaje (`src/value.rs`).
- Las comparaciones imitan la **igualdad laxa de JavaScript** (`"15" > 10`,
  `1 == "1"`) para que los flujos se comporten como en Node-RED.
- **El contexto** (`src/context.rs`) es un almacén en memoria compartido, con
  un ámbito por nodo, uno por pestaña y uno global.
- **`--instancias`** (`src/instances.rs` y `src/supervisor.rs`) arranca este mismo
  binario una vez por instancia, con la entrada estándar conectada al vigilante.
  Cerrarla es lo que la para: vale en todos los sistemas y ocurre sola si el
  vigilante desaparece.
- **`catch`, `status` y `complete` no tienen lógica propia**: al desplegar se
  calcula quién escucha a quién (`src/listeners.rs`) y es el runtime quien les
  entrega los errores, estados y mensajes terminados de los demás nodos.
- **Cada nodo function tiene su propio motor de JavaScript**
  (`src/nodes/function/`). Los mensajes se ejecutan en la propia tarea del
  nodo, sin saltar a otras: pasar de una tarea a otra cuesta más que ejecutar
  una función sencilla. Mientras no hay mensajes, una tarea aparte hace avanzar
  los temporizadores. Si el código no usa `await` se envuelve en una función
  normal y, si no deja microtareas pendientes, el resultado sale sin crear
  ninguna promesa; el orden de salida es el mismo que en Node-RED. El entorno que ve el código
  (`node`, `context`, temporizadores…) está escrito en JavaScript, en
  `prelude.js`, sobre unas pocas funciones nativas. Los valores pasan de Rust
  a JavaScript y al revés directamente, sin texto intermedio (`convert.rs`).

## Añadir un nodo

Un nodo implementa el trait `Node` y se registra con el `type` que usa en
flows.json:

```rust
use anyhow::Result;
use async_trait::async_trait;
use ferrored::{Msg, Node, NodeConfig, NodeContext, Registry};

struct Mayusculas;

#[async_trait]
impl Node for Mayusculas {
    async fn on_msg(&mut self, mut msg: Msg, ctx: &NodeContext) -> Result<()> {
        if let Some(texto) = msg.get("payload").and_then(|v| v.as_str()) {
            let texto = texto.to_uppercase();
            msg.set("payload", texto)?;
        }
        ctx.send(msg).await;
        Ok(())
    }
}

fn build(_cfg: &NodeConfig) -> Result<Box<dyn Node>> {
    Ok(Box::new(Mayusculas))
}

let mut registry = Registry::with_builtins();
registry.register("mayusculas", build);
```

Los valores de un mensaje son `Variant`. Los sencillos se convierten solos
(`msg.set("n", 5)`), los compuestos se escriben con la macro
`variant!({"a": [1, 2]})`, que usa la sintaxis de `serde_json::json!`, y los
binarios se crean con `Variant::bytes(datos)` y se leen con `as_bytes()`.

Los nodos que generan mensajes por su cuenta (temporizadores, sockets…)
implementan también `start` y lanzan sus tareas con `ctx.spawn`, que las
cancela al parar el runtime. Si necesitan cerrar algo con orden, implementan
`stop`. Para avisar de errores y de su estado tienen `ctx.error` y
`ctx.status`. Un nodo de configuración (como `mqtt-broker`) se lee con
`cfg.config_node(id)` y lo que compartan varios nodos de un despliegue (una
conexión, un registro de sesiones) se pide con `ctx.shared(clave, init)`. `src/nodes/inject.rs` y `src/nodes/delay.rs` son
buenos ejemplos.

## Ideas para seguir

- Portar a tests los casos de los specs de Node-RED, nodo a nodo.
- Suscripción dinámica en `mqtt in`.

- OPC UA: `msg.OpcUaEndpoint` y estructuras en `writemultiple`.
- Despliegues parciales («solo nodos modificados») en la API de administración.
- Nodos como módulos WASM cargados en caliente.

## Licencia

ferrored se publica bajo la licencia MIT: ver [LICENSE](LICENSE).
