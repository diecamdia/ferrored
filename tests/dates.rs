//! Las fechas con idioma y zona horaria en el nodo `function`: cada expresión
//! da lo mismo que en Node.js 22.

mod common;

use common::{deploy, next};
use ferrored::{Msg, Variant};
use serde_json::{Value, json};

/// Cada expresión, con el texto que da en Node.js o el nombre del error.
const CASES: &[(&str, &str)] = &[
    (
        r#"new Date(Date.UTC(2025, 11, 31, 12)).toLocaleString("es-ES", {hour12: false, timeZone: "Europe/Madrid"})"#,
        "31/12/2025, 13:00:00",
    ),
    (
        r#"new Date(Date.UTC(2025, 11, 31, 12)).toLocaleTimeString("es-ES", {hour12: false, timeZone: "Europe/Madrid"})"#,
        "13:00:00",
    ),
    (
        r#"new Date(Date.UTC(2025, 11, 31, 12)).toLocaleDateString("es-ES", {timeZone: "Europe/Madrid"})"#,
        "31/12/2025",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es-ES", {hour12: false, timeZone: "Europe/Madrid"})"#,
        "5/7/2026, 0:05:09",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleTimeString("es-ES", {hour12: false, timeZone: "Europe/Madrid"})"#,
        "0:05:09",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleDateString("es-ES", {timeZone: "Europe/Madrid"})"#,
        "5/7/2026",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es", {timeZone: "Europe/Madrid"})"#,
        "5/7/2026, 0:05:09",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("es", {dateStyle: "full", timeStyle: "long", timeZone: "Europe/Madrid"})"#,
        "lunes, 6 de enero de 2025, 0:07:09 CET",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es", {dateStyle: "medium", timeStyle: "short", timeZone: "Europe/Madrid"})"#,
        "5 jul 2026, 0:05",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("es", {weekday: "long", year: "numeric", month: "long", day: "numeric", timeZone: "Europe/Madrid"})"#,
        "lunes, 6 de enero de 2025",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("es", {weekday: "short", day: "2-digit", month: "short", hour: "2-digit", minute: "2-digit", timeZone: "Europe/Madrid"})"#,
        "lun, 06 ene, 00:07",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleTimeString("es", {hour: "numeric", minute: "2-digit", hour12: true, timeZoneName: "short", timeZone: "Europe/Madrid"})"#,
        "12:05 a. m. CEST",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleTimeString("es", {timeStyle: "full", timeZone: "Europe/Madrid"})"#,
        "0:07:09 (hora estándar de Europa central)",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("es", {month: "long", year: "numeric", timeZone: "UTC"})"#,
        "enero de 2025",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("en-US", {timeZone: "Europe/Madrid"})"#,
        "7/5/2026, 12:05:09 AM",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("en-US", {dateStyle: "full", timeStyle: "long", timeZone: "Europe/Madrid"})"#,
        "Monday, January 6, 2025 at 12:07:09 AM GMT+1",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("en-US", {dateStyle: "medium", timeStyle: "short", timeZone: "Europe/Madrid"})"#,
        "Jul 5, 2026, 12:05 AM",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("en-US", {weekday: "long", year: "numeric", month: "long", day: "numeric", timeZone: "Europe/Madrid"})"#,
        "Monday, January 6, 2025",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("en-US", {weekday: "short", day: "2-digit", month: "short", hour: "2-digit", minute: "2-digit", timeZone: "Europe/Madrid"})"#,
        "Mon, Jan 06, 12:07 AM",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleTimeString("en-US", {hour: "numeric", minute: "2-digit", hour12: true, timeZoneName: "short", timeZone: "Europe/Madrid"})"#,
        "12:05 AM GMT+2",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleTimeString("en-US", {timeStyle: "full", timeZone: "Europe/Madrid"})"#,
        "12:07:09 AM Central European Standard Time",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("en-US", {month: "long", year: "numeric", timeZone: "UTC"})"#,
        "January 2025",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("en-GB", {timeZone: "Europe/Madrid"})"#,
        "05/07/2026, 00:05:09",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("en-GB", {dateStyle: "full", timeStyle: "long", timeZone: "Europe/Madrid"})"#,
        "Monday, 6 January 2025 at 00:07:09 CET",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("en-GB", {dateStyle: "medium", timeStyle: "short", timeZone: "Europe/Madrid"})"#,
        "5 Jul 2026, 00:05",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("en-GB", {weekday: "long", year: "numeric", month: "long", day: "numeric", timeZone: "Europe/Madrid"})"#,
        "Monday, 6 January 2025",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("en-GB", {weekday: "short", day: "2-digit", month: "short", hour: "2-digit", minute: "2-digit", timeZone: "Europe/Madrid"})"#,
        "Mon 06 Jan, 00:07",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleTimeString("en-GB", {hour: "numeric", minute: "2-digit", hour12: true, timeZoneName: "short", timeZone: "Europe/Madrid"})"#,
        "12:05 am CEST",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleTimeString("en-GB", {timeStyle: "full", timeZone: "Europe/Madrid"})"#,
        "00:07:09 Central European Standard Time",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("en-GB", {month: "long", year: "numeric", timeZone: "UTC"})"#,
        "January 2025",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("ca", {timeZone: "Europe/Madrid"})"#,
        "5/7/2026 0:05:09",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("ca", {dateStyle: "full", timeStyle: "long", timeZone: "Europe/Madrid"})"#,
        "dilluns, 6 de gener del 2025, a les 0:07:09 CET",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("ca", {dateStyle: "medium", timeStyle: "short", timeZone: "Europe/Madrid"})"#,
        "5 de jul. 2026, 0:05",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("ca", {weekday: "long", year: "numeric", month: "long", day: "numeric", timeZone: "Europe/Madrid"})"#,
        "dilluns, 6 de gener del 2025",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("ca", {weekday: "short", day: "2-digit", month: "short", hour: "2-digit", minute: "2-digit", timeZone: "Europe/Madrid"})"#,
        "dl., 06 de gen., 00:07",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleTimeString("ca", {hour: "numeric", minute: "2-digit", hour12: true, timeZoneName: "short", timeZone: "Europe/Madrid"})"#,
        "12:05 a. m. CEST",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleTimeString("ca", {timeStyle: "full", timeZone: "Europe/Madrid"})"#,
        "0:07:09 (Hora estàndard d’Europa central)",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("ca", {month: "long", year: "numeric", timeZone: "UTC"})"#,
        "gener del 2025",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("fr", {timeZone: "Europe/Madrid"})"#,
        "05/07/2026 00:05:09",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("fr", {dateStyle: "full", timeStyle: "long", timeZone: "Europe/Madrid"})"#,
        "lundi 6 janvier 2025 à 00:07:09 UTC+1",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("fr", {dateStyle: "medium", timeStyle: "short", timeZone: "Europe/Madrid"})"#,
        "5 juil. 2026, 00:05",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("fr", {weekday: "long", year: "numeric", month: "long", day: "numeric", timeZone: "Europe/Madrid"})"#,
        "lundi 6 janvier 2025",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("fr", {weekday: "short", day: "2-digit", month: "short", hour: "2-digit", minute: "2-digit", timeZone: "Europe/Madrid"})"#,
        "lun. 06 janv., 00:07",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleTimeString("fr", {hour: "numeric", minute: "2-digit", hour12: true, timeZoneName: "short", timeZone: "Europe/Madrid"})"#,
        "12:05 AM UTC+2",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleTimeString("fr", {timeStyle: "full", timeZone: "Europe/Madrid"})"#,
        "00:07:09 heure normale d’Europe centrale",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("fr", {month: "long", year: "numeric", timeZone: "UTC"})"#,
        "janvier 2025",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("de", {timeZone: "Europe/Madrid"})"#,
        "5.7.2026, 00:05:09",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("de", {dateStyle: "full", timeStyle: "long", timeZone: "Europe/Madrid"})"#,
        "Montag, 6. Januar 2025 um 00:07:09 MEZ",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("de", {dateStyle: "medium", timeStyle: "short", timeZone: "Europe/Madrid"})"#,
        "05.07.2026, 00:05",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("de", {weekday: "long", year: "numeric", month: "long", day: "numeric", timeZone: "Europe/Madrid"})"#,
        "Montag, 6. Januar 2025",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("de", {weekday: "short", day: "2-digit", month: "short", hour: "2-digit", minute: "2-digit", timeZone: "Europe/Madrid"})"#,
        "Mo., 06. Jan., 00:07",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleTimeString("de", {hour: "numeric", minute: "2-digit", hour12: true, timeZoneName: "short", timeZone: "Europe/Madrid"})"#,
        "12:05 AM MESZ",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleTimeString("de", {timeStyle: "full", timeZone: "Europe/Madrid"})"#,
        "00:07:09 Mitteleuropäische Normalzeit",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("de", {month: "long", year: "numeric", timeZone: "UTC"})"#,
        "Januar 2025",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("it", {timeZone: "Europe/Madrid"})"#,
        "05/07/2026, 00:05:09",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("it", {dateStyle: "full", timeStyle: "long", timeZone: "Europe/Madrid"})"#,
        "lunedì 6 gennaio 2025 alle ore 00:07:09 CET",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("it", {dateStyle: "medium", timeStyle: "short", timeZone: "Europe/Madrid"})"#,
        "5 lug 2026, 00:05",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("it", {weekday: "long", year: "numeric", month: "long", day: "numeric", timeZone: "Europe/Madrid"})"#,
        "lunedì 6 gennaio 2025",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("it", {weekday: "short", day: "2-digit", month: "short", hour: "2-digit", minute: "2-digit", timeZone: "Europe/Madrid"})"#,
        "lun 06 gen, 00:07",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleTimeString("it", {hour: "numeric", minute: "2-digit", hour12: true, timeZoneName: "short", timeZone: "Europe/Madrid"})"#,
        "12:05 AM CEST",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleTimeString("it", {timeStyle: "full", timeZone: "Europe/Madrid"})"#,
        "00:07:09 Ora standard dell’Europa centrale",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("it", {month: "long", year: "numeric", timeZone: "UTC"})"#,
        "gennaio 2025",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("pt", {timeZone: "Europe/Madrid"})"#,
        "05/07/2026, 00:05:09",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("pt", {dateStyle: "full", timeStyle: "long", timeZone: "Europe/Madrid"})"#,
        "segunda-feira, 6 de janeiro de 2025 às 00:07:09 GMT+1",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("pt", {dateStyle: "medium", timeStyle: "short", timeZone: "Europe/Madrid"})"#,
        "5 de jul. de 2026, 00:05",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("pt", {weekday: "long", year: "numeric", month: "long", day: "numeric", timeZone: "Europe/Madrid"})"#,
        "segunda-feira, 6 de janeiro de 2025",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("pt", {weekday: "short", day: "2-digit", month: "short", hour: "2-digit", minute: "2-digit", timeZone: "Europe/Madrid"})"#,
        "seg., 06 de jan., 00:07",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleTimeString("pt", {hour: "numeric", minute: "2-digit", hour12: true, timeZoneName: "short", timeZone: "Europe/Madrid"})"#,
        "12:05 AM GMT+2",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleTimeString("pt", {timeStyle: "full", timeZone: "Europe/Madrid"})"#,
        "00:07:09 Horário Padrão da Europa Central",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("pt", {month: "long", year: "numeric", timeZone: "UTC"})"#,
        "janeiro de 2025",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("pt-PT", {timeZone: "Europe/Madrid"})"#,
        "05/07/2026, 00:05:09",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("pt-PT", {dateStyle: "full", timeStyle: "long", timeZone: "Europe/Madrid"})"#,
        "segunda-feira, 6 de janeiro de 2025 às 00:07:09 CET",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("pt-PT", {dateStyle: "medium", timeStyle: "short", timeZone: "Europe/Madrid"})"#,
        "05/07/2026, 00:05",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("pt-PT", {weekday: "long", year: "numeric", month: "long", day: "numeric", timeZone: "Europe/Madrid"})"#,
        "segunda-feira, 6 de janeiro de 2025",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleString("pt-PT", {weekday: "short", day: "2-digit", month: "short", hour: "2-digit", minute: "2-digit", timeZone: "Europe/Madrid"})"#,
        "segunda, 06/01, 00:07",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleTimeString("pt-PT", {hour: "numeric", minute: "2-digit", hour12: true, timeZoneName: "short", timeZone: "Europe/Madrid"})"#,
        "12:05 a.m. CEST",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleTimeString("pt-PT", {timeStyle: "full", timeZone: "Europe/Madrid"})"#,
        "00:07:09 Hora padrão da Europa Central",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("pt-PT", {month: "long", year: "numeric", timeZone: "UTC"})"#,
        "janeiro de 2025",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("es", {day: "2-digit", month: "2-digit", year: "numeric", timeZone: "UTC"})"#,
        "05/01/2025",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("es", {day: "2-digit", month: "2-digit", year: "2-digit", timeZone: "UTC"})"#,
        "05/01/25",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("es", {weekday: "long", timeZone: "Asia/Tokyo"})"#,
        "lunes",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("es", {month: "long", timeZone: "UTC"})"#,
        "enero",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleDateString("ca", {month: "long", timeZone: "UTC"})"#,
        "gener",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleTimeString("es", {hour: "2-digit", minute: "2-digit", second: "2-digit", fractionalSecondDigits: 3, timeZone: "UTC"})"#,
        "23:07:09,045",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleTimeString("en-US", {hour12: false, timeZone: "America/New_York", timeZoneName: "short"})"#,
        "18:07:09 EST",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5, 23, 7, 9, 45)).toLocaleTimeString("en-US", {timeZone: "America/Los_Angeles", timeZoneName: "short"})"#,
        "3:07:09 PM PST",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5)).toLocaleString("en-US", {hour12: false, timeZone: "UTC"})"#,
        "1/5/2025, 00:00:00",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5)).toLocaleString("en-US", {timeZone: "UTC"})"#,
        "1/5/2025, 12:00:00 AM",
    ),
    (
        r#"new Date(Date.UTC(2025, 0, 5)).toLocaleTimeString("es", {hourCycle: "h24", timeStyle: "short", timeZone: "UTC"})"#,
        "24:00",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es", {timeZone: "Asia/Kolkata", timeZoneName: "short"})"#,
        "5/7/2026, 3:35:09 GMT+5:30",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es", {timeZone: "+05:30", timeZoneName: "short"})"#,
        "5/7/2026, 3:35:09 GMT+5:30",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es", {timeZone: "-0300", timeZoneName: "short"})"#,
        "4/7/2026, 19:05:09 GMT-3",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es", {timeZone: "europe/madrid", timeZoneName: "short"})"#,
        "5/7/2026, 0:05:09 CEST",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es", {timeZone: "GMT", timeZoneName: "short"})"#,
        "4/7/2026, 22:05:09 UTC",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es", {timeZone: "Europe/London", timeZoneName: "short"})"#,
        "4/7/2026, 23:05:09 GMT+1",
    ),
    (
        r#"new Date(Date.UTC(2026, 2, 29, 0, 59, 59)).toLocaleTimeString("es", {timeZone: "Europe/Madrid", timeZoneName: "short"})"#,
        "1:59:59 CET",
    ),
    (
        r#"new Date(Date.UTC(2026, 2, 29, 1)).toLocaleTimeString("es", {timeZone: "Europe/Madrid", timeZoneName: "short"})"#,
        "3:00:00 CEST",
    ),
    (
        r#"new Date(Date.UTC(2025, 9, 26, 0, 59, 59)).toLocaleTimeString("es", {timeZone: "Europe/Madrid", timeZoneName: "short"})"#,
        "2:59:59 CEST",
    ),
    (
        r#"new Date(Date.UTC(2025, 9, 26, 1)).toLocaleTimeString("es", {timeZone: "Europe/Madrid", timeZoneName: "short"})"#,
        "2:00:00 CET",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString(undefined, {timeZone: "UTC"})"#,
        "7/4/2026, 10:05:09 PM",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString([], {timeZone: "UTC"})"#,
        "7/4/2026, 10:05:09 PM",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString(["tlh", "de"], {timeZone: "UTC"})"#,
        "4.7.2026, 22:05:09",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("tlh", {timeZone: "UTC"})"#,
        "7/4/2026, 10:05:09 PM",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es-u-hc-h23", {timeZone: "UTC"})"#,
        "4/7/2026, 22:05:09",
    ),
    (r#"new Date(NaN).toLocaleString("es")"#, "Invalid Date"),
    (
        r#"new Date(-62198755200000 - 1e13).toLocaleDateString("es", {timeZone: "UTC"})"#,
        "10/2/319",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es", {timeZone: "Marte/Olimpo"})"#,
        "RangeError",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es", {timeZone: ""})"#,
        "RangeError",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es", {month: "enero"})"#,
        "RangeError",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es", {dateStyle: "corta"})"#,
        "RangeError",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es", {dateStyle: "full", day: "numeric"})"#,
        "TypeError",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es", {fractionalSecondDigits: 4})"#,
        "RangeError",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es", null)"#,
        "TypeError",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString("es_ES")"#,
        "RangeError",
    ),
    (
        "new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString(null)",
        "TypeError",
    ),
    (
        "new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleString(5)",
        "7/4/2026, 10:05:09 PM",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleDateString("es", {timeStyle: "short"})"#,
        "TypeError",
    ),
    (
        r#"new Date(Date.UTC(2026, 6, 4, 22, 5, 9)).toLocaleTimeString("es", {dateStyle: "short"})"#,
        "TypeError",
    ),
    ("Date.prototype.toLocaleString.call({})", "TypeError"),
];

fn flow(func: &str) -> Value {
    json!([
        {"id": "tab", "type": "tab", "label": "prueba"},
        {"id": "fn", "type": "function", "z": "tab", "func": func, "wires": [["salida"]]},
        {"id": "salida", "type": "sink", "z": "tab", "wires": []},
    ])
}

const EVALUATE: &str = "try {
        msg.payload = String(new Function('return ' + msg.payload)());
    } catch (e) {
        msg.payload = e.name;
    }
    return msg;";

async fn evaluate(codes: &[&str]) -> Vec<String> {
    let (rt, mut rx) = deploy(flow(EVALUATE));
    let mut results = Vec::new();
    for code in codes {
        rt.send("fn", Msg::with_payload(*code)).await.unwrap();
        let msg = next(&mut rx).await.1;
        results.push(
            msg.get("payload")
                .and_then(Variant::as_str)
                .unwrap()
                .to_string(),
        );
    }
    results
}

#[tokio::test]
async fn dates_read_as_in_node() {
    let codes: Vec<&str> = CASES.iter().map(|(code, _)| *code).collect();
    let wrong: Vec<_> = CASES
        .iter()
        .zip(evaluate(&codes).await)
        .filter(|((_, expected), result)| expected != result)
        .map(|((code, expected), result)| {
            format!("{code}\n  da       {result}\n  esperado {expected}")
        })
        .collect();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// Sin `timeZone` valen la zona del proceso, sea cual sea, y sin idioma, el
/// inglés de EE. UU.
#[tokio::test]
async fn defaults_are_the_local_zone_and_american_english() {
    let codes = [
        "(() => { const d = new Date(1767182400000), p = (n) => String(n).padStart(2, '0');
            return d.toLocaleString('es') === `${d.getDate()}/${d.getMonth() + 1}/${d.getFullYear()}, `
                + `${d.getHours()}:${p(d.getMinutes())}:${p(d.getSeconds())}`; })()",
        "new Date(5e11).toLocaleString() === new Date(5e11).toLocaleString('en-US')",
        "new Date(5e11).toLocaleTimeString('es', {timeZoneName: 'short'}).split(' ').length",
        "Object.keys(Date.prototype).length + Date.prototype.toLocaleString.name",
    ];
    assert_eq!(
        evaluate(&codes).await,
        ["true", "true", "2", "0toLocaleString"]
    );
}
