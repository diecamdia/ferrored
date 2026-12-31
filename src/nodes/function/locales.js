// Cómo escribe las fechas cada idioma que conoce `dates.js`, según los datos de
// Unicode CLDR 48 (licencia Unicode-3.0), los que usa Node.js 22.
//
// En un patrón, `{d}` y `{dd}` son el día sin rellenar y con dos cifras; `{m}`
// y `{mm}`, el mes en número; `{M}`, su nombre dentro de una fecha y `{L}`,
// solo; `{y}` e `{yy}`, el año, y `{E}`, el día de la semana. En las claves de
// `dates`, `m` es el mes en número, `M` abreviado y `L` con todas las letras;
// `W`, el día de la semana con todas las letras. Si falta la de `L` o la de `W`
// vale la de `M` o la de `E`.
({
  "en-US": {
    months: {
      long: "January|February|March|April|May|June|July|August|September|October|November|December".split("|"),
      short: "Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec".split("|"),
      narrow: "J F M A M J J A S O N D".split(" "),
    },
    days: {
      long: "Sunday|Monday|Tuesday|Wednesday|Thursday|Friday|Saturday".split("|"),
      short: "Sun|Mon|Tue|Wed|Thu|Fri|Sat".split("|"),
      narrow: "S M T W T F S".split(" "),
    },
    half: ["AM", "PM"],
    hour12: true,
    dates: {
      md: "{m}/{d}", Md: "{M} {d}", ym: "{m}/{y}", ymd: "{m}/{d}/{y}", yM: "{M} {y}",
      yMd: "{M} {d}, {y}", Ed: "{d} {E}", Emd: "{E}, {m}/{d}", EMd: "{E}, {M} {d}",
      Eymd: "{E}, {m}/{d}/{y}", EyMd: "{E}, {M} {d}, {y}",
    },
    times: { H: "{hh}", hour: "{hh}" },
    styles: { full: "{E}, {M} {d}, {y}", long: "{M} {d}, {y}", medium: "{M} {d}, {y}", short: "{m}/{d}/{yy}" },
    joins: { full: " at ", long: " at ", medium: ", ", short: ", ", weekday: " " },
    abbreviations: { GMT: "GMT" },
    zones: [
      "Coordinated Universal Time", "Greenwich Mean Time", "British Summer Time",
      "Western European Standard Time", "Western European Summer Time",
      "Central European Standard Time", "Central European Summer Time",
      "Eastern European Standard Time", "Eastern European Summer Time",
    ],
  },
  "en-GB": {
    months: {
      long: "January|February|March|April|May|June|July|August|September|October|November|December".split("|"),
      short: "Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sept|Oct|Nov|Dec".split("|"),
      narrow: "J F M A M J J A S O N D".split(" "),
    },
    days: {
      long: "Sunday|Monday|Tuesday|Wednesday|Thursday|Friday|Saturday".split("|"),
      short: "Sun|Mon|Tue|Wed|Thu|Fri|Sat".split("|"),
      narrow: "S M T W T F S".split(" "),
    },
    half: ["am", "pm"],
    dates: {
      md: "{dd}/{mm}", Md: "{d} {M}", ym: "{mm}/{y}", ymd: "{dd}/{mm}/{y}", yM: "{M} {y}",
      yMd: "{d} {M} {y}", Ed: "{E} {d}", Emd: "{E} {dd}/{mm}", EMd: "{E} {d} {M}",
      Eymd: "{E}, {dd}/{mm}/{y}", EyMd: "{E}, {d} {M} {y}",
    },
    times: { H: "{hh}", hour: "{hh}" },
    styles: { full: "{E}, {d} {M} {y}", long: "{d} {M} {y}", medium: "{d} {M} {y}", short: "{dd}/{mm}/{y}" },
    joins: { full: " at ", long: " at ", medium: ", ", short: ", ", weekday: " " },
    abbreviations: { GMT: "GMT", BST: "BST", WET: "WET", WEST: "WEST", CET: "CET", CEST: "CEST", EET: "EET", EEST: "EEST" },
    zones: [
      "Coordinated Universal Time", "Greenwich Mean Time", "British Summer Time",
      "Western European Standard Time", "Western European Summer Time",
      "Central European Standard Time", "Central European Summer Time",
      "Eastern European Standard Time", "Eastern European Summer Time",
    ],
  },
  es: {
    months: {
      long: "enero|febrero|marzo|abril|mayo|junio|julio|agosto|septiembre|octubre|noviembre|diciembre".split("|"),
      short: "ene|feb|mar|abr|may|jun|jul|ago|sept|oct|nov|dic".split("|"),
      narrow: "E F M A M J J A S O N D".split(" "),
    },
    days: {
      long: "domingo|lunes|martes|miércoles|jueves|viernes|sábado".split("|"),
      short: "dom|lun|mar|mié|jue|vie|sáb".split("|"),
      narrow: "D L M X J V S".split(" "),
    },
    half: ["a. m.", "p. m."],
    dates: {
      md: "{d}/{m}", Md: "{d} {M}", Ld: "{d} de {M}", ym: "{m}/{y}", ymd: "{d}/{m}/{y}",
      yM: "{M} {y}", yMd: "{d} {M} {y}", yL: "{M} de {y}", yLd: "{d} de {M} de {y}", Ed: "{E} {d}",
      Emd: "{E}, {d}/{m}", EMd: "{E}, {d} {M}", ELd: "{E}, {d} de {M}", Eymd: "{E}, {d}/{m}/{y}",
      EyMd: "{E}, {d} {M} {y}", EyLd: "{E}, {d} de {M} de {y}", WyMd: "{E}, {d} de {M} de {y}",
    },
    times: { H: "{h}", hour: "{h}" },
    styles: { full: "{E}, {d} de {M} de {y}", long: "{d} de {M} de {y}", medium: "{d} {M} {y}", short: "{d}/{m}/{yy}" },
    joins: { full: ", ", long: " a las ", medium: ", ", short: ", ", weekday: ", " },
    zoneInBrackets: true,
    abbreviations: { GMT: "GMT", WET: "WET", WEST: "WEST", CET: "CET", CEST: "CEST", EET: "EET", EEST: "EEST" },
    zones: [
      "tiempo universal coordinado", "hora del meridiano de Greenwich", "hora de verano británica",
      "hora estándar de Europa occidental", "hora de verano de Europa occidental",
      "hora estándar de Europa central", "hora de verano de Europa central",
      "hora estándar de Europa oriental", "hora de verano de Europa oriental",
    ],
  },
  ca: {
    months: {
      long: "de gener|de febrer|de març|d’abril|de maig|de juny|de juliol|d’agost|de setembre|d’octubre|de novembre|de desembre".split("|"),
      short: "de gen.|de febr.|de març|d’abr.|de maig|de juny|de jul.|d’ag.|de set.|d’oct.|de nov.|de des.".split("|"),
      narrow: "GN FB MÇ AB MG JN JL AG ST OC NV DS".split(" "),
    },
    alone: {
      long: "gener|febrer|març|abril|maig|juny|juliol|agost|setembre|octubre|novembre|desembre".split("|"),
      short: "gen.|febr.|març|abr.|maig|juny|jul.|ag.|set.|oct.|nov.|des.".split("|"),
    },
    days: {
      long: "diumenge|dilluns|dimarts|dimecres|dijous|divendres|dissabte".split("|"),
      short: "dg.|dl.|dt.|dc.|dj.|dv.|ds.".split("|"),
      narrow: "dg. dl. dt. dc. dj. dv. ds.".split(" "),
    },
    half: ["a. m.", "p. m."],
    dates: {
      md: "{d}/{m}", Md: "{d} {M}", ym: "{m}/{y}", ymd: "{d}/{m}/{y}", yM: "{L} del {y}",
      yMd: "{d} {M} del {y}", Ed: "{E} {d}", Emd: "{E} {d}/{m}", EMd: "{E}, {d} {M}",
      Eymd: "{E}, {d}/{m}/{y}", EyMd: "{E}, {d} {M} {y}", EyLd: "{E}, {d} {M} del {y}",
      WyMd: "{E}, {d} {M} del {y}",
    },
    times: { H: "{h}", hour: "{h}" },
    styles: { full: "{E}, {d} {M} del {y}", long: "{d} {M} del {y}", medium: "{d} {M} {y}", short: "{d}/{m}/{yy}" },
    joins: { full: ", a les ", long: ", a les ", medium: ", ", short: " ", weekday: " " },
    zoneInBrackets: true,
    abbreviations: { GMT: "GMT", WET: "WET", WEST: "WEST", CET: "CET", CEST: "CEST", EET: "EET", EEST: "EEST" },
    zones: [
      "Temps universal coordinat", "Hora del meridià de Greenwich", "Hora d’estiu britànica",
      "Hora estàndard d’Europa occidental", "Hora d’estiu d’Europa occidental",
      "Hora estàndard d’Europa central", "Hora d’estiu d’Europa central",
      "Hora estàndard d’Europa oriental", "Hora d’estiu d’Europa oriental",
    ],
  },
  fr: {
    months: {
      long: "janvier|février|mars|avril|mai|juin|juillet|août|septembre|octobre|novembre|décembre".split("|"),
      short: "janv.|févr.|mars|avr.|mai|juin|juil.|août|sept.|oct.|nov.|déc.".split("|"),
      narrow: "J F M A M J J A S O N D".split(" "),
    },
    days: {
      long: "dimanche|lundi|mardi|mercredi|jeudi|vendredi|samedi".split("|"),
      short: "dim.|lun.|mar.|mer.|jeu.|ven.|sam.".split("|"),
      narrow: "D L M M J V S".split(" "),
    },
    half: ["AM", "PM"],
    dates: {
      md: "{dd}/{mm}", Md: "{d} {M}", ym: "{mm}/{y}", ymd: "{dd}/{mm}/{y}", yM: "{M} {y}",
      yMd: "{d} {M} {y}", Ed: "{E} {d}", Emd: "{E} {dd}/{mm}", EMd: "{E} {d} {M}",
      Eymd: "{E} {dd}/{mm}/{y}", EyMd: "{E} {d} {M} {y}",
    },
    times: { H: "{hh} h", hour: "{hh}" },
    styles: { full: "{E} {d} {M} {y}", long: "{d} {M} {y}", medium: "{d} {M} {y}", short: "{dd}/{mm}/{y}" },
    joins: { full: " à ", long: " à ", medium: ", ", short: " ", weekday: " " },
    zones: [
      "temps universel coordonné", "heure moyenne de Greenwich", "heure d’été britannique",
      "heure normale d’Europe de l’Ouest", "heure d’été d’Europe de l’Ouest",
      "heure normale d’Europe centrale", "heure d’été d’Europe centrale",
      "heure normale d’Europe de l’Est", "heure d’été d’Europe de l’Est",
    ],
  },
  de: {
    months: {
      long: "Januar|Februar|März|April|Mai|Juni|Juli|August|September|Oktober|November|Dezember".split("|"),
      short: "Jan.|Feb.|März|Apr.|Mai|Juni|Juli|Aug.|Sept.|Okt.|Nov.|Dez.".split("|"),
      narrow: "J F M A M J J A S O N D".split(" "),
    },
    alone: {
      short: "Jan|Feb|Mär|Apr|Mai|Jun|Jul|Aug|Sep|Okt|Nov|Dez".split("|"),
    },
    days: {
      long: "Sonntag|Montag|Dienstag|Mittwoch|Donnerstag|Freitag|Samstag".split("|"),
      short: "So.|Mo.|Di.|Mi.|Do.|Fr.|Sa.".split("|"),
      narrow: "S M D M D F S".split(" "),
    },
    aloneDays: { short: "So|Mo|Di|Mi|Do|Fr|Sa".split("|") },
    half: ["AM", "PM"],
    dates: {
      md: "{d}.{m}.", Md: "{d}. {M}", ym: "{m}/{y}", ymd: "{d}.{m}.{y}", yM: "{M} {y}",
      yMd: "{d}. {M} {y}", Ed: "{E}, {d}.", Emd: "{E}, {d}.{m}.", EMd: "{E}, {d}. {M}",
      Eymd: "{E}, {d}.{m}.{y}", EyMd: "{E}, {d}. {M} {y}",
    },
    times: { H: "{hh} Uhr", hour: "{hh}" },
    styles: { full: "{E}, {d}. {M} {y}", long: "{d}. {M} {y}", medium: "{dd}.{mm}.{y}", short: "{dd}.{mm}.{yy}" },
    joins: { full: " um ", long: " um ", medium: ", ", short: ", ", weekday: ", " },
    abbreviations: { WET: "WEZ", WEST: "WESZ", CET: "MEZ", CEST: "MESZ", EET: "OEZ", EEST: "OESZ" },
    zones: [
      "Koordinierte Weltzeit", "Mittlere Greenwich-Zeit", "Britische Sommerzeit",
      "Westeuropäische Normalzeit", "Westeuropäische Sommerzeit", "Mitteleuropäische Normalzeit",
      "Mitteleuropäische Sommerzeit", "Osteuropäische Normalzeit", "Osteuropäische Sommerzeit",
    ],
  },
  it: {
    months: {
      long: "gennaio|febbraio|marzo|aprile|maggio|giugno|luglio|agosto|settembre|ottobre|novembre|dicembre".split("|"),
      short: "gen|feb|mar|apr|mag|giu|lug|ago|set|ott|nov|dic".split("|"),
      narrow: "G F M A M G L A S O N D".split(" "),
    },
    days: {
      long: "domenica|lunedì|martedì|mercoledì|giovedì|venerdì|sabato".split("|"),
      short: "dom|lun|mar|mer|gio|ven|sab".split("|"),
      narrow: "D L M M G V S".split(" "),
    },
    half: ["AM", "PM"],
    dates: {
      md: "{dd}/{mm}", Md: "{d} {M}", ym: "{mm}/{y}", ymd: "{dd}/{mm}/{y}", yM: "{M} {y}",
      yMd: "{d} {M} {y}", Ed: "{E} {d}", Emd: "{E} {dd}/{mm}", EMd: "{E} {d} {M}",
      Eymd: "{E} {dd}/{mm}/{y}", EyMd: "{E} {d} {M} {y}",
    },
    times: { H: "{h}", hour: "{hh}" },
    styles: { full: "{E} {d} {M} {y}", long: "{d} {M} {y}", medium: "{d} {M} {y}", short: "{dd}/{mm}/{yy}" },
    joins: { full: " alle ore ", long: " alle ore ", medium: ", ", short: ", ", weekday: " " },
    abbreviations: { WET: "WET", WEST: "WEST", CET: "CET", CEST: "CEST", EET: "EET", EEST: "EEST" },
    zones: [
      "Tempo coordinato universale", "Ora del meridiano di Greenwich",
      "Ora legale del Regno Unito", "Ora standard dell’Europa occidentale",
      "Ora legale dell’Europa occidentale", "Ora standard dell’Europa centrale",
      "Ora legale dell’Europa centrale", "Ora standard dell’Europa orientale",
      "Ora legale dell’Europa orientale",
    ],
  },
  "pt-BR": {
    months: {
      long: "janeiro|fevereiro|março|abril|maio|junho|julho|agosto|setembro|outubro|novembro|dezembro".split("|"),
      short: "jan.|fev.|mar.|abr.|mai.|jun.|jul.|ago.|set.|out.|nov.|dez.".split("|"),
      narrow: "J F M A M J J A S O N D".split(" "),
    },
    days: {
      long: "domingo|segunda-feira|terça-feira|quarta-feira|quinta-feira|sexta-feira|sábado".split("|"),
      short: "dom.|seg.|ter.|qua.|qui.|sex.|sáb.".split("|"),
      narrow: "D S T Q Q S S".split(" "),
    },
    half: ["AM", "PM"],
    dates: {
      md: "{dd}/{mm}", Md: "{d} de {M}", ym: "{mm}/{y}", ymd: "{dd}/{mm}/{y}", yM: "{M} de {y}",
      yMd: "{d} de {M} de {y}", Ed: "{E}, {d}", Emd: "{E}, {dd}/{mm}", EMd: "{E}, {d} de {M}",
      Eymd: "{E}, {dd}/{mm}/{y}", EyMd: "{E}, {d} de {M} de {y}",
    },
    times: { H: "{hh}", hour: "{hh}" },
    styles: { full: "{E}, {d} de {M} de {y}", long: "{d} de {M} de {y}", medium: "{d} de {M} de {y}", short: "{dd}/{mm}/{y}" },
    joins: { full: " às ", long: " às ", medium: ", ", short: ", ", weekday: ", " },
    zones: [
      "Horário Universal Coordenado", "Horário do Meridiano de Greenwich",
      "Horário de Verão Britânico", "Horário Padrão da Europa Ocidental",
      "Horário de Verão da Europa Ocidental", "Horário Padrão da Europa Central",
      "Horário de Verão da Europa Central", "Horário Padrão da Europa Oriental",
      "Horário de Verão da Europa Oriental",
    ],
  },
  "pt-PT": {
    months: {
      long: "janeiro|fevereiro|março|abril|maio|junho|julho|agosto|setembro|outubro|novembro|dezembro".split("|"),
      short: "01|02|03|04|05|06|07|08|09|10|11|12".split("|"),
      narrow: "J F M A M J J A S O N D".split(" "),
    },
    alone: {
      short: "jan.|fev.|mar.|abr.|mai.|jun.|jul.|ago.|set.|out.|nov.|dez.".split("|"),
    },
    days: {
      long: "domingo|segunda-feira|terça-feira|quarta-feira|quinta-feira|sexta-feira|sábado".split("|"),
      short: "domingo|segunda|terça|quarta|quinta|sexta|sábado".split("|"),
      narrow: "D S T Q Q S S".split(" "),
    },
    half: ["a.m.", "p.m."],
    dates: {
      md: "{dd}/{mm}", Md: "{d}/{mm}", Ld: "{d} de {M}", ym: "{mm}/{y}", ymd: "{dd}/{mm}/{y}",
      yM: "{mm}/{y}", yMd: "{d}/{mm}/{y}", yL: "{M} de {y}", yLd: "{d} de {M} de {y}",
      Ed: "{E}, {d}", Emd: "{E}, {dd}/{mm}", EMd: "{E}, {d}/{mm}", ELd: "{E}, {d} de {M}",
      Eymd: "{E}, {dd}/{mm}/{y}", EyMd: "{E}, {d}/{mm}/{y}", EyLd: "{E}, {d} de {M} de {y}",
    },
    times: { H: "{hh}", hour: "{hh}" },
    styles: { full: "{E}, {d} de {M} de {y}", long: "{d} de {M} de {y}", medium: "{dd}/{mm}/{y}", short: "{dd}/{mm}/{yy}" },
    joins: { full: " às ", long: " às ", medium: ", ", short: ", ", weekday: ", " },
    abbreviations: { WET: "WET", WEST: "WEST", CET: "CET", CEST: "CEST", EET: "EET", EEST: "EEST" },
    zones: [
      "Hora Coordenada Universal", "Hora de Greenwich", "Hora de verão Britânica",
      "Hora padrão da Europa Ocidental", "Hora de verão da Europa Ocidental",
      "Hora padrão da Europa Central", "Hora de verão da Europa Central",
      "Hora padrão da Europa Oriental", "Hora de verão da Europa Oriental",
    ],
  },
})
