#!/usr/bin/env node

/*
 * HOW EACH LANGUAGE WRITES DATES, NUMBERS, DURATIONS AND MONEY, FOR THE RUST SERVER.
 *
 * The Rust server has no Intl, so how each language writes money, percents,
 * durations, days, day ranges, months and timestamps is read from Node's Intl
 * (the Unicode CLDR) here and kept in one data file shared by ou_i18n::intl,
 * ou_i18n::dates and ou_i18n::figures:
 *
 *   rust/crates/ou-i18n/src/intl.json           the patterns all three modules read
 *   rust/crates/ou-i18n/tests/intl_samples.json what Intl writes of money, percents,
 *     days, months and ranges, which ou_i18n::intl's test holds itself to
 *   rust/crates/ou-i18n/fixtures/intl_dates.json what Intl writes of every date/time
 *     shape and month, which ou_i18n::dates's test holds itself to
 *   rust/crates/ou-i18n/fixtures/intl_figures.json what Intl writes of decimal
 *     percents, unit amounts and durations, which ou_i18n::figures's test holds itself to
 *
 * Run it after adding a language to rust/locales, or to take a newer Node's
 * words:
 *
 *   npm run i18n:server-intl
 *
 * It renders thousands of amounts, percents, durations, days, timestamps and
 * ranges from the patterns it made and refuses to write them while one differs
 * from Intl's. The languages write the digits and the calendar the Dashboard
 * does (packages/Common/Types/DateLanguage.ts, getNumberLocale and
 * getDateLocale): Arabic in Latin digits, every date on the Gregorian
 * calendar.
 */

const fs = require("node:fs");
const path = require("node:path");

const ROOT = path.resolve(__dirname, "../..");
const LOCALES = path.join(ROOT, "rust", "locales");
const CRATE = path.join(ROOT, "rust", "crates", "ou-i18n");
const PATTERNS = path.join(CRATE, "src", "intl.json");
const SAMPLES = path.join(CRATE, "tests", "intl_samples.json");
const DATE_FIXTURES = path.join(CRATE, "fixtures", "intl_dates.json");
const FIGURE_FIXTURES = path.join(CRATE, "fixtures", "intl_figures.json");

const MONTHS = Array.from({ length: 12 }, (_, index) => {
  return index;
});

// Arabic is written in Latin digits (LATIN_DIGIT_LANGUAGES in DateLanguage.ts).
const LATIN_DIGIT_LANGUAGES = ["ar"];

// The languages the server writes in: a file each in rust/locales.
function getLanguages() {
  return fs
    .readdirSync(LOCALES)
    .filter((name) => {
      return name.endsWith(".json") && name !== "SameAsEnglish.json";
    })
    .map((name) => {
      return name.slice(0, -".json".length);
    })
    .sort();
}

function getNumberLocale(language) {
  return LATIN_DIGIT_LANGUAGES.includes(language)
    ? `${language}-u-nu-latn`
    : language;
}

function getDateLocale(language) {
  return LATIN_DIGIT_LANGUAGES.includes(language)
    ? `${language}-u-ca-gregory-nu-latn`
    : `${language}-u-ca-gregory`;
}

function once(found, key, value, what) {
  if (found[key] !== undefined && found[key] !== value) {
    throw new Error(
      `${what} is written two ways, "${found[key]}" and "${value}": ou_i18n knows one.`,
    );
  }

  found[key] = value;
}

// ---------------------------------------------------------------------------
// Numbers, money and percents
// ---------------------------------------------------------------------------

const NUMBER_PARTS = ["integer", "group", "decimal", "fraction"];

// A number's parts, and what is written before and after its digits.
function split(parts) {
  const isNumber = parts.map((part) => {
    return NUMBER_PARTS.includes(part.type);
  });
  const first = isNumber.indexOf(true);
  const last = isNumber.lastIndexOf(true);
  const text = (some) => {
    return some
      .map((part) => {
        return part.value;
      })
      .join("");
  };

  return {
    before: text(parts.slice(0, first)),
    number: parts.slice(first, last + 1),
    after: text(parts.slice(last + 1)),
  };
}

function moneyFormat(language, currency, decimals) {
  return new Intl.NumberFormat(getNumberLocale(language), {
    style: "currency",
    currency,
    minimumFractionDigits: decimals,
    maximumFractionDigits: decimals,
  });
}

function percentFormat(language, decimals = 0) {
  return new Intl.NumberFormat(getNumberLocale(language), {
    style: "percent",
    minimumFractionDigits: decimals,
    maximumFractionDigits: decimals,
  });
}

/*
 * How digits are grouped: "1,234", "1.234", "12,34,567", "1234" but
 * "12.345". `unit` is the amount the format writes as 1: 0.01 for a percent.
 */
function readGrouping(format, unit) {
  const number = split(format.formatToParts(123456789.25 * unit)).number;
  const integers = number.filter((part) => {
    return part.type === "integer";
  });
  const of = (type) => {
    const part = number.find((candidate) => {
      return candidate.type === type;
    });

    return part ? part.value : "";
  };
  const isGrouped = split(format.formatToParts(1234 * unit)).number.some(
    (part) => {
      return part.type === "group";
    },
  );

  return {
    group: of("group"),
    decimal: of("decimal"),
    secondary: [...integers[integers.length - 2].value].length,
    minimum: isGrouped ? 1 : 2,
  };
}

// What is written around an amount: [before, after, before a minus, after it].
function readAffixes(format) {
  const positive = split(format.formatToParts(1234.5));
  const negative = split(format.formatToParts(-1234.5));

  return [positive.before, positive.after, negative.before, negative.after];
}

function readMoney(language, currencies) {
  // A code no language has a symbol for is written as the code itself.
  const plain = readAffixes(moneyFormat(language, "XXA", 2)).map((affix) => {
    return affix.replace("XXA", "¤");
  });
  const own = {};

  for (const currency of currencies) {
    const affixes = readAffixes(moneyFormat(language, currency, 2));
    const asPlain = plain.map((affix) => {
      return affix.replace("¤", currency);
    });

    if (JSON.stringify(affixes) !== JSON.stringify(asPlain)) {
      own[currency] = affixes;
    }
  }

  return { plain, own };
}

// ---------------------------------------------------------------------------
// Durations (units by plural form and unit list patterns)
// ---------------------------------------------------------------------------

// An amount keeps its unit on its line (holdUnitToNumber in DateLanguage.ts).
const NO_BREAK_SPACE = "\u00A0";

function heldTogether(text) {
  return text.replace(/ /g, NO_BREAK_SPACE);
}

const DURATION_UNITS = ["day", "hour", "minute"];

// "4\u00A0Stunden": an amount of a unit, its name in full.
function unitFormat(language, unit) {
  return new Intl.NumberFormat(getNumberLocale(language), {
    style: "unit",
    unit,
    unitDisplay: "long",
    maximumFractionDigits: 0,
  });
}

// What Intl writes between the units of a duration, with each in its place.
function listPattern(language, count) {
  return new Intl.ListFormat(getNumberLocale(language), {
    type: "unit",
    style: "long",
  }).format(
    Array.from({ length: count }, (_, index) => {
      return `{${index}}`;
    }),
  );
}

function readDurations(language) {
  const rules = new Intl.PluralRules(language);
  const units = {};

  for (const unit of DURATION_UNITS) {
    const format = unitFormat(language, unit);

    units[unit] = {};

    for (let amount = 0; amount <= 200; amount++) {
      const parts = format.formatToParts(amount);
      const pattern = heldTogether(
        parts
          .map((part) => {
            return part.type === "integer" ? "{amount}" : part.value;
          })
          .join(""),
      );

      once(
        units[unit],
        rules.select(amount),
        pattern,
        `${language} ${unit} ${rules.select(amount)}`,
      );
    }
  }

  return {
    units,
    lists: [listPattern(language, 2), listPattern(language, 3)],
  };
}

// ---------------------------------------------------------------------------
// Days, months, ranges and date/time shapes
// ---------------------------------------------------------------------------

const YEAR = 2026;

function utc(year, month, day, hour = 0, minute = 0) {
  return new Date(Date.UTC(year, month, day, hour, minute));
}

function dayFormat(language) {
  return new Intl.DateTimeFormat(getDateLocale(language), {
    day: "numeric",
    month: "short",
    year: "numeric",
    timeZone: "UTC",
  });
}

function monthFormat(language) {
  return new Intl.DateTimeFormat(getDateLocale(language), {
    month: "long",
    year: "numeric",
    timeZone: "UTC",
  });
}

// The shapes a date is written in (DateTextShape), by the name of each.
function dateShapes() {
  const all = [];

  for (const time of ["", "24", "12"]) {
    for (const weekday of [false, true]) {
      for (const year of [true, false]) {
        all.push({
          name: [
            weekday ? "weekday" : null,
            "date",
            year ? null : "withoutYear",
            time ? `time${time}` : null,
          ]
            .filter(Boolean)
            .join("-"),
          weekday,
          year,
          time,
          options: {
            month: "short",
            day: "numeric",
            ...(year ? { year: "numeric" } : {}),
            ...(weekday ? { weekday: "short" } : {}),
            // A 24-hour time keeps its zero ("05:14"); a 12-hour one has none.
            ...(time
              ? {
                  hour: time === "12" ? "numeric" : "2-digit",
                  minute: "2-digit",
                  hour12: time === "12",
                }
              : {}),
          },
        });
      }
    }
  }

  return all;
}

/*
 * The lists of month names a language's patterns use, each once: a pattern
 * names the list its month is in, "{m0}" the first day's month in list 0.
 */
class MonthNames {
  constructor() {
    this.lists = [];
  }

  /*
   * The number of the list with these names. A month a pattern never writes
   * there - December as the first of two months of one year - has none here,
   * and matches any.
   */
  use(names) {
    const isThese = (list) => {
      return MONTHS.every((month) => {
        return names[month] === undefined || names[month] === list[month];
      });
    };
    const index = this.lists.findIndex(isThese);

    return index >= 0
      ? index
      : this.lists.push(
          MONTHS.map((month) => {
            return names[month] || "";
          }),
        ) - 1;
  }
}

const DATE_FIELDS = { day: "d", month: "m", year: "y" };
const SHAPE_TOKENS = {
  day: "{d}",
  year: "{y}",
  weekday: "{weekday}",
  hour: "{hour}",
  minute: "{minute}",
  dayPeriod: "{dayPeriod}",
};

/*
 * A pattern from the parts Intl writes for each first month: the same text
 * around the same fields, with each month's name taken out into a list.
 * `partsOf` gives the parts of the dates whose first is in `month`, or null
 * where there are none; `monthOfEnd` the month the second date is in.
 */
function readPattern(partsOf, names, monthOfEnd) {
  const byMonth = MONTHS.map(partsOf);

  return byMonth[0]
    .map((part, index) => {
      const field = DATE_FIELDS[part.type];

      if (!field) {
        const isSame = byMonth.every((parts) => {
          return !parts || parts[index].value === part.value;
        });

        if (part.type !== "literal" || !isSame) {
          throw new Error(`${part.type} "${part.value}" is not a pattern's`);
        }

        return part.value;
      }

      // The second month of a range is the second date's, though ICU calls
      // both of them shared in Persian.
      const isSecond = byMonth[0].slice(0, index).some((earlier) => {
        return earlier.type === part.type;
      });
      const isEnd = part.source === "endRange" || isSecond;
      const name = isEnd ? field.toUpperCase() : field;

      // The days are the 3rd and the 9th: Italian writes a range's "03–09".
      if (field === "d" && [...part.value].length === 2) {
        return `{${name}${name}}`;
      }

      if (field !== "m") {
        return `{${name}}`;
      }

      const list = new Array(12);

      byMonth.forEach((parts, month) => {
        if (parts) {
          list[isEnd ? monthOfEnd(month) : month] = parts[index].value;
        }
      });

      return `{${name}${names.use(list)}}`;
    })
    .join("");
}

function readDates(language) {
  const names = new MonthNames();
  const locale = getDateLocale(language);
  const day = dayFormat(language);
  const month = monthFormat(language);
  const same = (at) => {
    return at;
  };
  const next = (at) => {
    return (at + 1) % 12;
  };
  const range = (start, end) => {
    return day.formatRangeToParts(start, end);
  };

  // Seed list 0 with the short month names used in standalone dates, then read
  // the long month+year pattern and the three range patterns.
  const dayPattern = readPattern(
    (at) => {
      return day.formatToParts(utc(YEAR, at, 3));
    },
    names,
    same,
  );
  const monthPattern = readPattern(
    (at) => {
      return month.formatToParts(utc(YEAR, at, 1));
    },
    names,
    same,
  );
  // Within a month, within a year, and from one year to another.
  const ranges = [
    readPattern(
      (at) => {
        return range(utc(YEAR, at, 3), utc(YEAR, at, 9));
      },
      names,
      same,
    ),
    readPattern(
      (at) => {
        return at === 11 ? null : range(utc(YEAR, at, 3), utc(YEAR, at + 1, 9));
      },
      names,
      next,
    ),
    readPattern(
      (at) => {
        return range(utc(YEAR, at, 3), utc(YEAR + 1, next(at), 9));
      },
      names,
      next,
    ),
  ];

  const weekdays = {};
  const dayPeriods = {};
  const shapes = {};

  for (const shape of dateShapes()) {
    const format = new Intl.DateTimeFormat(locale, {
      ...shape.options,
      timeZone: "UTC",
    });
    const shapeMonths = new Array(12);
    let template = null;

    for (let m = 0; m < 12; m++) {
      for (let d = 1; d <= 28; d += 3) {
        for (const hour of [0, 1, 11, 12, 13, 23]) {
          for (const minute of [0, 5, 30]) {
            const date = utc(YEAR, m, d, hour, minute);
            let pattern = "";

            for (const part of format.formatToParts(date)) {
              if (part.type === "literal") {
                pattern += part.value;
                continue;
              }

              if (part.type === "month") {
                once(
                  shapeMonths,
                  m,
                  part.value,
                  `${language} ${shape.name} month ${m + 1}`,
                );
                pattern += "{__month__}";
                continue;
              }

              if (!SHAPE_TOKENS[part.type]) {
                throw new Error(`${language}: unknown part ${part.type}`);
              }

              pattern += SHAPE_TOKENS[part.type];

              if (part.type === "weekday") {
                const weekday = date.getUTCDay();
                once(
                  weekdays,
                  weekday,
                  part.value,
                  `${language} day ${weekday}`,
                );
              } else if (part.type === "dayPeriod") {
                const half = hour < 12 ? 0 : 1;
                once(dayPeriods, half, part.value, `${language} half ${half}`);
              }
            }

            if (template === null) {
              template = pattern;
            } else if (template !== pattern) {
              throw new Error(
                `${language} ${shape.name} is written two ways, "${template}" and "${pattern}": ou_i18n knows one.`,
              );
            }
          }
        }
      }
    }

    const monthListIndex = names.use(shapeMonths);
    const resolved = template.replaceAll("{__month__}", `{m${monthListIndex}}`);
    shapes[shape.name] = resolved;
  }

  if (shapes.date !== dayPattern) {
    throw new Error(
      `${language}: date shape "${shapes.date}" differs from day pattern "${dayPattern}"`,
    );
  }

  return {
    month: monthPattern,
    ranges,
    months: names.lists,
    weekdays: Array.from({ length: 7 }, (_, index) => {
      return weekdays[index];
    }),
    dayPeriods: [dayPeriods[0], dayPeriods[1]],
    shapes,
  };
}

// ---------------------------------------------------------------------------
// The patterns, as ou_i18n::{intl,dates,figures} read them
// ---------------------------------------------------------------------------

function writeDigits(text, patterns) {
  return text.replace(/\d/g, (digit) => {
    return [...patterns.digits][Number(digit)];
  });
}

function writeNumber(amount, decimals, grouping, patterns) {
  const [whole, fraction] = new Intl.NumberFormat("en", {
    useGrouping: false,
    minimumFractionDigits: decimals,
    maximumFractionDigits: decimals,
  })
    .format(Math.abs(amount))
    .split(".");
  const groups = [];
  let rest = whole;

  if (rest.length >= 3 + grouping.minimum) {
    groups.unshift(rest.slice(-3));
    rest = rest.slice(0, -3);

    while (rest.length > grouping.secondary) {
      groups.unshift(rest.slice(-grouping.secondary));
      rest = rest.slice(0, -grouping.secondary);
    }
  }

  groups.unshift(rest);

  return writeDigits(
    groups.join("\u0001") + (fraction ? `\u0002${fraction}` : ""),
    patterns,
  )
    .replace(/\u0001/g, grouping.group)
    .replace("\u0002", grouping.decimal);
}

function writeMoney(amount, currency, decimals, patterns) {
  const affixes =
    patterns.money.own[currency] ||
    patterns.money.plain.map((affix) => {
      return affix.replace("¤", currency);
    });
  const isNegative = amount < 0 || Object.is(amount, -0);

  return (
    affixes[isNegative ? 2 : 0] +
    writeNumber(amount, decimals, patterns.money.number, patterns) +
    affixes[isNegative ? 3 : 1]
  );
}

function writePercent(percent, patterns) {
  return (
    patterns.percent.affixes[0] +
    writeNumber(percent, 0, patterns.percent.number, patterns) +
    patterns.percent.affixes[1]
  );
}

function writeEnglishPercent(english, patterns) {
  const figure = english.slice(0, -1);
  const [whole, decimals] = figure.split(".");
  const written =
    writeDigits(whole, patterns) +
    (decimals !== undefined
      ? patterns.percent.number.decimal + writeDigits(decimals, patterns)
      : "");

  return patterns.percent.affixes[0] + written + patterns.percent.affixes[1];
}

function writeDate(pattern, start, end, patterns) {
  return pattern.replace(/\{(dd?|DD?|[mMyY])(\d*)\}/g, (_, field, list) => {
    const date = field === field.toUpperCase() ? end : start;
    const day = String(date.getUTCDate());

    switch (field.toLowerCase()) {
      case "d":
        return writeDigits(day, patterns);
      case "dd":
        return writeDigits(day.padStart(2, "0"), patterns);
      case "y":
        return writeDigits(String(date.getUTCFullYear()), patterns);
      default:
        return patterns.dates.months[Number(list)][date.getUTCMonth()];
    }
  });
}

function writeShape(shape, date, patterns) {
  const pattern = patterns.dates.shapes[shape.name];
  const hour24 = date.getUTCHours();
  const twelve = hour24 % 12 === 0 ? 12 : hour24 % 12;
  const hour =
    shape.time === "12" ? String(twelve) : String(hour24).padStart(2, "0");

  return pattern.replace(/\{([^}]+)\}/g, (_, field) => {
    switch (field) {
      case "d":
        return writeDigits(String(date.getUTCDate()), patterns);
      case "y":
        return writeDigits(String(date.getUTCFullYear()), patterns);
      case "hour":
        return writeDigits(hour, patterns);
      case "minute":
        return writeDigits(
          String(date.getUTCMinutes()).padStart(2, "0"),
          patterns,
        );
      case "weekday":
        return patterns.dates.weekdays[date.getUTCDay()];
      case "dayPeriod":
        return patterns.dates.dayPeriods[hour24 < 12 ? 0 : 1];
      default:
        if (field.startsWith("m")) {
          return patterns.dates.months[Number(field.slice(1))][
            date.getUTCMonth()
          ];
        }
        throw new Error(`Unknown shape token: {${field}}`);
    }
  });
}

function writeRange(start, end, patterns) {
  const index =
    start.getUTCFullYear() !== end.getUTCFullYear()
      ? 2
      : start.getUTCMonth() !== end.getUTCMonth()
        ? 1
        : 0;

  return writeDate(patterns.dates.ranges[index], start, end, patterns);
}

function readPatterns(language, currencies) {
  const digits = new Intl.NumberFormat(getNumberLocale(language), {
    useGrouping: false,
  })
    .format(9876543210)
    .replace(/[^\p{Nd}]/gu, "");
  const percent = split(percentFormat(language, 0).formatToParts(0.12));
  const money = readMoney(language, currencies);

  return {
    digits: [...digits].reverse().join(""),
    money: {
      number: readGrouping(moneyFormat(language, "USD", 2), 1),
      plain: money.plain,
      own: money.own,
    },
    percent: {
      number: readGrouping(
        new Intl.NumberFormat(getNumberLocale(language), {
          style: "percent",
          maximumFractionDigits: 2,
        }),
        0.01,
      ),
      affixes: [percent.before, percent.after],
    },
    dates: readDates(language),
    durations: readDurations(language),
  };
}

// ---------------------------------------------------------------------------
// Checked against Intl
// ---------------------------------------------------------------------------

const AMOUNTS = [
  0, 0.004, 0.005, 1, 9.995, 12.4, 99.5, 999.99, 1000, 1234.5, 4120, 9999.5,
  12345.67, 123456.78, 1234567.89, 98765432.1,
];
const PERCENTS = [0, 1, 12, 57, 100, 1234, 12345, 1234567];

// Dates that reach each month's name, each weekday's, both halves of a day and each width of a number.
const FIXTURE_DATES = [
  utc(YEAR, 0, 1, 0, 0),
  utc(YEAR, 1, 9, 9, 5),
  utc(YEAR, 2, 31, 12, 0),
  utc(YEAR, 3, 15, 23, 59),
  utc(YEAR, 4, 4, 5, 7),
  utc(YEAR, 5, 30, 13, 30),
  utc(YEAR, 6, 11, 11, 59),
  utc(YEAR, 7, 23, 12, 30),
  utc(YEAR, 8, 10, 10, 10),
  utc(YEAR, 9, 6, 0, 45),
  utc(YEAR, 10, 26, 15, 7),
  utc(YEAR, 11, 4, 10, 15),
];

// Every amount whose plural form some language writes its own way.
const FIXTURE_AMOUNTS = [
  0, 1, 2, 3, 5, 10, 11, 12, 14, 20, 21, 22, 59, 99, 100, 101, 102, 103, 111,
];

// Minutes that come to each number of units: none, and one to three of them.
const FIXTURE_MINUTES = [0, 1, 45, 60, 279, 1440, 1501, 2 * 1440 + 3 * 60 + 4];

const FIXTURE_PERCENTS = [
  [0.9995, "99.95%"],
  [1, "100.00%"],
  [0.05, "5.00%"],
];

function* eachCheck(language, currencies, patterns) {
  for (const currency of currencies) {
    for (const decimals of [0, 2]) {
      const format = moneyFormat(language, currency, decimals);

      for (const amount of AMOUNTS) {
        for (const signed of [amount, -amount]) {
          yield [
            format.format(signed),
            writeMoney(signed, currency, decimals, patterns),
          ];
        }
      }
    }
  }

  for (const percent of PERCENTS) {
    yield [
      percentFormat(language, 0).format(percent / 100),
      writePercent(percent, patterns),
    ];
  }

  const decimalPercent = percentFormat(language, 2);

  for (const [value, english] of FIXTURE_PERCENTS) {
    yield [
      decimalPercent.format(value),
      writeEnglishPercent(english, patterns),
    ];
  }

  const day = dayFormat(language);
  const month = monthFormat(language);

  for (const at of MONTHS) {
    const start = utc(YEAR, at, 3);

    yield [
      day.format(start),
      writeDate(patterns.dates.shapes.date, start, start, patterns),
    ];
    yield [
      month.format(start),
      writeDate(patterns.dates.month, start, start, patterns),
    ];

    for (let days = 1; days < 420; days += 13) {
      const end = new Date(start.getTime() + days * 24 * 60 * 60 * 1000);

      yield [day.formatRange(start, end), writeRange(start, end, patterns)];
    }
  }

  const dateLocale = getDateLocale(language);

  for (const shape of dateShapes()) {
    const format = new Intl.DateTimeFormat(dateLocale, {
      ...shape.options,
      timeZone: "UTC",
    });

    for (const date of FIXTURE_DATES) {
      yield [format.format(date), writeShape(shape, date, patterns)];
    }
  }

  const rules = new Intl.PluralRules(language);

  for (const unit of DURATION_UNITS) {
    const format = unitFormat(language, unit);

    for (const amount of FIXTURE_AMOUNTS) {
      const form = rules.select(amount);
      const written = patterns.durations.units[unit][form].replace(
        "{amount}",
        writeDigits(String(amount), patterns),
      );

      yield [heldTogether(format.format(amount)), written];
    }
  }
}

function check(language, currencies, patterns) {
  let count = 0;

  for (const [wanted, written] of eachCheck(language, currencies, patterns)) {
    if (wanted !== written) {
      throw new Error(
        `${language}: Intl writes ${JSON.stringify(wanted)}, the patterns ${JSON.stringify(written)}`,
      );
    }

    count++;
  }

  return count;
}

// ---------------------------------------------------------------------------
// Test fixtures written from Intl itself, which the Rust tests read
// ---------------------------------------------------------------------------

function readSamples(language) {
  const iso = (date) => {
    return date.toISOString().slice(0, 10);
  };
  const day = dayFormat(language);
  const ranges = [
    [utc(YEAR, 10, 16), utc(YEAR, 10, 22)],
    [utc(YEAR, 10, 30), utc(YEAR, 11, 6)],
    [utc(YEAR, 11, 28), utc(YEAR + 1, 0, 3)],
  ];

  return {
    money: [
      [4120, "USD", 0],
      [12.4, "EUR", 2],
      [-1234567.891, "EUR", 0],
      [0.005, "JPY", 2],
      [98765432.1, "INR", 2],
      [1000, "CHF", 0],
      [-80.5, "SEK", 2],
    ].map(([amount, currency, decimals]) => {
      return {
        amount,
        currency,
        decimals,
        text: moneyFormat(language, currency, decimals).format(amount),
      };
    }),
    percents: [0, 12, 1234].map((percent) => {
      return {
        percent,
        text: percentFormat(language, 0).format(percent / 100),
      };
    }),
    days: MONTHS.map((at) => {
      const date = utc(YEAR, at, 9);

      return { day: iso(date), text: day.format(date) };
    }),
    months: MONTHS.map((at) => {
      const date = utc(YEAR, at, 1);

      return {
        month: iso(date).slice(0, 7),
        text: monthFormat(language).format(date),
      };
    }),
    ranges: ranges.map(([start, end]) => {
      return {
        start: iso(start),
        end: iso(end),
        text: day.formatRange(start, end),
      };
    }),
  };
}

function readDateTexts(language) {
  const locale = getDateLocale(language);

  return Object.fromEntries(
    dateShapes().map((shape) => {
      const format = new Intl.DateTimeFormat(locale, {
        ...shape.options,
        timeZone: "UTC",
      });

      return [
        shape.name,
        FIXTURE_DATES.map((date) => {
          return format.format(date);
        }),
      ];
    }),
  );
}

function readFigureTexts(language) {
  const amountOf = (unit, amount) => {
    return heldTogether(unitFormat(language, unit).format(amount));
  };

  return {
    percents: FIXTURE_PERCENTS.map(([value]) => {
      return percentFormat(language, 2).format(value);
    }),
    amounts: Object.fromEntries(
      DURATION_UNITS.map((unit) => {
        return [
          unit,
          FIXTURE_AMOUNTS.map((amount) => {
            return amountOf(unit, amount);
          }),
        ];
      }),
    ),
    // As OneUptimeDate.convertMinutesToDaysHoursAndMinutes: the minutes always.
    durations: FIXTURE_MINUTES.map((minutes) => {
      const days = Math.floor(minutes / 1440);
      const hours = Math.floor((minutes % 1440) / 60);

      return new Intl.ListFormat(getNumberLocale(language), {
        type: "unit",
        style: "long",
      }).format([
        ...(days > 0 ? [amountOf("day", days)] : []),
        ...(hours > 0 ? [amountOf("hour", hours)] : []),
        amountOf("minute", minutes % 60),
      ]);
    }),
  };
}

function writeJson(file, value, indent) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${JSON.stringify(value, null, indent)}\n`);
}

function main() {
  const currencies = Intl.supportedValuesOf("currency");
  const patterns = {};
  const samples = {};
  const dateTexts = {};
  const dateMonths = {};
  const figureTexts = {};
  let count = 0;

  for (const language of getLanguages()) {
    patterns[language] = readPatterns(language, currencies);
    count += check(language, currencies, patterns[language]);
    samples[language] = readSamples(language);
    if (language !== "en") {
      dateTexts[language] = readDateTexts(language);
      dateMonths[language] = FIXTURE_DATES.map((date) => {
        return monthFormat(language).format(date);
      });
      figureTexts[language] = readFigureTexts(language);
    }
  }

  writeJson(PATTERNS, patterns, 1);
  writeJson(SAMPLES, samples, 1);
  writeJson(
    DATE_FIXTURES,
    {
      dates: FIXTURE_DATES.map((date) => {
        return date.toISOString().slice(0, "2026-01-01T00:00:00".length);
      }),
      texts: dateTexts,
      months: dateMonths,
    },
    2,
  );
  writeJson(
    FIGURE_FIXTURES,
    {
      percents: FIXTURE_PERCENTS.map(([, english]) => {
        return english;
      }),
      amounts: FIXTURE_AMOUNTS,
      minutes: FIXTURE_MINUTES,
      texts: figureTexts,
    },
    2,
  );

  // eslint-disable-next-line no-console
  console.log(
    `${Object.keys(patterns).length} languages, ${count} figures as Intl ${process.versions.icu} (CLDR ${process.versions.cldr}, Node.js ${process.version}) writes them.`,
  );
}

main();
