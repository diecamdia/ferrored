<!--
Gracias por contribuir. Lee CONTRIBUTING.md antes de abrir el PR: las reglas
están numeradas (R1.1, R2.4…) y este PR se revisará contra ellas.
Marca cada casilla; si algo no aplica, márcala y escribe «no aplica».
-->

## Qué cambia

<!-- Una o dos frases. Un PR, una sola cosa (R8.1). -->

## Referencia de Node-RED (R2.1)

<!-- Paquete y versión que imita: núcleo de Node-RED x.y o paquete npm y versión. «No aplica» si no toca nodos. -->

## Dependencias nuevas (R5.1)

<!-- Para qué, alternativas miradas, licencia y tamaño del binario de release antes/después. «Ninguna» si no hay. -->

## Diferencias con Node-RED (R2.5, R6.3)

<!-- Qué se comporta distinto y dónde está documentado en el README. «Ninguna» si no hay. -->

## Lista de comprobación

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
