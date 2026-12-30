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
//! - `caption`: el campo que da nombre al nodo en el lienzo si `name` está vacío,
//!   o un texto con varios: `tcp:{port}`.
//! - `config`: es un nodo de configuración; no va en la paleta ni en el lienzo
//!   y no tiene `category`, `inputs` ni `outputs`.
//! - `defaults`: los campos de un nodo recién creado, los de Node-RED.
//! - `fields`: los controles del formulario, en orden: `name` (el campo de
//!   flows.json), `label`, `kind` y, si solo se enseña a veces, `when` (los
//!   valores que tienen que tener otros campos). Con `more`, va plegado en
//!   «Más opciones», y con `required` se avisa mientras esté vacío.
//!
//! Las clases (`kind`) son `text`, `number` (con `text`, se guarda como
//! cadena), `bool`, `select`, `code`, `typed` (un valor y, en `typeName`, su
//! tipo; con `native`, los números y booleanos no se guardan como cadena; un
//! tipo con `pick` y `options` es algo que se elige, como en `pick`), `list`
//! (elementos con sus propios `fields`; con `ids`, cada uno lleva un `id`), `nodes` (el ámbito de
//! `catch` y `status`), `node` (un nodo de configuración de tipo `type`; con
//! `optional`, el texto de no elegir ninguno), `pick` (una página, un grupo o,
//! con `type`, `widget`, una ventana (`window`) o una pestaña (`tab`; con `of`,
//! solo las de la página que dice ese campo) de un panel), `object` (un objeto con sus
//! propios `fields`), `color`, `colors` (un array de colores), `icon` (uno de
//! los de los paneles), `either` (varias formas de decir lo mismo: `options`,
//! cada una con su `label` y sus `fields`; al pasar a otra se vacían los de la
//! que se deja), `section` (varios `fields` del nodo, plegados bajo un título)
//! y las propias de `inject`, `props` y `schedule`. En un `select`,
//! una opción puede llevar detrás lo que cambia en otros campos al elegirla.
//!
//! Las credenciales no están en `defaults`: van en `credentials` y no se
//! enseñan. Una contraseña o un certificado es de clase `secret` (con `rows`,
//! de varias líneas); un nombre de usuario, `text` con `credential`, y ese sí se ve.
//!
//! Un campo `node` de un tipo que este binario no tiene no sale en el formulario,
//! ni uno con ese tipo en `needs`. Un `text` con `json` avisa si no es JSON.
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
    include_str!("tcp-in.json"),
    include_str!("tcp-out.json"),
    include_str!("tcp-request.json"),
    #[cfg(feature = "tls")]
    include_str!("tls-config.json"),
    include_str!("mqtt-in.json"),
    include_str!("mqtt-out.json"),
    include_str!("mqtt-broker.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/base.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/page.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/group.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/theme.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/text.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/gauge.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/chart.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/button.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/switch.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/slider.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/dropdown.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/radio-group.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/button-group.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/text-input.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/number-input.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/form.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/table.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/progress.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/spacer.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/notification.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/ui-control.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/event.json"),
    #[cfg(feature = "panel")]
    include_str!("panel/link.json"),
];

/// Todas las descripciones, en el orden de la paleta.
pub fn all() -> Vec<Value> {
    // Van dentro del binario: un test comprueba que todas son JSON válido.
    let mut all: Vec<Value> = DESCRIPTIONS
        .iter()
        .filter_map(|text| serde_json::from_str(text).ok())
        .collect();
    let types: Vec<Value> = all.iter().map(|d| d["type"].clone()).collect();
    for description in &mut all {
        if let Some(fields) = description["fields"].as_array_mut() {
            fields.retain(|field| {
                let needs = if field["kind"] == "node" { &field["type"] } else { &field["needs"] };
                needs.is_null() || types.contains(needs)
            });
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_description_is_valid_json() {
        assert_eq!(all().len(), DESCRIPTIONS.len());
    }
}
