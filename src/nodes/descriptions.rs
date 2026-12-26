//! Descripciones de los nodos para el diseñador (`disenador/`): un fichero
//! JSON por tipo, junto al código del nodo, con lo que hace falta para pintarlo
//! y para generar su formulario. ferrored no las usa para ejecutar nada.
//!
//! Cada una tiene:
//!
//! - `type`, `category` (su grupo en la paleta) y `help`.
//! - `inputs`: 0 o 1.
//! - `outputs`: cuántas salidas tiene; un número, `{"field": campo}` si lo dice
//!   un campo o `{"list": campo, "field": campo}` si hay una por elemento de
//!   una lista (y el número se guarda en `field`).
//! - `defaults`: los campos de un nodo recién creado, los de Node-RED.
//! - `fields`: los controles del formulario, en orden: `name` (el campo de
//!   flows.json), `label`, `kind` y, si solo se enseña a veces, `when` (los
//!   valores que tienen que tener otros campos).
//!
//! Las clases (`kind`) son `text`, `number` (con `text`, se guarda como
//! cadena), `bool`, `select`, `code`, `typed` (un valor y, en `typeName`, su
//! tipo), `list` (elementos con sus propios `fields`), `nodes` (el ámbito de
//! `catch` y `status`) y las propias de `inject`, `props` y `schedule`.
//!
//! Una opción que el nodo no soporta no se ofrece: `tests/disenador.rs`
//! comprueba que el nodo acepta todo lo que hay en su descripción.

use serde_json::Value;

const DESCRIPTIONS: &[&str] = &[
    include_str!("inject.json"),
    include_str!("debug.json"),
    include_str!("catch.json"),
    include_str!("status.json"),
    include_str!("function/function.json"),
    include_str!("change.json"),
    include_str!("switch.json"),
    include_str!("delay.json"),
    include_str!("template/template.json"),
    include_str!("json.json"),
];

/// Todas las descripciones, en el orden de la paleta.
pub fn all() -> Vec<Value> {
    // Van dentro del binario: un test comprueba que todas son JSON válido.
    DESCRIPTIONS
        .iter()
        .filter_map(|text| serde_json::from_str(text).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_description_is_valid_json() {
        assert_eq!(all().len(), DESCRIPTIONS.len());
    }
}
