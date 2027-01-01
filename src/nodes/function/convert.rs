//! Paso de valores entre Rust y el motor de JavaScript, sin texto intermedio.
//!
//! De JS hacia Rust se sigue a `JSON.stringify` (lo que no es un dato se
//! omite, `toJSON` manda, una estructura circular es un error), con una
//! excepción: los `Uint8Array` (también `Buffer`) y `ArrayBuffer` llegan como
//! bytes. En sentido contrario, los bytes se entregan como `Buffer`.

use rquickjs::function::This;
use rquickjs::object::Property;
use rquickjs::{
    Array, Ctx, Exception, Function as JsFunction, Object as JsObject, String as JsString, Type, TypedArray,
    Value as JsValue,
};

use crate::variant::{Bytes, Object, Variant};

/// Niveles de anidamiento que se aceptan al leer un valor de JavaScript.
const MAX_DEPTH: usize = 128;

/// Por encima de este valor un `f64` ya no distingue enteros consecutivos.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_992.0;

pub fn to_js<'js>(ctx: &Ctx<'js>, value: &Variant) -> rquickjs::Result<JsValue<'js>> {
    Ok(match value {
        Variant::Null => JsValue::new_null(ctx.clone()),
        Variant::Bool(b) => JsValue::new_bool(ctx.clone(), *b),
        Variant::Number(n) => match n.as_i64().and_then(|i| i32::try_from(i).ok()) {
            Some(i) => JsValue::new_int(ctx.clone(), i),
            None => JsValue::new_float(ctx.clone(), n.as_f64().unwrap_or(f64::NAN)),
        },
        Variant::String(s) => JsString::from_str(ctx.clone(), s)?.into_value(),
        Variant::Bytes(bytes) => buffer(ctx, bytes)?,
        Variant::Array(items) => {
            let array = Array::new(ctx.clone())?;
            for (i, item) in items.iter().enumerate() {
                array.set(i, to_js(ctx, item)?)?;
            }
            array.into_value()
        }
        Variant::Object(map) => object_to_js(ctx, map)?.into_value(),
    })
}

/// Unos bytes como `Buffer`: la clase la da el preludio.
pub fn buffer<'js>(ctx: &Ctx<'js>, bytes: &[u8]) -> rquickjs::Result<JsValue<'js>> {
    let array = TypedArray::<u8>::new_copy(ctx.clone(), bytes)?;
    let api: JsObject = ctx.globals().get("__ferrored")?;
    api.get::<_, JsFunction>("buffer")?.call((array,))
}

pub fn object_to_js<'js>(ctx: &Ctx<'js>, map: &Object) -> rquickjs::Result<JsObject<'js>> {
    let object = JsObject::new(ctx.clone())?;
    for (key, value) in map {
        // Se define la propiedad en vez de asignarla: una clave `__proto__`
        // debe ser un dato más, no cambiar el prototipo del objeto.
        let property = Property::from(to_js(ctx, value)?).writable().enumerable().configurable();
        object.prop(key.as_str(), property)?;
    }
    Ok(object)
}

/// `None` si el valor no es un dato: `undefined`, una función o un símbolo.
pub fn from_js<'js>(ctx: &Ctx<'js>, value: JsValue<'js>) -> rquickjs::Result<Option<Variant>> {
    Reader { ctx, ancestors: Vec::new() }.value(value, true)
}

/// Como [`from_js`], para cuando solo vale un objeto corriente (un mensaje).
pub fn object_from_js<'js>(ctx: &Ctx<'js>, value: JsValue<'js>) -> rquickjs::Result<Object> {
    match from_js(ctx, value)? {
        Some(Variant::Object(map)) => Ok(map),
        _ => Err(Exception::throw_type(ctx, "se esperaba un objeto")),
    }
}

struct Reader<'a, 'js> {
    ctx: &'a Ctx<'js>,
    /// Los objetos dentro de los que se está leyendo, para detectar ciclos.
    ancestors: Vec<JsValue<'js>>,
}

impl<'js> Reader<'_, 'js> {
    fn value(&mut self, value: JsValue<'js>, use_to_json: bool) -> rquickjs::Result<Option<Variant>> {
        Ok(match value.type_of() {
            Type::Null => Some(Variant::Null),
            Type::Bool => value.as_bool().map(Variant::Bool),
            Type::Int => value.as_int().map(Variant::from),
            Type::Float => value.as_float().map(number),
            Type::String => match value.as_string() {
                Some(text) => Some(Variant::String(text.to_string()?)),
                None => None,
            },
            Type::BigInt => {
                return Err(Exception::throw_type(self.ctx, "un BigInt no se puede enviar ni guardar"));
            }
            Type::Array | Type::Object | Type::Exception | Type::Promise | Type::Proxy => {
                match value.into_object() {
                    Some(object) => self.object(object, use_to_json)?,
                    None => None,
                }
            }
            _ => None,
        })
    }

    fn object(&mut self, object: JsObject<'js>, use_to_json: bool) -> rquickjs::Result<Option<Variant>> {
        if let Some(bytes) = bytes_of(&object) {
            return Ok(Some(Variant::Bytes(bytes)));
        }
        if use_to_json {
            let to_json: JsValue = object.get("toJSON")?;
            if let Some(to_json) = to_json.as_function() {
                // Así salen las fechas como texto ISO. Como en `JSON.stringify`,
                // al resultado ya no se le vuelve a preguntar.
                let replaced: JsValue = to_json.call((This(object),))?;
                return self.value(replaced, false);
            }
        }

        if self.ancestors.iter().any(|seen| seen == object.as_value()) {
            return Err(Exception::throw_type(self.ctx, "la estructura es circular"));
        }
        if self.ancestors.len() >= MAX_DEPTH {
            return Err(Exception::throw_range(self.ctx, "la estructura está demasiado anidada"));
        }
        self.ancestors.push(object.as_value().clone());
        let read = self.children(&object);
        self.ancestors.pop();
        read.map(Some)
    }

    fn children(&mut self, object: &JsObject<'js>) -> rquickjs::Result<Variant> {
        if let Some(array) = object.as_array() {
            let mut items = Vec::with_capacity(array.len());
            for i in 0..array.len() {
                // Lo que no es un dato deja un hueco, para no mover el resto.
                items.push(self.value(array.get(i)?, true)?.unwrap_or(Variant::Null));
            }
            return Ok(Variant::Array(items));
        }
        let mut map = Object::new();
        for key in object.keys::<String>() {
            let key = key?;
            if let Some(value) = self.value(object.get(key.as_str())?, true)? {
                map.insert(key, value);
            }
        }
        Ok(Variant::Object(map))
    }
}

/// Los números enteros se guardan como enteros, igual que si vinieran de JSON.
fn number(f: f64) -> Variant {
    if f.fract() == 0.0 && f.abs() < MAX_SAFE_INTEGER {
        Variant::from(f as i64)
    } else {
        Variant::from(f)
    }
}

/// Los bytes de un `Uint8Array` o de un `ArrayBuffer`, copiados.
pub fn bytes_of(object: &JsObject<'_>) -> Option<Bytes> {
    // SAFETY: la vista sobre la memoria del motor se copia aquí mismo, sin
    // ejecutar JavaScript mientras tanto. Un buffer desconectado no da vista.
    let view = unsafe {
        if let Some(array) = object.as_typed_array::<u8>() {
            Some(array.as_bytes())
        } else {
            object.as_array_buffer().map(|buffer| buffer.as_bytes())
        }
    }?;
    Some(view.map_or_else(Bytes::new, Bytes::copy_from_slice))
}
