/*
 * What Node.js answers to about 1,700 requests to Intl, which the tests of
 * rust/crates/ou-intl hold that crate to: the requests are drawn at random, by
 * a rule that draws the same ones every time.
 */

const LANGUAGES = [
  "en-US",
  "en-GB",
  "en-IN",
  "de-DE",
  "de-CH",
  "fr-FR",
  "es-ES",
  "es-MX",
  "it-IT",
  "pt-BR",
  "pt-PT",
  "nl-NL",
  "da-DK",
  "sv-SE",
  "pl-PL",
  "cs-CZ",
  "ru-RU",
  "uk-UA",
  "tr-TR",
  "ja-JP",
  "ko-KR",
  "zh-CN",
  "zh-TW",
  "hi-IN",
  "th-TH",
  "ar-EG",
  "fa-IR",
  "he-IL",
];
const ZONES = [
  "UTC",
  "Europe/Berlin",
  "Europe/London",
  "Europe/Dublin",
  "America/New_York",
  "America/Los_Angeles",
  "America/Sao_Paulo",
  "Asia/Kolkata",
  "Asia/Tokyo",
  "Asia/Kathmandu",
  "Australia/Sydney",
  "+05:30",
];
const DATE_FIELDS = {
  weekday: [0.3, "narrow", "long", "short"],
  era: [0.08, "narrow", "long", "short"],
  year: [0.6, "2-digit", "numeric"],
  month: [0.65, "narrow", "long", "short", "2-digit", "numeric"],
  day: [0.6, "2-digit", "numeric"],
  dayPeriod: [0.08, "narrow", "long", "short"],
  hour: [0.5, "2-digit", "numeric"],
  minute: [0.5, "2-digit", "numeric"],
  second: [0.35, "2-digit", "numeric"],
  fractionalSecondDigits: [0.1, 1, 2, 3],
  timeZoneName: [
    0.2,
    "long",
    "short",
    "longOffset",
    "shortOffset",
    "longGeneric",
    "shortGeneric",
  ],
};
const LENGTHS = ["full", "long", "medium", "short"];
const WIDTHS = ["long", "short", "narrow"];
const WORDS = [
  "resume",
  "résumé",
  "Äpfel",
  "Apfel",
  "apfel",
  "zebra",
  "Zoo",
  "öl",
  "Oel",
  "straße",
  "strasse",
  "co-op",
  "coop",
  "file10",
  "file9",
  "Ångström",
  "ñandú",
  "nandu",
  "llama",
  "luz",
  "chico",
  "Łódź",
  "lodz",
  "日本",
  "中文",
  "カタカナ",
  "かたかな",
  "한국어",
  "привет",
  "Привет",
  "ёлка",
  "Άλφα",
  "αλφα",
  "שלום",
  "مرحبا",
  "",
  "a",
  "B",
  "10",
  "2",
];
const PIECES = [
  "Hello",
  "world",
  " ",
  ", ",
  ". ",
  "! ",
  "3.14",
  "don't",
  "co-op",
  "e\u0301",
  "👨‍👩‍👧",
  "🇩🇪🇫🇷",
  "\r\n",
  "한국어",
  "привет",
  "(a)",
  "https://example.com/a?b=c",
  "10%",
  "¿Qué?",
];
const NUMBER_STYLES = [
  {},
  {},
  { style: "percent" },
  { style: "currency", currency: "USD" },
  { style: "currency", currency: "EUR" },
  { style: "currency", currency: "JPY", currencyDisplay: "name" },
  { style: "currency", currency: "CHF", currencyDisplay: "code" },
  { style: "currency", currency: "INR", currencySign: "accounting" },
  { style: "unit", unit: "kilometer-per-hour" },
  { style: "unit", unit: "megabyte", unitDisplay: "narrow" },
  { style: "unit", unit: "day", unitDisplay: "long" },
  { style: "unit", unit: "celsius" },
];

// Numbers between 0 and 1 that only look random.
function drawing(seed) {
  let state = seed;
  return () => {
    state = (state + 0x6d2b79f5) | 0;
    let mixed = Math.imul(state ^ (state >>> 15), 1 | state);
    mixed = (mixed + Math.imul(mixed ^ (mixed >>> 7), 61 | mixed)) ^ mixed;
    return ((mixed ^ (mixed >>> 14)) >>> 0) / 4294967296;
  };
}

function samples() {
  const random = drawing(16972);
  const pick = (list) => {
    return list[Math.floor(random() * list.length)];
  };
  const chance = (odds) => {
    return random() < odds;
  };
  const number = () => {
    const size = random() * 10 ** (random() * 10 - 1);
    const rounded = chance(0.6)
      ? Math.round(size)
      : Number(size.toFixed(Math.floor(random() * 4)));
    return chance(0.2) && rounded !== 0 ? -rounded : rounded;
  };
  const time = () => {
    return Date.UTC(2000, 0, 1) + Math.floor(random() * 26 * 365 * 864e5);
  };

  const dateOptions = () => {
    const options = {};
    if (chance(0.8)) {
      options.timeZone = pick(ZONES);
    }
    if (chance(0.3)) {
      options.dateStyle = pick(LENGTHS);
      if (chance(0.6)) {
        options.timeStyle = pick(LENGTHS);
      }
    } else if (chance(0.9)) {
      for (const [field, [odds, ...values]] of Object.entries(DATE_FIELDS)) {
        if (chance(odds)) {
          options[field] = pick(values);
        }
      }
    }
    if (chance(0.12)) {
      options.hour12 = chance(0.5);
    }
    if (chance(0.06)) {
      options.calendar = pick(["buddhist", "hebrew", "islamic-civil", "roc"]);
    }
    return options;
  };
  const numberOptions = () => {
    const options = { ...pick(NUMBER_STYLES) };
    if (chance(0.3)) {
      options.notation = pick(["compact", "compact", "scientific"]);
      if (options.notation === "compact" && chance(0.5)) {
        options.compactDisplay = "long";
      }
    }
    if (chance(0.25)) {
      options.maximumFractionDigits = Math.floor(random() * 4);
      options.minimumFractionDigits = Math.floor(
        random() * (options.maximumFractionDigits + 1),
      );
    }
    if (chance(0.15)) {
      options.maximumSignificantDigits = 1 + Math.floor(random() * 5);
    }
    if (chance(0.15)) {
      options.signDisplay = pick(["always", "exceptZero", "never", "negative"]);
    }
    if (chance(0.15)) {
      options.useGrouping = pick([true, false, "min2"]);
    }
    if (chance(0.1)) {
      options.roundingMode = pick(["ceil", "floor", "trunc", "halfEven"]);
    }
    return options;
  };

  const drawn = {
    DateTimeFormat: () => {
      const method = pick(["format", "formatToParts", "formatRange"]);
      const start = time();
      const later = start + Math.floor(random() * 10 ** pick([5, 7, 8, 10]));
      return [
        dateOptions(),
        method,
        method === "formatRange" ? [start, later] : [start],
      ];
    },
    "Date.prototype.toLocaleString": () => {
      return [dateOptions(), "format", [time()]];
    },
    "Date.prototype.toLocaleDateString": () => {
      return [{ timeZone: pick(ZONES) }, "format", [time()]];
    },
    "Date.prototype.toLocaleTimeString": () => {
      return [{ timeZone: pick(ZONES) }, "format", [time()]];
    },
    NumberFormat: () => {
      const method = pick(["format", "formatToParts", "formatRange"]);
      const start = number();
      return [
        numberOptions(),
        method,
        method === "formatRange"
          ? [start, start + Math.abs(number())]
          : [start],
      ];
    },
    "Number.prototype.toLocaleString": () => {
      return [chance(0.5) ? {} : numberOptions(), "format", [number()]];
    },
    PluralRules: () => {
      return [
        { type: pick(["cardinal", "ordinal"]) },
        "select",
        [chance(0.5) ? Math.floor(random() * 30) : number()],
      ];
    },
    RelativeTimeFormat: () => {
      return [
        { style: pick(WIDTHS), numeric: pick(["always", "auto"]) },
        pick(["format", "formatToParts"]),
        [
          chance(0.5) ? Math.floor(random() * 5) - 2 : number(),
          pick(["second", "minute", "hour", "day", "week", "month", "year"]),
        ],
      ];
    },
    ListFormat: () => {
      return [
        {
          style: pick(WIDTHS),
          type: pick(["conjunction", "disjunction", "unit"]),
        },
        "format",
        [
          Array.from({ length: Math.floor(random() * 5) }, () => {
            return pick(WORDS);
          }),
        ],
      ];
    },
    DisplayNames: () => {
      const codes = {
        region: ["US", "DE", "JP", "GB", "419", "HK"],
        language: ["en", "en-US", "de-AT", "zh-Hant", "pt-BR", "sr-Latn-RS"],
        script: ["Latn", "Cyrl", "Hans", "Arab"],
        currency: ["USD", "EUR", "JPY", "INR", "CHF"],
        dateTimeField: ["year", "month", "weekday", "hour", "dayPeriod"],
        calendar: ["gregory", "buddhist", "islamic-civil"],
      };
      const type = pick(Object.keys(codes));
      return [{ type, style: pick(WIDTHS) }, "of", [pick(codes[type])]];
    },
    DurationFormat: () => {
      const duration = { hours: Math.floor(random() * 30) };
      for (const unit of ["days", "minutes", "seconds", "milliseconds"]) {
        if (chance(0.5)) {
          duration[unit] = Math.floor(random() * 60);
        }
      }
      return [
        { style: pick(["long", "short", "narrow", "digital"]) },
        "format",
        [duration],
      ];
    },
    Collator: () => {
      const options = {};
      if (chance(0.4)) {
        options.sensitivity = pick(["base", "accent", "case"]);
      }
      if (chance(0.3)) {
        options.numeric = true;
      }
      return [options, "compare", [pick(WORDS), pick(WORDS)]];
    },
    Segmenter: () => {
      const text = Array.from({ length: 1 + Math.floor(random() * 6) }, () => {
        return pick(PIECES);
      });
      return [
        { granularity: pick(["grapheme", "word", "sentence"]) },
        "segment",
        [text.join("")],
      ];
    },
  };
  const counts = {
    DateTimeFormat: 400,
    NumberFormat: 400,
    "Number.prototype.toLocaleString": 100,
    "Date.prototype.toLocaleString": 100,
  };

  const asked = [];
  for (const [service, draw] of Object.entries(drawn)) {
    for (let index = 0; index < (counts[service] ?? 70); index++) {
      const [options, method, args] = draw();
      const request = {
        service,
        locale: pick(LANGUAGES),
        options,
        method,
        arguments: args,
      };
      // ICU writes every currency in tr-TR as it writes the lira, also in words: "¥26 Japon yeni".
      if (request.locale !== "tr-TR" || options?.style !== "currency") {
        asked.push({ ...request, answer: answer(request) });
      }
    }
  }
  return asked;
}

function answer({ service, locale, options, method, arguments: args }) {
  const [, type, name] = service.match(/^(\w+)\.prototype\.(\w+)$/) ?? [];
  if (type) {
    const value = type === "Date" ? new Date(args[0]) : args[0];
    return value[name](locale, options);
  }
  const formatter = new Intl[service](locale, options);
  if (method === "segment") {
    return Array.from(formatter.segment(args[0]), ({ segment }) => {
      return segment;
    });
  }
  return formatter[method](...args);
}

module.exports = { samples };
