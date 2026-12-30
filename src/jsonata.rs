//! Expresiones JSONata, con el crate `jsonata-rs`.
//!
//! Las usan el modo «reduce» del nodo `join` y el nodo `sort`. La expresión se
//! valida al construir el nodo (al desplegar) y se vuelve a analizar en cada
//! evaluación, porque el árbol que da `jsonata-rs` vive en una arena que no
//! se puede guardar en el nodo.
//!
//! Como en Node-RED, además de las funciones de JSONata hay
//! `$flowContext(clave[, almacén])`, `$globalContext(clave[, almacén])` y
//! `$env(nombre)`.

use std::cell::RefCell;

use anyhow::{Result, anyhow};
use bumpalo::Bump;
use jsonata_rs::{ArrayFlags, Error, FunctionContext, JsonAta, Value};
use serde_json::{Map, Number, Value as Json};

use crate::context::{ContextKey, Scope, Scopes};
use crate::subflow::Env;

/// Profundidad máxima de evaluación: una recursión sin fin da un error en
/// vez de desbordar la pila del hilo (2 MiB en los hilos de tokio). Da para
/// unas 30 llamadas anidadas de una función recursiva que no sea de cola.
const MAX_DEPTH: usize = 100;

/// Tiempo máximo de una evaluación, en milisegundos: un bucle sin fin (una
/// recursión de cola no aumenta la profundidad) da un error en vez de
/// bloquear el nodo y llenar la memoria.
const TIME_LIMIT_MS: usize = 1000;

/// Una expresión JSONata ya validada.
#[derive(Debug, Clone)]
pub struct Expr {
    source: String,
}

impl Expr {
    /// Analiza la expresión; falla con el mensaje de JSONata si no es válida.
    pub fn compile(source: &str) -> Result<Self> {
        let arena = Bump::new();
        JsonAta::new(source, &arena)
            .map_err(|e| anyhow!("expresión JSONata no válida «{source}»: {e}"))?;
        Ok(Expr {
            source: source.to_string(),
        })
    }

    /// Evalúa la expresión sobre `input` (lo que en JSONata es `$`), con las
    /// variables dadas (`("A", valor)` es `$A`). `None` es el `undefined` de
    /// JSONata: la expresión no ha dado ningún valor.
    pub fn eval(
        &self,
        input: &Json,
        vars: &[(&str, &Json)],
        scopes: &Scopes,
    ) -> Result<Option<Json>> {
        let arena = Bump::new();
        let expr = JsonAta::new(&self.source, &arena)
            .map_err(|e| anyhow!("expresión JSONata no válida «{}»: {e}", self.source))?;
        for (name, value) in vars {
            expr.assign_var(name, to_value(&arena, value));
        }
        expr.register_function("flowContext", 2, flow_context);
        expr.register_function("globalContext", 2, global_context);
        expr.register_function("env", 1, env);
        let input = input.to_string();
        let _scopes = ScopesGuard::set(scopes.clone());
        let result = expr
            .evaluate_timeboxed(Some(&input), Some(MAX_DEPTH), Some(TIME_LIMIT_MS))
            .map_err(|e| {
                anyhow!(
                    "error al evaluar la expresión JSONata «{}»: {e}",
                    self.source
                )
            })?;
        Ok(to_json(result))
    }
}

thread_local! {
    /// Los ámbitos de contexto del nodo que está evaluando una expresión en
    /// este hilo: las funciones nativas de `jsonata-rs` son punteros a
    /// función y no pueden capturar nada.
    static SCOPES: RefCell<Option<Scopes>> = const { RefCell::new(None) };
}

/// Pone los ámbitos mientras dura una evaluación y los quita al acabar.
struct ScopesGuard(Option<Scopes>);

impl ScopesGuard {
    fn set(scopes: Scopes) -> Self {
        ScopesGuard(SCOPES.with(|s| s.replace(Some(scopes))))
    }
}

impl Drop for ScopesGuard {
    fn drop(&mut self) {
        let previous = self.0.take();
        SCOPES.with(|s| s.replace(previous));
    }
}

fn flow_context<'a>(
    ctx: FunctionContext<'a, '_>,
    args: &[&'a Value<'a>],
) -> jsonata_rs::Result<&'a Value<'a>> {
    read_context(ctx, args, Scope::Flow)
}

fn global_context<'a>(
    ctx: FunctionContext<'a, '_>,
    args: &[&'a Value<'a>],
) -> jsonata_rs::Result<&'a Value<'a>> {
    read_context(ctx, args, Scope::Global)
}

/// `$flowContext(clave[, almacén])` y `$globalContext(clave[, almacén])`.
fn read_context<'a>(
    ctx: FunctionContext<'a, '_>,
    args: &[&'a Value<'a>],
    scope: Scope,
) -> jsonata_rs::Result<&'a Value<'a>> {
    let Some(Value::String(key)) = args.first().copied() else {
        return Err(Error::D3137Error(format!(
            "${} necesita una clave de texto",
            ctx.name
        )));
    };
    let store = match args.get(1).copied() {
        None | Some(Value::Undefined | Value::Null) => None,
        Some(Value::String(store)) => Some(store.to_string()),
        Some(_) => {
            return Err(Error::D3137Error(format!(
                "${}: el almacén se indica con un texto",
                ctx.name
            )));
        }
    };
    let key = ContextKey::parse(key.as_str()).map_err(|e| Error::D3137Error(format!("{e:#}")))?;
    let found = SCOPES.with(|s| -> std::result::Result<Option<Json>, String> {
        let scopes = s.borrow();
        let Some(scopes) = scopes.as_ref() else {
            return Ok(None);
        };
        let context = scopes
            .get(scope)
            .store(store.as_deref().or(key.store.as_deref()))
            .map_err(|e| format!("{e:#}"))?;
        Ok(context.get(&key.path).map(|v| v.to_json()))
    });
    match found.map_err(Error::D3137Error)? {
        Some(value) => Ok(to_value(ctx.arena, &value)),
        None => Ok(Value::undefined()),
    }
}

/// `$env(nombre)`: una variable de entorno, o una cadena vacía si no existe.
fn env<'a>(
    ctx: FunctionContext<'a, '_>,
    args: &[&'a Value<'a>],
) -> jsonata_rs::Result<&'a Value<'a>> {
    let Some(Value::String(name)) = args.first().copied() else {
        return Err(Error::D3137Error("$env necesita un nombre de texto".into()));
    };
    // En un subflujo, también las suyas.
    let value = SCOPES.with(|s| match s.borrow().as_ref() {
        Some(scopes) => scopes.env.get(name.as_str()),
        None => Env::default().get(name.as_str()),
    });
    let value = value.map_or_else(|| Json::from(""), |v| v.to_json());
    Ok(to_value(ctx.arena, &value))
}

/// Un valor JSON como valor de JSONata.
fn to_value<'a>(arena: &'a Bump, json: &Json) -> &'a Value<'a> {
    match json {
        Json::Null => Value::null(arena),
        Json::Bool(b) => Value::bool(*b),
        Json::Number(n) => Value::number(arena, n.as_f64().unwrap_or(f64::NAN)),
        Json::String(s) => Value::string(arena, s),
        Json::Array(items) => {
            let array = Value::array_with_capacity(arena, items.len(), ArrayFlags::empty());
            for item in items {
                array.push(to_value(arena, item));
            }
            array
        }
        Json::Object(map) => {
            let object = Value::object_with_capacity(arena, map.len());
            for (k, v) in map {
                object.insert(k, to_value(arena, v));
            }
            object
        }
    }
}

/// Un resultado de JSONata como JSON; `None` si es `undefined`. Las funciones
/// no tienen representación en JSON y salen como `undefined` (en un array o
/// un objeto se omiten). Las claves de los objetos salen ordenadas: la
/// implementación de JSONata no conserva el orden en que se crearon.
fn to_json<'a>(value: &'a Value<'a>) -> Option<Json> {
    Some(match value {
        Value::Undefined
        | Value::Lambda { .. }
        | Value::NativeFn { .. }
        | Value::Transformer { .. } => return None,
        Value::Null => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Number(n) => number(*n),
        Value::String(s) => Json::String(s.to_string()),
        Value::Regex(regex) => Json::String(regex.as_pattern().to_string()),
        Value::Array(..) | Value::Range(..) => {
            Json::Array(value.members().filter_map(to_json).collect())
        }
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            let mut object = Map::new();
            for (k, v) in entries {
                if let Some(v) = to_json(v) {
                    object.insert(k.to_string(), v);
                }
            }
            Json::Object(object)
        }
    })
}

/// Un número de JSONata en JSON: entero si lo es (y cabe), `null` si no es
/// finito (como `JSON.stringify`).
fn number(n: f64) -> Json {
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        Json::Number(Number::from(n as i64))
    } else {
        Number::from_f64(n).map_or(Json::Null, Json::Number)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::context::ContextStores;

    fn scopes() -> Scopes {
        Scopes::new(&Arc::new(ContextStores::default()), "n", "f")
    }

    fn eval(source: &str, input: Json, vars: &[(&str, &Json)]) -> Option<Json> {
        Expr::compile(source)
            .unwrap()
            .eval(&input, vars, &scopes())
            .unwrap()
    }

    #[test]
    fn evaluates_paths_and_variables() {
        let msg = json!({"payload": 3, "topic": "t"});
        assert_eq!(
            eval("$A + payload", msg.clone(), &[("A", &json!(4))]),
            Some(json!(7))
        );
        assert_eq!(eval("topic & \"!\"", msg.clone(), &[]), Some(json!("t!")));
        assert_eq!(eval("nada", msg.clone(), &[]), None);
        assert_eq!(eval("$A / 2", msg, &[("A", &json!(3))]), Some(json!(1.5)));
        assert_eq!(
            eval("{\"b\": 1, \"a\": [1, $sum([1,2])]}", json!({}), &[]),
            Some(json!({"a": [1, 3], "b": 1}))
        );
    }

    #[test]
    fn invalid_expression_fails_to_compile() {
        let err = Expr::compile("$A +").unwrap_err().to_string();
        assert!(err.contains("JSONata"), "{err}");
    }

    #[test]
    fn endless_recursion_is_an_error() {
        let expr = Expr::compile("($f := function($x) { 1 + $f($x + 1) }; $f(0))").unwrap();
        let err = expr
            .eval(&json!({}), &[], &scopes())
            .unwrap_err()
            .to_string();
        assert!(err.contains("U1001"), "{err}");
    }

    #[test]
    fn endless_tail_recursion_times_out() {
        let expr = Expr::compile("($f := function($x) { $f($x + 1) }; $f(0))").unwrap();
        let err = expr
            .eval(&json!({}), &[], &scopes())
            .unwrap_err()
            .to_string();
        assert!(err.contains("U1001"), "{err}");
    }

    #[test]
    fn reads_flow_and_global_context() {
        let scopes = scopes();
        scopes.flow.set("total", 5).unwrap();
        scopes.global.set("cfg.factor", 2).unwrap();
        let expr =
            Expr::compile("$flowContext(\"total\") * $globalContext(\"cfg.factor\")").unwrap();
        assert_eq!(
            expr.eval(&json!({}), &[], &scopes).unwrap(),
            Some(json!(10))
        );
        let expr = Expr::compile("$flowContext(\"x\", \"noexiste\")").unwrap();
        assert!(expr.eval(&json!({}), &[], &scopes).is_err());
    }
}
