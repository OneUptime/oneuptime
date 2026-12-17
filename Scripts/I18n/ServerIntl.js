/*
 * HOW EACH LANGUAGE WRITES MONEY, PERCENTS AND DAYS, FOR THE RUST SERVER.
 *
 * The server writes some figures in their reader's language - a cloud cost
 * report's money, percents, days and months. Node's Intl knows how every
 * language writes them; the Rust server has no Intl, so this script takes
 * what it needs from Intl and writes it down:
 *
 *   rust/crates/ou-i18n/src/intl.json          the patterns ou_i18n::intl reads
 *   rust/crates/ou-i18n/tests/intl_samples.json  what Intl writes of a few
 *     amounts, days and months in every language, which a test holds
 *     ou_i18n::intl to
 *
 * Run it after adding a language to rust/locales, or to take a newer Node's
 * words:
 *
 *   node Scripts/I18n/ServerIntl.js
 *
 * It renders thousands of amounts, days and ranges from the patterns it made
 * and refuses to write them while one differs from Intl's. The languages
 * write the digits and the calendar the Dashboard does
 * (packages/Common/Types/DateLanguage.ts, getNumberLocale and
 * getDateLocale): Arabic in Latin digits, every date on the Gregorian
 * calendar.
 */

const fs = require("fs");
const path = require("path");

const ROOT = path.resolve(__dirname, "../..");
const LOCALES = path.join(ROOT, "rust/locales");
const PATTERNS = path.join(ROOT, "rust/crates/ou-i18n/src/intl.json");
const SAMPLES = path.join(ROOT, "rust/crates/ou-i18n/tests/intl_samples.json");

const MONTHS = Array.from({ length: 12 }, (_, index) => {
  return index;
});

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
  return language === "ar" ? "ar-u-nu-latn" : language;
}

function getDateLocale(language) {
  return language === "ar"
    ? "ar-u-ca-gregory-nu-latn"
    : `${language}-u-ca-gregory`;
}

// ---------------------------------------------------------------------------
// Numbers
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

function percentFormat(language) {
  return new Intl.NumberFormat(getNumberLocale(language), {
    style: "percent",
    minimumFractionDigits: 0,
    maximumFractionDigits: 0,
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
// Days
// ---------------------------------------------------------------------------

function utc(year, month, day) {
  return new Date(Date.UTC(year, month, day));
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

function readDays(language) {
  const names = new MonthNames();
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

  return {
    day: readPattern(
      (at) => {
        return day.formatToParts(utc(2026, at, 3));
      },
      names,
      same,
    ),
    month: readPattern(
      (at) => {
        return month.formatToParts(utc(2026, at, 1));
      },
      names,
      same,
    ),
    // Within a month, within a year, and from one year to another.
    ranges: [
      readPattern(
        (at) => {
          return range(utc(2026, at, 3), utc(2026, at, 9));
        },
        names,
        same,
      ),
      readPattern(
        (at) => {
          return at === 11
            ? null
            : range(utc(2026, at, 3), utc(2026, at + 1, 9));
        },
        names,
        next,
      ),
      readPattern(
        (at) => {
          return range(utc(2026, at, 3), utc(2027, next(at), 9));
        },
        names,
        next,
      ),
    ],
    months: names.lists,
  };
}

// ---------------------------------------------------------------------------
// The patterns, as ou_i18n::intl reads them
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
  const percent = split(percentFormat(language).formatToParts(0.12));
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
    dates: readDays(language),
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
      percentFormat(language).format(percent / 100),
      writePercent(percent, patterns),
    ];
  }

  const day = dayFormat(language);
  const month = monthFormat(language);

  for (const at of MONTHS) {
    const start = utc(2026, at, 3);

    yield [
      day.format(start),
      writeDate(patterns.dates.day, start, start, patterns),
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

// What Intl writes of a few figures, which the Rust test reads.
function readSamples(language) {
  const iso = (date) => {
    return date.toISOString().slice(0, 10);
  };
  const day = dayFormat(language);
  const ranges = [
    [utc(2026, 10, 16), utc(2026, 10, 22)],
    [utc(2026, 10, 30), utc(2026, 11, 6)],
    [utc(2026, 11, 28), utc(2027, 0, 3)],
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
      return { percent, text: percentFormat(language).format(percent / 100) };
    }),
    days: MONTHS.map((at) => {
      const date = utc(2026, at, 9);

      return { day: iso(date), text: day.format(date) };
    }),
    months: MONTHS.map((at) => {
      const date = utc(2026, at, 1);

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

function main() {
  const currencies = Intl.supportedValuesOf("currency");
  const patterns = {};
  const samples = {};
  let count = 0;

  for (const language of getLanguages()) {
    patterns[language] = readPatterns(language, currencies);
    count += check(language, currencies, patterns[language]);
    samples[language] = readSamples(language);
  }

  fs.writeFileSync(PATTERNS, `${JSON.stringify(patterns, null, 1)}\n`);
  fs.mkdirSync(path.dirname(SAMPLES), { recursive: true });
  fs.writeFileSync(SAMPLES, `${JSON.stringify(samples, null, 1)}\n`);
  console.log(
    `${Object.keys(patterns).length} languages, ${count} figures as Intl ${process.versions.icu} writes them.`,
  );
}

main();
