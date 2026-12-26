#!/usr/bin/env node

/*
 * WHAT EVERY LANGUAGE NEEDS TO WRITE DATES, NUMBERS, LISTS AND NAMES, FOR THE
 * Intl OF CUSTOMERS' SCRIPTS (rust/crates/ou-intl).
 *
 *   npm run i18n:intl-data
 *
 * Customers wrote their scripts for Node.js, whose Intl is ICU with the data of
 * the Unicode CLDR for all languages. Node.js carries that data in its own
 * program, and this script copies from the Node.js it runs in what Intl reads:
 *
 *   rust/crates/ou-intl/data/<topic>.br     a topic of all languages, as text
 *     compressed with Brotli: a line per language, its name, a tab, and its own
 *     entries as JSON. What a language does not say it takes from the one it
 *     falls back to, last from "root" (ou_intl::data).
 *   rust/crates/ou-intl/data/shared.json.br what is the same for all languages:
 *     the regions' habits, the rules of plurals, the time zones' families.
 *   rust/crates/ou-intl/tests/samples.jsonl what this Node.js answers to some
 *     requests, a line for each, which the crate's test holds it to. The first
 *     line names the versions.
 *
 * Run it with a newer Node.js to take a newer CLDR, and then run the crate's
 * tests: they hold ou_intl to what that Node.js writes.
 *
 * Plain CommonJS with no dependencies.
 */
const fs = require("fs");
const path = require("path");
const zlib = require("zlib");

const { Alias, IcuData } = require("./IcuData.js");
const { samples } = require("./IntlSamples.js");
const { likelySubtags } = require("./LikelySubtags.js");
const { lunarMonths, persianExceptions } = require("./LunarMonths.js");

const OUTPUT =
  process.argv[2] ?? path.resolve(__dirname, "../../rust/crates/ou-intl/data");

const SAMPLES = path.resolve(OUTPUT, "../tests/samples.jsonl");

// An entry that stands for another one of the same language.
const ALIAS = "=>";

const CALENDAR_ENTRIES = [
  "AmPmMarkers",
  "AmPmMarkersAbbr",
  "AmPmMarkersNarrow",
  "DateTimePatterns",
  "DateTimePatterns%atTime",
  "appendItems",
  "availableFormats",
  "cyclicNameSets",
  "dayNames",
  "dayPeriod",
  "eras",
  "monthNames",
  "monthPatterns",
];

const FIELDS = [
  "era",
  "year",
  "quarter",
  "month",
  "week",
  "weekday",
  "day",
  "dayperiod",
  "hour",
  "minute",
  "second",
  "zone",
];

const UNITS = Intl.supportedValuesOf("unit");

// The units of two units that have words of their own.
const COMPOUND_UNITS = [
  "kilometer-per-hour",
  "liter-per-kilometer",
  "meter-per-second",
  "mile-per-gallon",
  "mile-per-hour",
];

function isTable(value) {
  return (
    typeof value === "object" &&
    value !== null &&
    !Array.isArray(value) &&
    !(value instanceof Alias)
  );
}

// The entries of a table that `keep` holds on to, each as it says; undefined
// where none is left.
function pick(table, keep) {
  if (!isTable(table)) {
    return table;
  }
  const kept = Object.entries(table)
    .map(([key, value]) => {
      return [key, keep(key, value)];
    })
    .filter(([, value]) => {
      return value !== undefined;
    });
  return kept.length > 0 ? Object.fromEntries(kept) : undefined;
}

function only(table, names) {
  return pick(table, (name, value) => {
    return names.includes(name) ? value : undefined;
  });
}

// Quarters, weeks and what is worded by a plural are nothing Intl asks for.
function isPatternOfIntl(skeleton, pattern) {
  return typeof pattern === "string" && !/[QqWw]/.test(skeleton);
}

function calendars(bundle, keep) {
  return pick(bundle.calendar, (type, calendar) => {
    return type === "default" ? undefined : pick(calendar, keep);
  });
}

function withoutQuarters(table) {
  return pick(table, (name, value) => {
    return /^(Quarter|Week)/.test(name) ? undefined : value;
  });
}

const TOPICS = {
  // How dates and times are written, and the names of months and days.
  dates: {
    tree: "",
    read: (bundle) => {
      return calendars(bundle, (name, value) => {
        if (!CALENDAR_ENTRIES.includes(name)) {
          return undefined;
        }
        switch (name) {
          case "availableFormats":
            return pick(value, (skeleton, pattern) => {
              return isPatternOfIntl(skeleton, pattern) ? pattern : undefined;
            });
          case "appendItems":
            return withoutQuarters(value);
          case "cyclicNameSets":
            return only(value, ["years"]);
          case "eras":
            return pick(value, (width, names) => {
              return width.includes("%") ? undefined : names;
            });
          default:
            return value;
        }
      });
    },
  },

  // How the span between two dates is written.
  intervals: {
    tree: "",
    read: (bundle) => {
      return calendars(bundle, (name, value) => {
        return name === "intervalFormats"
          ? pick(value, (skeleton, patterns) => {
              return /[QqWw]/.test(skeleton) ? undefined : patterns;
            })
          : undefined;
      });
    },
  },

  // The digits, signs and patterns of numbers.
  numbers: {
    tree: "",
    read: (bundle) => {
      return bundle.NumberElements;
    },
  },

  lists: {
    tree: "",
    read: (bundle) => {
      return bundle.listPattern;
    },
  },

  // The names of a date's fields, and "in 3 days", "yesterday".
  fields: {
    tree: "",
    read: (bundle) => {
      return pick(bundle.fields, (name, value) => {
        return FIELDS.includes(name.split("-")[0])
          ? isTable(value)
            ? only(value, ["dn", "relative", "relativeTime"])
            : value
          : undefined;
      });
    },
  },

  // The names of time zones.
  zones: {
    tree: "zone",
    read: (bundle) => {
      return bundle.zoneStrings;
    },
  },

  // The signs of currencies: "$", "US$".
  symbols: {
    tree: "curr",
    read: (bundle) => {
      const { Currencies, currencySpacing } = bundle;
      const narrow = bundle["Currencies%narrow"];
      const symbols = pick(Currencies, (code, [symbol, , format]) => {
        return format ? [symbol, format] : symbol;
      });
      return pick({ symbols, narrow, currencySpacing }, (_, value) => {
        return value;
      });
    },
  },

  // The names of currencies: "US dollars".
  currencies: {
    tree: "curr",
    read: (bundle) => {
      const { Currencies, CurrencyPlurals, CurrencyUnitPatterns } = bundle;
      const names = pick(Currencies, (_, [, name]) => {
        return name;
      });
      return pick(
        { names, plurals: CurrencyPlurals, patterns: CurrencyUnitPatterns },
        (_, value) => {
          return value;
        },
      );
    },
  },

  units: {
    tree: "unit",
    read: (bundle) => {
      const widths = only(bundle, ["units", "unitsShort", "unitsNarrow"]);
      return pick(widths, (_, width) => {
        return pick(width, (kind, units) => {
          return kind === "compound"
            ? only(units, ["per"])
            : pick(units, (unit, words) => {
                return UNITS.includes(unit) || COMPOUND_UNITS.includes(unit)
                  ? words
                  : undefined;
              });
        });
      });
    },
  },

  // The names of countries and regions.
  regions: {
    tree: "region",
    read: (bundle) => {
      return only(bundle, ["Countries", "Countries%short"]);
    },
  },

  // The names of languages, scripts and calendars.
  languages: {
    tree: "lang",
    read: (bundle) => {
      const { Types } = bundle;
      return pick(
        {
          ...only(bundle, [
            "Languages",
            "Languages%menu",
            "Languages%short",
            "Languages%long",
            "Scripts",
            "Scripts%short",
            "Scripts%stand-alone",
            "Variants",
            "localeDisplayPattern",
          ]),
          Types: only(Types, ["calendar"]),
        },
        (_, value) => {
          return value;
        },
      );
    },
  },
};

function toJson(value) {
  return JSON.stringify(value, (_, entry) => {
    if (typeof entry === "string" && entry.startsWith(ALIAS)) {
      throw new Error(`a word that looks like an alias: ${entry}`);
    }
    return entry instanceof Alias
      ? new String(ALIAS + entry.path.replace("/LOCALE/", ""))
      : entry;
  });
}

function languagesOf(data, tree) {
  return data
    .names(tree)
    .filter((name) => {
      return name === "root" || /^[a-z]{2,3}(_|$)/.test(name);
    })
    .filter((name) => {
      return data.read(tree, name)["%%ALIAS"] === undefined;
    })
    .sort();
}

// The entries by name, in the order of their bytes: ou_intl searches them so.
function linesOf(entries) {
  return entries
    .map(([name, content]) => {
      return `${name}\t${content}\n`;
    })
    .join("");
}

function topicText(data, { tree, read }) {
  return linesOf(
    languagesOf(data, tree)
      .map((name) => {
        return [name, read(data.read(tree, name))];
      })
      .filter(([, entries]) => {
        return entries !== undefined;
      })
      .map(([name, entries]) => {
        return [name, toJson(entries)];
      }),
  );
}

// ---------------------------------------------------------------------------
// What all languages share
// ---------------------------------------------------------------------------

// The bundle each language falls back to where that is not the one named by
// leaving its last part out, and the names that stand for another language.
function families(data) {
  const parents = {};
  const aliases = {};
  const names = data.names("").filter((name) => {
    return /^[a-z]{2,3}(_|$)/.test(name);
  });
  for (const name of names) {
    const bundle = data.read("", name);
    if (bundle["%%ALIAS"]) {
      aliases[name] = bundle["%%ALIAS"];
    } else if (bundle["%%Parent"]) {
      parents[name] = bundle["%%Parent"];
    }
  }
  const { parentLocales } = data.read("", "supplementalData");
  for (const [parent, children] of Object.entries(parentLocales)) {
    for (const child of [children].flat()) {
      parents[child] = parent;
    }
  }
  return { aliases, parents };
}

// The languages each part of Intl knows, asked of Node.js: a tag is one of
// them when it comes back as it was given.
function supported(data) {
  const letters = [..."abcdefghijklmnopqrstuvwxyz"];
  const codes = letters.flatMap((a) => {
    return letters.flatMap((b) => {
      return [
        a + b,
        ...letters.map((c) => {
          return a + b + c;
        }),
      ];
    });
  });
  const tags = data
    .names("")
    .filter((name) => {
      return /^[a-z]{2,3}(_|$)/.test(name);
    })
    .flatMap((name) => {
      const tag = name.replaceAll("_", "-");
      return [tag, tag.replace(/-[A-Z][a-z]{3}(?=-|$)/, "")];
    });
  // Without the names Intl gives another one ("no-NO-NY").
  const candidates = [...new Set([...codes, ...tags])].filter((tag) => {
    return (
      /^[a-z]{2,3}(-[A-Z][a-z]{3})?(-[A-Z]{2}|-\d{3})?$/.test(tag) &&
      Intl.getCanonicalLocales(tag)[0] === tag
    );
  });
  const services = {
    Collator: {},
    DateTimeFormat: {},
    DisplayNames: { type: "region" },
    DurationFormat: {},
    ListFormat: {},
    NumberFormat: {},
    PluralRules: {},
    RelativeTimeFormat: {},
    Segmenter: {},
  };
  const known = {};
  for (const [service, options] of Object.entries(services)) {
    for (const tag of candidates) {
      const { locale } = new Intl[service](tag, options).resolvedOptions();
      if (locale === tag) {
        (known[tag] ??= []).push(service);
      }
    }
  }
  const names = Object.keys(services);
  // Every tag once, under the letters of the services that know it.
  const groups = {};
  for (const [tag, by] of Object.entries(known)) {
    const key = by.length === names.length ? "*" : by.join(" ");
    (groups[key] ??= []).push(tag);
  }
  return Object.fromEntries(
    Object.entries(groups).map(([key, tags]) => {
      return [key, tags.sort().join(" ")];
    }),
  );
}

function withoutSamples(rules) {
  return pick(rules, (_, set) => {
    return pick(set, (category, rule) => {
      const condition = rule.split("@")[0].trim();
      return condition === "" ? undefined : condition;
    });
  });
}

function plurals(data) {
  const {
    locales,
    locales_ordinals: ordinals,
    rules,
  } = data.read("", "plurals");
  const ranges = data.read("", "pluralRanges");
  return {
    cardinals: locales,
    ordinals,
    rules: Object.fromEntries(
      Object.keys(rules).map((name) => {
        return [name, withoutSamples({ rules: rules[name] })?.rules ?? {}];
      }),
    ),
    ranges: ranges.locales,
    rangeRules: ranges.rules,
  };
}

function digits(data) {
  const { numberingSystems } = data.read("", "numberingSystems");
  return pick(numberingSystems, (_, system) => {
    return system.algorithmic === 0 && system.radix === 10
      ? system.desc
      : undefined;
  });
}

function zones(data) {
  const { mapTimezones, metazoneInfo, primaryZones } = data.read(
    "",
    "metaZones",
  );
  const { typeAlias } = data.read("", "timezoneTypes");
  const { Names, Regions } = data.read("", "zoneinfo64");
  const seconds = (time) => {
    return Date.parse(`${time.replace(" ", "T")}Z`) / 1000;
  };
  const aliases = Object.fromEntries(
    Object.entries(typeAlias.timezone).map(([name, zone]) => {
      return [name.replaceAll(":", "/"), zone];
    }),
  );
  // ICU's own names of three letters, "PST" for America/Los_Angeles.
  for (const name of Names) {
    if (/^[A-Z]{3}$/.test(name) && aliases[name] === undefined) {
      const { timeZone } = new Intl.DateTimeFormat("en", {
        timeZone: name,
      }).resolvedOptions();
      if (timeZone !== name && timeZone !== "UTC") {
        aliases[name] = timeZone;
      }
    }
  }
  return {
    // The name CLDR knows each zone by.
    aliases,
    regions: Object.fromEntries(
      Names.map((name, index) => {
        return [name, Regions[index]];
      }),
    ),
    primary: primaryZones,
    // The families of zones that share their names, "America_Eastern", with
    // the seconds since 1970 a zone was in each from and until.
    families: pick(metazoneInfo, (_, periods) => {
      return periods.map(([family, from, until]) => {
        return from === undefined
          ? [family]
          : [family, seconds(from), seconds(until)];
      });
    }),
    members: mapTimezones,
  };
}

function canonicalNames(data) {
  const { alias } = data.read("", "metadata");
  const replacements = (table) => {
    return pick(table, (_, { replacement }) => {
      return replacement;
    });
  };
  const { typeMap, typeAlias, bcpTypeAlias } = data.read("", "keyTypeData");
  const renamed = {};
  for (const [key, types] of Object.entries({
    ca: typeMap.calendar,
    co: typeMap.collation,
    kf: typeMap.colcasefirst,
    ks: typeMap.colstrength,
    ka: typeMap.colalternate,
  })) {
    renamed[key] = pick(types, (_, short) => {
      return short === "" ? undefined : short;
    });
  }
  Object.assign((renamed.ca ??= {}), bcpTypeAlias.ca);
  Object.assign((renamed.ks ??= {}), typeAlias.colstrength);
  return {
    languages: replacements(alias.language),
    scripts: replacements(alias.script),
    subdivisions: replacements(alias.subdivision),
    territories: replacements(alias.territory),
    variants: replacements(alias.variant),
    types: renamed,
  };
}

function shared(data) {
  const supplemental = data.read("", "supplementalData");
  const { rules, ...dayPeriods } = data.read("", "dayPeriods");
  const { CurrencyMeta } = data.read("curr", "supplementalData");
  return {
    versions: {
      node: process.versions.node,
      icu: process.versions.icu,
      cldr: process.versions.cldr,
    },
    ...families(data),
    supported: supported(data),
    canonical: canonicalNames(data),
    hours: pick(supplemental.timeData, (_, { allowed, preferred }) => {
      return [preferred, ...[allowed].flat()].join(" ");
    }),
    weeks: pick(supplemental.weekData, (_, week) => {
      return week.slice(0, 5);
    }),
    weekStarts: supplemental["weekData%variant"],
    calendars: supplemental.calendarPreferenceData,
    eras: pick(supplemental.calendarData, (_, { eras }) => {
      return eras;
    }),
    months: { ...lunarMonths(), persianExceptions: persianExceptions() },
    territories: supplemental.territoryContainment,
    currencyDigits: pick(CurrencyMeta, (_, [fraction]) => {
      return fraction;
    }),
    digits: digits(data),
    plurals: plurals(data),
    dayPeriods: { rules, ...dayPeriods },
    zones: zones(data),
    collations: collations(data),
    rightToLeft: rightToLeft(data),
    values: Object.fromEntries(
      [
        "calendar",
        "collation",
        "currency",
        "numberingSystem",
        "timeZone",
        "unit",
      ].map((key) => {
        return [key, Intl.supportedValuesOf(key).join(" ")];
      }),
    ),
  };
}

// The orders each language can be sorted in besides its usual one ("phonebk"), where they are not
// those of all languages.
function collations(data) {
  const names = Intl.supportedValuesOf("collation");
  const of = (tag) => {
    return names
      .filter((name) => {
        const collator = new Intl.Collator(`${tag}-u-co-${name}`);
        return collator.resolvedOptions().collation === name;
      })
      .join(" ");
  };
  const root = of("en");
  const languages = data
    .names("coll")
    .filter((name) => {
      return (
        /^[a-z]{2,3}$/.test(name) &&
        Intl.Collator.supportedLocalesOf(name).length > 0
      );
    })
    .map((name) => {
      return [name, of(name)];
    })
    .filter(([, orders]) => {
      return orders !== root;
    });
  return Object.fromEntries([["root", root], ...languages]);
}

// The scripts written from right to left.
function rightToLeft(data) {
  return Object.keys(data.read("lang", "en").Scripts)
    .filter((script) => {
      return (
        script.length === 4 &&
        new Intl.Locale(`und-${script}`).getTextInfo().direction === "rtl"
      );
    })
    .join(" ");
}

function write(name, text) {
  const bytes = Buffer.from(text, "utf8");
  const compressed = zlib.brotliCompressSync(bytes, {
    params: {
      [zlib.constants.BROTLI_PARAM_MODE]: zlib.constants.BROTLI_MODE_TEXT,
      [zlib.constants.BROTLI_PARAM_QUALITY]: 11,
      [zlib.constants.BROTLI_PARAM_LGWIN]: 24,
      [zlib.constants.BROTLI_PARAM_SIZE_HINT]: bytes.length,
    },
  });
  fs.writeFileSync(path.join(OUTPUT, name), compressed);
  process.stdout.write(
    `${name.padEnd(16)} ${bytes.length} bytes, ${compressed.length} compressed\n`,
  );
}

function main() {
  const data = new IcuData(process.execPath);
  fs.mkdirSync(OUTPUT, { recursive: true });
  for (const [name, topic] of Object.entries(TOPICS)) {
    write(`${name}.br`, topicText(data, topic));
  }
  write("likely.br", linesOf(Object.entries(likelySubtags(data)).sort()));
  write("shared.json.br", toJson(shared(data)));

  const { node, icu, cldr, tz, unicode } = process.versions;
  fs.writeFileSync(
    SAMPLES,
    [{ node, icu, cldr, tz, unicode }, ...samples()]
      .map((line) => {
        return `${JSON.stringify(line)}\n`;
      })
      .join(""),
  );
}

main();
