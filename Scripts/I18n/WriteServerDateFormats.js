#!/usr/bin/env node

/*
 * Writes how the server writes a date in each language it writes to people
 * in: rust/crates/ou-i18n/data/date_formats.json, which ou_i18n::dates
 * reads, and what Intl writes for dates of every month, weekday and half of
 * the day, which its tests hold it to
 * (rust/crates/ou-i18n/fixtures/intl_dates.json).
 *
 *   node Scripts/I18n/WriteServerDateFormats.js
 *
 * The words, their order and the marks between them are Intl's (the
 * Unicode CLDR), as a browser writes them on a page in the language
 * (OneUptimeDate, packages/Common/Types/DateLanguage.ts): the month and the
 * weekday by their short names, on the Gregorian calendar, in the digits the
 * language writes OneUptime's numbers in. Rust has no such data of its own,
 * so it is read from Node's here and committed. Nothing holds the files to
 * the Node.js you run: run this again to add a language, or to take up what
 * a newer CLDR writes, and read the difference before you commit it.
 */

const fs = require("node:fs");
const path = require("node:path");

const ROOT = path.join(__dirname, "..", "..");
const LOCALES = path.join(ROOT, "rust", "locales");
const CRATE = path.join(ROOT, "rust", "crates", "ou-i18n");
const FORMATS = path.join(CRATE, "data", "date_formats.json");
const FIXTURES = path.join(CRATE, "fixtures", "intl_dates.json");

// Arabic is written in Latin digits (LATIN_DIGIT_LANGUAGES in DateLanguage.ts).
const LATIN_DIGIT_LANGUAGES = ["ar"];

// Every language the server writes in but English, which it writes itself.
function languages() {
  return fs
    .readdirSync(LOCALES)
    .filter((name) => {
      return /^[a-z]{2}(-[A-Z]{2})?\.json$/.test(name) && name !== "en.json";
    })
    .map((name) => {
      return name.slice(0, -".json".length);
    })
    .sort();
}

function localeOf(language) {
  return LATIN_DIGIT_LANGUAGES.includes(language)
    ? `${language}-u-ca-gregory-nu-latn`
    : `${language}-u-ca-gregory`;
}

// The shapes a date is written in (DateTextShape), by the name of each.
function shapes() {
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

const TOKENS = {
  day: "{day}",
  month: "{month}",
  year: "{year}",
  weekday: "{weekday}",
  hour: "{hour}",
  minute: "{minute}",
  dayPeriod: "{dayPeriod}",
};

const YEAR = 2026;

function at(month, day, hour, minute) {
  return new Date(Date.UTC(YEAR, month, day, hour, minute));
}

function once(found, key, value, what) {
  if (found[key] !== undefined && found[key] !== value) {
    throw new Error(
      `${what} is written two ways, "${found[key]}" and "${value}": ou_i18n::dates knows one.`,
    );
  }

  found[key] = value;
}

// One language's months, weekdays, halves of the day, digits and patterns.
function formatsOf(language) {
  const locale = localeOf(language);
  const digits = Array.from({ length: 10 }, (_, digit) => {
    return new Intl.NumberFormat(locale, { useGrouping: false }).format(digit);
  }).join("");
  const months = {};
  const weekdays = {};
  const dayPeriods = {};
  const patterns = {};

  for (const shape of shapes()) {
    const format = new Intl.DateTimeFormat(locale, {
      ...shape.options,
      timeZone: "UTC",
    });

    for (let month = 0; month < 12; month++) {
      for (let day = 1; day <= 28; day += 3) {
        for (const hour of [0, 1, 11, 12, 13, 23]) {
          for (const minute of [0, 5, 30]) {
            const date = at(month, day, hour, minute);
            let pattern = "";

            for (const part of format.formatToParts(date)) {
              if (part.type === "literal") {
                pattern += part.value;
                continue;
              }

              if (!TOKENS[part.type]) {
                throw new Error(`${language}: unknown part ${part.type}`);
              }

              pattern += TOKENS[part.type];

              if (part.type === "month") {
                once(
                  months,
                  month,
                  part.value,
                  `${language} month ${month + 1}`,
                );
              } else if (part.type === "weekday") {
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

            once(patterns, shape.name, pattern, `${language} ${shape.name}`);
          }
        }
      }
    }
  }

  return {
    digits,
    months: Object.values(months),
    weekdays: Object.values(weekdays),
    dayPeriods: Object.values(dayPeriods),
    patterns,
    ...monthFormatsOf(language),
  };
}

// A month in full with its year: "July 2026" (moment's "MMMM YYYY").
function monthFormat(language) {
  return new Intl.DateTimeFormat(localeOf(language), {
    month: "long",
    year: "numeric",
    timeZone: "UTC",
  });
}

// One language's months in full, and the pattern that puts one by its year.
function monthFormatsOf(language) {
  const longMonths = {};
  const patterns = {};

  for (let month = 0; month < 12; month++) {
    const pattern = monthFormat(language)
      .formatToParts(at(month, 1, 0, 0))
      .map((part) => {
        if (part.type === "month") {
          longMonths[month] = part.value;
        }

        return TOKENS[part.type] || part.value;
      })
      .join("");

    once(patterns, "month", pattern, `${language} month and year`);
  }

  return {
    longMonths: Object.values(longMonths),
    monthAndYear: patterns.month,
  };
}

// Dates that reach each month's name, each weekday's, both halves of a day and each width of a number.
const FIXTURE_DATES = [
  at(0, 1, 0, 0),
  at(1, 9, 9, 5),
  at(2, 31, 12, 0),
  at(3, 15, 23, 59),
  at(4, 4, 5, 7),
  at(5, 30, 13, 30),
  at(6, 11, 11, 59),
  at(7, 23, 12, 30),
  at(8, 10, 10, 10),
  at(9, 6, 0, 45),
  at(10, 26, 15, 7),
  at(11, 4, 10, 15),
];

// What Intl writes in one language: by shape, each date's text.
function textsOf(language) {
  return Object.fromEntries(
    shapes().map((shape) => {
      const format = new Intl.DateTimeFormat(localeOf(language), {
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

function write(file, value) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
}

const formats = {};
const texts = {};
const months = {};

for (const language of languages()) {
  formats[language] = formatsOf(language);
  texts[language] = textsOf(language);
  months[language] = FIXTURE_DATES.map((date) => {
    return monthFormat(language).format(date);
  });
}

write(FORMATS, formats);
write(FIXTURES, {
  dates: FIXTURE_DATES.map((date) => {
    return date.toISOString().slice(0, "2026-01-01T00:00:00".length);
  }),
  texts,
  months,
});

// eslint-disable-next-line no-console
console.log(
  `Wrote the dates of ${Object.keys(formats).length} languages, as CLDR ${process.versions.cldr} (Node.js ${process.version}) writes them.`,
);
