// Las fechas con idioma y zona horaria: lo que hacen `toLocaleString` y
// compañía en Node.js con las opciones de uso corriente, que QuickJS no trae.
// Se evalúa la primera vez que una función las usa. Recibe los idiomas
// (`locales.js`), `zoneAt(zona, ms)`, que da lo que hay que sumar a UTC en
// minutos y la abreviatura de la zona en ese momento, o nada si no la conoce, y
// `warn`.
(function (locales, zoneAt) {
  "use strict";

  // Los demás de cada lengua, con el suyo: «es-MX» es «es».
  const DEFAULTS = { en: "en-GB", pt: "pt-PT" };
  const ALIASES = { en: "en-US", pt: "pt-BR" };
  const TAG = /^[a-z]{2,3}(-[a-z]{4})?(-([a-z]{2}|\d{3}))?(-([a-z\d]{5,8}|\d[a-z\d]{3}))*(-[a-wy-z\d](-[a-z\d]{2,8})+)*(-x(-[a-z\d]{1,8})+)?$/i;

  const findLocale = (wanted) => {
    if (wanted === undefined) return "en-US";
    if (wanted === null) throw new TypeError("el idioma no puede ser null");
    const tags = typeof wanted === "string" ? [wanted] : Array.from(wanted);
    let found;
    for (const tag of tags) {
      if (typeof tag !== "string") throw new TypeError("el idioma debe ser un texto como «es-ES»");
      if (!TAG.test(tag)) throw new RangeError(`idioma no válido: ${tag}`);
      const [language, ...rest] = tag.toLowerCase().split("-");
      const region = rest.find((part) => /^([a-z]{2}|\d{3})$/.test(part))?.toUpperCase();
      const exact = `${language}-${region}`;
      if (exact in locales) found ??= exact;
      else if (region === undefined && language in ALIASES) found ??= ALIASES[language];
      else if (language in DEFAULTS) found ??= DEFAULTS[language];
      else if (Object.hasOwn(locales, language)) found ??= language;
    }
    return found ?? "en-US";
  };

  const NUMBER = ["numeric", "2-digit"];
  const NAME = ["long", "short", "narrow"];
  const STYLE = ["full", "long", "medium", "short"];
  const ZONE = ["short", "long", "shortOffset", "longOffset", "shortGeneric", "longGeneric"];
  const VALUES = {
    weekday: NAME, year: NUMBER, month: [...NUMBER, ...NAME], day: NUMBER,
    hour: NUMBER, minute: NUMBER, second: NUMBER, timeZoneName: ZONE,
    hourCycle: ["h11", "h12", "h23", "h24"], dateStyle: STYLE, timeStyle: STYLE,
  };
  const DATE = ["weekday", "year", "month", "day"];
  const TIME = ["hour", "minute", "second", "fractionalSecondDigits"];

  const readOptions = (given) => {
    if (given === null) throw new TypeError("las opciones no pueden ser null");
    const options = {};
    if (given === undefined) return options;
    for (const [name, values] of Object.entries(VALUES)) {
      if (given[name] === undefined) continue;
      const value = String(given[name]);
      if (!values.includes(value)) throw new RangeError(`valor no válido para la opción ${name}: ${value}`);
      options[name] = value;
    }
    if (given.fractionalSecondDigits !== undefined) {
      const digits = Math.floor(Number(given.fractionalSecondDigits));
      if (!(digits >= 1 && digits <= 3)) {
        throw new RangeError(`valor no válido para la opción fractionalSecondDigits: ${given.fractionalSecondDigits}`);
      }
      options.fractionalSecondDigits = digits;
    }
    if (given.hour12 !== undefined) options.hourCycle = given.hour12 ? "h12" : "h23";
    if (given.timeZone !== undefined) options.timeZone = String(given.timeZone);
    return options;
  };

  // Lo que falta por poner en cada método: `needed`, los campos que evitan que
  // se añadan los de siempre; `added`, cuáles son esos.
  const complete = (options, needed, added) => {
    if (options.dateStyle || options.timeStyle) {
      const extra = [...DATE, ...TIME, "timeZoneName"].find((name) => options[name] !== undefined);
      if (extra) throw new TypeError(`la opción ${extra} no se puede usar con dateStyle ni timeStyle`);
      if (!added.includes("day") && options.dateStyle) throw new TypeError("la opción dateStyle no vale aquí");
      if (!added.includes("hour") && options.timeStyle) throw new TypeError("la opción timeStyle no vale aquí");
    } else if (needed.every((name) => options[name] === undefined)) {
      for (const name of added) options[name] = "numeric";
    }
    return options;
  };

  const pad = (value, length = 2) => String(value).padStart(length, "0");
  const fill = (pattern, values) => pattern.replace(/\{(\w+)\}/g, (_, name) => values[name]);

  // El instante, leído en la zona pedida o en la del proceso.
  const readClock = (date, zone) => {
    let offset = -date.getTimezoneOffset();
    let name;
    if (zone !== undefined) {
      const fixed = /^([+-])([01]\d|2[0-3])(?::?([0-5]\d))?$/.exec(zone);
      if (fixed) {
        offset = (fixed[1] === "-" ? -1 : 1) * (Number(fixed[2]) * 60 + Number(fixed[3] ?? 0));
      } else {
        const found = zoneAt(zone, date.getTime());
        if (!found) throw new RangeError(`zona horaria desconocida: ${zone}`);
        [offset, name] = found;
      }
    }
    const local = new Date(date.getTime() + Math.round(offset * 60000));
    return { local, offset, name: () => name ?? (zone === undefined ? zoneAt(null, date.getTime())?.[1] : undefined) };
  };

  // Las zonas con nombre propio, por su abreviatura: el desfase en horas, para
  // no confundirlas con otras (hay un CST en China), y su sitio en `zones`.
  const NAMED = {
    UTC: [0, 0], GMT: [0, 1], BST: [1, 2],
    WET: [0, 3], WEST: [1, 4], CET: [1, 5], CEST: [2, 6], EET: [2, 7], EEST: [3, 8],
  };
  // Las de Estados Unidos, solo en inglés.
  const AMERICAN = { EST: -5, EDT: -4, CST: -6, CDT: -5, MST: -7, MDT: -6, PST: -8, PDT: -7 };
  const REGIONS = { E: "Eastern", C: "Central", M: "Mountain", P: "Pacific" };
  const nameZone = (style, locale, id, { offset, name }) => {
    const long = style.startsWith("long");
    if (!style.endsWith("Offset")) {
      const abbreviation = name();
      const known = Object.hasOwn(NAMED, abbreviation) && NAMED[abbreviation][0] * 60 === offset;
      if (known && long) return locale.zones[NAMED[abbreviation][1]];
      if (known && locale.abbreviations?.[abbreviation]) return locale.abbreviations[abbreviation];
      if (abbreviation === "UTC") return "UTC";
      if (id.startsWith("en") && AMERICAN[abbreviation] * 60 === offset) {
        const season = abbreviation[1] === "D" ? "Daylight" : "Standard";
        if (long) return `${REGIONS[abbreviation[0]]} ${season} Time`;
        if (id === "en-US") return abbreviation;
      }
    }
    const base = id === "fr" ? "UTC" : "GMT";
    const total = Math.abs(offset);
    const hours = Math.floor(total / 60);
    const minutes = Math.floor(total % 60);
    if (long && total === 0 && !style.endsWith("Offset")) return base;
    const sign = offset >= 0 ? "+" : id === "fr" ? "\u2212" : "-";
    return base + sign + (long ? `${pad(hours)}:${pad(minutes)}` : hours + (minutes ? `:${pad(minutes)}` : ""));
  };

  // El patrón de unos campos de fecha.
  const datePattern = ({ dates }, { weekday, year, month, day }) => {
    const number = NUMBER.includes(month);
    const rest = (year ? "y" : "") + (month ? (number ? "m" : month === "long" ? "L" : "M") : "") + (day ? "d" : "");
    if (rest === "") return "{F}";
    const find = (key) => dates[key] ?? dates[key.replace("L", "M")];
    const single = { y: "{y}", m: "{m}", M: "{L}", L: "{L}", d: "{d}" };
    // Sin uno para todos, lo que haya y el resto detrás.
    const plain = find(rest) ?? single[rest] ?? [...rest].map((field) => single[field]).join(" ");
    if (!weekday) return plain;
    return (weekday === "long" ? dates[`W${rest}`] : undefined) ?? find(`E${rest}`) ?? `${plain} {E}`;
  };

  const writeDate = (locale, pattern, options, local) => {
    const [year, month, day] = [local.getUTCFullYear(), local.getUTCMonth(), local.getUTCDate()];
    const shown = year > 0 ? year : 1 - year;
    const style = NAME.includes(options.month) ? options.month : "long";
    const weekday = options.weekday ?? "long";
    const digits = (value, wide) => (wide ? pad(value) : value);
    // Los dos en número y ninguno con dos cifras: las que ponga el idioma. Si se
    // piden en uno, el otro va sin rellenar, como en Node.js, salvo que haya un
    // día de la semana.
    const free = options.weekday || (options.day !== "2-digit" && options.month !== "2-digit");
    return fill(pattern, {
      d: digits(day, options.day === "2-digit"),
      dd: digits(day, free || options.day !== "numeric"),
      m: digits(month + 1, options.month === "2-digit"),
      mm: digits(month + 1, free || options.month !== "numeric"),
      M: locale.months[style][month],
      L: (locale.alone?.[style] ?? locale.months[style])[month],
      y: options.year === "2-digit" ? pad(shown % 100) : shown,
      yy: pad(shown % 100),
      E: locale.days[weekday][local.getUTCDay()],
      F: (locale.aloneDays?.[weekday] ?? locale.days[weekday])[local.getUTCDay()],
    });
  };

  const writeTime = (locale, id, options, clock, withDate) => {
    const { hour, minute, second, fractionalSecondDigits: digits, timeZoneName, timeStyle: style } = options;
    const { local } = clock;
    const seconds = (alone) => {
      const text = alone ? String(local.getUTCSeconds()) : pad(local.getUTCSeconds());
      if (!digits) return text;
      return text + (id.startsWith("en") ? "." : ",") + pad(local.getUTCMilliseconds(), 3).slice(0, digits);
    };
    let text;
    let plain24 = false;
    if (hour) {
      const cycle = options.hourCycle ?? (locale.hour12 ? "h12" : "h23");
      const half = cycle === "h11" || cycle === "h12";
      plain24 = !half;
      let hours = local.getUTCHours() % (half ? 12 : 24);
      if (hours === 0 && (cycle === "h12" || cycle === "h24")) hours = half ? 12 : 24;
      // Rarezas de Node.js: la hora pierde el cero si se piden los minutos con
      // dos cifras, salvo con un día de la semana suelto, y con una zona es al
      // revés: lo pierde si hay segundos y la zona va por su nombre.
      const loose = timeZoneName ? second && !timeZoneName.endsWith("Offset") : minute === "2-digit" && withDate !== "weekday";
      const usual = locale.times.hour === "{hh}" && (style ? !(half && locale.hour12) : !half && (!loose || locale.hour12));
      const wide = hour === "2-digit" || usual;
      const shown = wide ? pad(hours) : String(hours);
      if (!minute && !second) {
        const alone = hour === "2-digit" || timeZoneName ? shown : hours;
        text = half ? shown : fill(locale.times.H, { h: alone, hh: pad(hours) });
      } else {
        text = shown + (minute ? `:${pad(local.getUTCMinutes())}` : "") + (second ? `:${seconds()}` : "");
      }
      if (half) text += " " + locale.half[local.getUTCHours() < 12 ? 0 : 1];
    } else if (minute) {
      text = second ? `${pad(local.getUTCMinutes())}:${seconds()}` : String(local.getUTCMinutes());
    } else if (second) {
      text = seconds(true);
    } else if (digits) {
      text = pad(local.getUTCMilliseconds(), 3).slice(0, digits);
    }
    if (!timeZoneName) return text;
    const zone = nameZone(timeZoneName, locale, id, clock);
    if (text === undefined) return zone;
    return `${text} ${locale.zoneInBrackets && plain24 && second && timeZoneName === "long" ? `(${zone})` : zone}`;
  };

  const joinFor = ({ weekday, year, month, day }) => {
    if (weekday && !year && !month && !day) return "weekday";
    if (month === "long") return weekday ? "full" : "long";
    return month === "short" ? "medium" : "short";
  };

  const format = (date, wantedLocale, wantedOptions, needed, added) => {
    const id = findLocale(wantedLocale);
    const locale = locales[id];
    let options = complete(readOptions(wantedOptions), needed, added);
    if (Number.isNaN(date.getTime())) return "Invalid Date";
    const clock = readClock(date, options.timeZone);
    const { dateStyle, timeStyle } = options;

    let day;
    let join;
    if (dateStyle) {
      const names = dateStyle === "medium" ? { month: "short" } : { month: "long", weekday: "long" };
      day = writeDate(locale, locale.styles[dateStyle], names, clock.local);
      join = dateStyle;
    } else if (DATE.some((name) => options[name])) {
      day = writeDate(locale, datePattern(locale, options), options, clock.local);
      join = joinFor(options);
    }
    if (timeStyle) {
      options = { ...options, hour: "numeric", minute: "numeric" };
      if (timeStyle !== "short") options.second = "numeric";
      if (timeStyle === "long") options.timeZoneName = "short";
      if (timeStyle === "full") options.timeZoneName = "long";
    }
    const time = writeTime(locale, id, options, clock, join);
    if (day === undefined) return time;
    if (time === undefined) return day;
    return day + locale.joins[join] + time;
  };

  const [ymd, hms] = [["year", "month", "day"], ["hour", "minute", "second"]];
  return {
    toLocaleString: (date, locale, options) => format(date, locale, options, [...DATE, ...TIME], [...ymd, ...hms]),
    toLocaleDateString: (date, locale, options) => format(date, locale, options, DATE, ymd),
    toLocaleTimeString: (date, locale, options) => format(date, locale, options, TIME, hms),
  };
})
