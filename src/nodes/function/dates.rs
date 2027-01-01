//! Las fechas con idioma y zona horaria del nodo `function`
//! (`toLocaleString`…). El formato está en `dates.js` y cómo escribe cada
//! idioma, en `locales.js`; aquí, las zonas horarias.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use rquickjs::convert::List;
use rquickjs::{Ctx, Function as JsFunction, Object as JsObject, Value as JsValue};

const SOURCE: &str = include_str!("dates.js");
const LOCALES: &str = include_str!("locales.js");

/// Deja en `host.loadDates` lo que evalúa el código la primera vez que hace falta.
pub(super) fn install<'js>(ctx: &Ctx<'js>, host: &JsObject<'js>) -> rquickjs::Result<()> {
    let load = |ctx: Ctx<'js>| -> rquickjs::Result<JsValue<'js>> {
        let locales: JsValue = ctx.eval(LOCALES)?;
        let zone_at = JsFunction::new(ctx.clone(), |name: Option<String>, ms: f64| {
            zone_at(name.as_deref(), ms).map(|(minutes, name)| List((minutes, name)))
        })?;
        let define: JsFunction = ctx.eval(SOURCE)?;
        define.call((locales, zone_at))
    };
    host.set("loadDates", JsFunction::new(ctx.clone(), load)?)
}

/// Los minutos que hay que sumar a UTC en una zona (sin nombre, la del proceso)
/// en ese instante y su abreviatura, como «CEST». Nada si no se conoce.
///
/// Las zonas salen de las del sistema y, si no las tiene, de las que lleva el
/// propio programa.
fn zone_at(name: Option<&str>, ms: f64) -> Option<(f64, String)> {
    let zone = match name {
        Some(name) => {
            // Están en la carpeta de las zonas, pero no son nombres de zonas.
            let folded = name.to_ascii_lowercase();
            let other = ["localtime", "posixrules", "factory", "leapseconds"];
            let copies = ["posix/", "right/"];
            if other.contains(&folded.as_str()) || copies.iter().any(|p| folded.starts_with(p)) {
                return None;
            }
            TimeZone::get(name).ok().filter(|zone| !zone.is_unknown())?
        }
        None => TimeZone::try_system().ok()?,
    };
    // Las fechas de JavaScript llegan más lejos: fuera, vale la regla del borde.
    let (min, max) = (Timestamp::MIN, Timestamp::MAX);
    let ms = (ms as i64).clamp(min.as_millisecond(), max.as_millisecond());
    let info = zone.to_offset_info(Timestamp::from_millisecond(ms).ok()?);
    let minutes = f64::from(info.offset().seconds()) / 60.0;
    // Node.js llama UTC a la zona GMT; Londres en invierno sí es GMT.
    let gmt = |name: &str| name.trim_start_matches("etc/").starts_with('g');
    let abbreviation = match info.abbreviation() {
        "GMT" if name.is_some_and(|name| gmt(&name.to_ascii_lowercase())) => "UTC",
        abbreviation => abbreviation,
    };
    Some((minutes, abbreviation.to_string()))
}

#[cfg(test)]
mod tests {
    use super::zone_at;

    #[test]
    fn zones_with_daylight_saving() {
        let at = |name, ms| zone_at(Some(name), ms);
        let (winter, summer) = (1_767_182_400_000.0, 1_782_820_800_000.0);
        assert_eq!(at("Europe/Madrid", winter), Some((60.0, "CET".into())));
        assert_eq!(at("europe/madrid", summer), Some((120.0, "CEST".into())));
        assert_eq!(at("UTC", summer), Some((0.0, "UTC".into())));
        assert_eq!(at("Asia/Kolkata", winter).unwrap().0, 330.0);
        // El 29 de marzo de 2026, a la 1:00 UTC.
        assert_eq!(at("Europe/Madrid", 1_774_745_999_999.0).unwrap().0, 60.0);
        assert_eq!(at("Europe/Madrid", 1_774_746_000_000.0).unwrap().0, 120.0);
        for far in [-8.64e15, 8.64e15] {
            assert!(at("Europe/Madrid", far).is_some(), "{far}");
        }
    }

    #[test]
    fn unknown_zones() {
        for name in [
            "Marte/Olimpo",
            "",
            "../Madrid",
            "localtime",
            "posix/Europe/Madrid",
            "Etc/Unknown",
            "/etc/passwd",
        ] {
            assert_eq!(zone_at(Some(name), 0.0), None, "{name}");
        }
    }

    /// Las zonas que lleva el programa, para donde el sistema no las tiene.
    #[test]
    fn zones_are_bundled() {
        let bundled = jiff::tz::TimeZoneDatabase::bundled();
        assert!(bundled.get("Europe/Madrid").is_ok());
    }
}
