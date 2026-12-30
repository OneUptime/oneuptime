import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ValueFormatter from "../../../../Utils/ValueFormatter";
import {
  getUnitNameInLanguage,
  getValueFormatterOptionsForReader,
  isTypedUnit,
  RATE_PERIOD_NAMES,
  UNIT_NAMES,
  UNIT_PER_TEMPLATE,
  UNIT_RATE_TEMPLATE,
} from "../../../../UI/Components/Charts/Utils/UnitNames";
import {
  createTranslator,
  Translator,
} from "../../../../UI/Utils/TranslateTemplate";
import { DASHBOARD_LANGUAGES } from "../../../Helpers/TranslatedLanguages";

/*
 * A metric chart's unit badge, a metric's row and its details said the unit
 * by ValueFormatter.getReadableUnit's English name ("Milliseconds", "Bytes
 * per Second") in every language, and the chart's legend toolbar (filter
 * and sort the series, the series list, the threshold lines, the
 * investigate menus) was English in fifteen. The names are keys now, worded
 * in every Dashboard language, and a rate is one sentence of the two in the
 * reader's order ("Bytes pro Sekunde", "초당 바이트").
 */

const DASHBOARD: string = path.resolve(
  __dirname,
  "../../../../../App/FeatureSet/Dashboard",
);

const LANGUAGES: ReadonlyArray<string> = [...DASHBOARD_LANGUAGES];

// The legend toolbar's and the series list's words (Components/Metrics/MetricCharts).
const TOOLBAR_WORDS: ReadonlyArray<string> = [
  "{{count}} series",
  "Showing top {{shown}} of {{total}} series",
  "Filter series by name",
  "Filter {{count}} series",
  "Sort series by",
  "Sort: {{label}}",
  "Number of series to show",
  "How many series to fetch and plot",
  "Top {{count}}",
  "All series",
  "All series hidden",
  "Show all series",
  "Show {{count}} hidden",
  "{{visible}} of {{total}} series shown",
  "{{count}} hidden",
  "No series match “{{search}}”",
  "{{name}} — click to show",
  "{{name}} — click to hide",
  "Peak",
  "Latest",
  "ranked by peak value",
  "ranked by average value",
  "ranked by latest value",
  "Warning: {{value}}",
  "Critical: {{value}}",
  "Investigate {{name}}",
  "Investigate this series — logs, traces, and more",
  "Values at {{time}}",
  "+{{count}} more series",
];

// A metric's row on a Metrics tab (Components/Metrics/MetricRow): its hover link.
const ROW_WORDS: ReadonlyArray<string> = ["Explore"];

function readJson(file: string): unknown {
  return JSON.parse(fs.readFileSync(file, "utf8"));
}

const ENGLISH: Record<string, unknown> = readJson(
  path.join(DASHBOARD, "src/Locales/en.json"),
) as Record<string, unknown>;
const SAME_EVERYWHERE: Set<string> = new Set<string>(
  readJson(path.join(DASHBOARD, "i18n/SameAsEnglish.json")) as Array<string>,
);

function locale(language: string): Record<string, unknown> {
  return readJson(
    path.join(DASHBOARD, `src/Locales/${language}.json`),
  ) as Record<string, unknown>;
}

function keptAsWritten(language: string): Set<string> {
  return new Set<string>(
    (
      readJson(path.join(DASHBOARD, `i18n/Progress/${language}.json`)) as {
        sameAsEnglish?: Array<string>;
      }
    ).sameAsEnglish || [],
  );
}

function translatorFor(language: string): Translator {
  const words: Record<string, unknown> = locale(language);

  return createTranslator((text: string): string | undefined => {
    const value: unknown = words[text];

    return typeof value === "string" ? value : undefined;
  }, language);
}

describe("the unit names", () => {
  test("are every name ValueFormatter gives a unit, and nothing else", () => {
    expect([...UNIT_NAMES].sort()).toEqual(
      ValueFormatter.getReadableUnitNames().sort(),
    );
  });

  test("and the periods of a rate are keys of the English locale", () => {
    for (const key of [
      ...UNIT_NAMES,
      ...RATE_PERIOD_NAMES,
      UNIT_RATE_TEMPLATE,
      UNIT_PER_TEMPLATE,
    ]) {
      expect({ key, english: ENGLISH[key] }).toEqual({ key, english: key });
    }
  });

  test.each(LANGUAGES)(
    "%s words every unit, period, the rate and the toolbar, or keeps a word as written on purpose",
    (language: string) => {
      const words: Record<string, unknown> = locale(language);
      const kept: Set<string> = keptAsWritten(language);
      const english: Array<string> = [
        ...UNIT_NAMES,
        ...RATE_PERIOD_NAMES,
        UNIT_RATE_TEMPLATE,
        UNIT_PER_TEMPLATE,
        ...TOOLBAR_WORDS,
        ...ROW_WORDS,
      ].filter((key: string): boolean => {
        return (
          words[key] === ENGLISH[key] &&
          !SAME_EVERYWHERE.has(key) &&
          !kept.has(key)
        );
      });

      expect({ language, english }).toEqual({ language, english: [] });
    },
  );

  test.each(LANGUAGES)(
    "%s words the rate apart from the English, or its own units could not fill it",
    (language: string) => {
      expect(locale(language)[UNIT_RATE_TEMPLATE]).not.toBe(UNIT_RATE_TEMPLATE);
    },
  );
});

describe("getUnitNameInLanguage", () => {
  test("English reads exactly as ValueFormatter writes it", () => {
    const english: Translator = translatorFor("en");

    for (const unit of ["By", "ms", "By/s", "%", "1", "{packets}", "s"]) {
      expect({ unit, name: getUnitNameInLanguage(unit, english) }).toEqual({
        unit,
        name: ValueFormatter.getReadableUnit(unit),
      });
    }
  });

  test.each([
    ["de", "ms", "Millisekunden"],
    ["de", "By/s", "Bytes pro Sekunde"],
    ["fr", "By/s", "Octets par seconde"],
    ["es", "%", "Porcentaje"],
    ["ja", "By/s", "バイト/秒"],
    ["ko", "By/s", "초당 바이트"],
    ["zh-CN", "ms", "毫秒"],
    ["ru", "By/s", "Байты/секунда"],
    ["fa", "By/s", "بایت بر ثانیه"],
    ["it", "By/s", "Byte/secondo"],
    // Danish shortens "per" to "pr.", whose full stop ends no sentence.
    ["da", "By/s", "Byte pr. sekund"],
  ])("%s writes %s as %s", (language: string, unit: string, name: string) => {
    expect(getUnitNameInLanguage(unit, translatorFor(language))).toBe(name);
  });

  test("a fraction metric reads Percent in the language", () => {
    expect(
      getUnitNameInLanguage("1", translatorFor("de"), {
        metricName: "system.cpu.utilization",
      }),
    ).toBe("Prozent");
  });

  test("a dimensionless count has no name, and a unit's own annotation reads as written, or in the words the locale has for it", () => {
    const german: Translator = translatorFor("de");

    expect(getUnitNameInLanguage("1", german)).toBe("");
    expect(getUnitNameInLanguage("", german)).toBe("");
    // A word no locale has (Data Observability made "Reconciliations" one).
    expect(locale("de")["Sprockets"]).toBeUndefined();
    expect(getUnitNameInLanguage("{sprockets}", german)).toBe("Sprockets");
    // "Tasks" is a word the Dashboard says in German.
    expect(getUnitNameInLanguage("{tasks}", german)).toBe(
      String(locale("de")["Tasks"]),
    );
  });

  test("a language that has not worded the rate says the English one whole", () => {
    const bare: Translator = createTranslator((text: string) => {
      return text === "Bytes" ? "Octets" : undefined;
    }, "fr");

    expect(getUnitNameInLanguage("By/s", bare)).toBe("Bytes per Second");
  });

  /*
   * A rate of a dimensionless count ("1/s") has no numerator to name
   * (#7518): "per Second" in English, where it read " per Second", and
   * the reader's own words for it.
   */
  test.each([
    ["en", "1/s", "per Second"],
    ["de", "1/s", "pro Sekunde"],
    ["de", "1/min", "pro Minute"],
    ["fr", "1/s", "par seconde"],
    ["ko", "1/s", "초당"],
    ["fa", "1/s", "بر ثانیه"],
    ["ar", "1/s", "لكل ثانية"],
  ])("%s names %s %s", (language: string, unit: string, name: string) => {
    expect(getUnitNameInLanguage(unit, translatorFor(language))).toBe(name);
  });

  test("a language that has not worded a rate with no numerator says the English", () => {
    const bare: Translator = createTranslator((text: string) => {
      return text === "Second" ? "Seconde" : undefined;
    }, "fr");

    expect(getUnitNameInLanguage("1/s", bare)).toBe("per Second");
  });
});

/*
 * A unit someone typed on a dashboard's widget (#22102). "Open" on a gauge
 * of tickets was looked up like any label: German has "Öffnen" for it, what
 * a button says, and the gauge counted "12 Öffnen".
 */
describe("a unit a person typed", () => {
  const german: Translator = translatorFor("de");
  const typedName: (unit: string) => string = (unit: string): string => {
    return getUnitNameInLanguage(unit, german, { isTyped: true });
  };

  test("is not the metric's own, which picking the metric fills in", () => {
    expect(isTypedUnit("Open", "1")).toBe(true);
    expect(isTypedUnit("Open", undefined)).toBe(true);
    expect(isTypedUnit("requests", "requests")).toBe(false);
    expect(isTypedUnit("", "requests")).toBe(false);
    expect(isTypedUnit(undefined, "requests")).toBe(false);
  });

  test("reads as typed, though the locale has words for it", () => {
    for (const word of ["Open", "Users", "Requests", "errors"]) {
      expect(locale("de")[word]).not.toBe(word);
      expect(getUnitNameInLanguage(word, german)).toBe(locale("de")[word]);
      expect(typedName(word)).toBe(word);
    }

    expect(typedName("{Open}")).toBe("Open");
  });

  test("a unit of measure is said in the reader's words, typed or not", () => {
    for (const unit of ["ms", "hours", "By", "%", "By/s", "1/s", "Hz"]) {
      expect(typedName(unit)).toBe(getUnitNameInLanguage(unit, german));
    }

    expect(typedName("hours")).toBe("Stunden");
  });

  test("a rate keeps the word that was typed and says its period in the reader's words", () => {
    expect(typedName("Requests/s")).toBe("Requests pro Sekunde");
    expect(typedName("Requests/shift")).toBe("Requests pro shift");
  });

  test("is what a value is written with", () => {
    expect(
      ValueFormatter.formatValue(
        12,
        "Open",
        getValueFormatterOptionsForReader(german, "", true),
      ),
    ).toBe("12\u00A0Open");
  });
});

/*
 * What a Gauge or a Value widget hands the formatter for its reader
 * (#7518): their language, and their words for a unit the formatter names.
 */
describe("getValueFormatterOptionsForReader", () => {
  test("in English, every value reads exactly as the formatter writes it", () => {
    const options: ReturnType<typeof getValueFormatterOptionsForReader> =
      getValueFormatterOptionsForReader(translatorFor("en"), "");

    for (const [value, unit] of [
      [21.5, "Cel"],
      [12.5, "1/s"],
      [12.5, "{request}/s"],
      [5, "requests/s"],
      [3600, "s"],
      [1234, "1"],
      [1.96e6, "By/s"],
    ] as Array<[number, string]>) {
      expect(ValueFormatter.formatValue(value, unit, options)).toBe(
        ValueFormatter.formatValue(value, unit),
      );
    }
  });

  test("in German and Persian, a unit's symbol beside its value, a name with none in the reader's words, a rate with its slash", () => {
    const german: ReturnType<typeof getValueFormatterOptionsForReader> =
      getValueFormatterOptionsForReader(translatorFor("de"));
    const persian: ReturnType<typeof getValueFormatterOptionsForReader> =
      getValueFormatterOptionsForReader(translatorFor("fa"));

    // A symbol reads alike in every language, never an English word (#8284).
    expect(ValueFormatter.formatValue(21.5, "Hz", german)).toBe("21,5\u00A0Hz");
    expect(ValueFormatter.formatValue(21.5, "Hz", persian)).toBe(
      "۲۱٫۵\u00A0Hz",
    );
    expect(ValueFormatter.formatValue(230, "V", persian)).toBe("۲۳۰\u00A0V");
    expect(ValueFormatter.formatValue(23.5, "Cel", german)).toBe(
      "23,5\u00A0°C",
    );
    // A unit with no symbol is named in the reader's words.
    expect(ValueFormatter.formatValue(300, "K", german)).toBe(
      `300\u00A0${String(locale("de")["Kelvin"])}`,
    );
    expect(ValueFormatter.formatValue(300, "K", persian)).toBe(
      "۳۰۰\u00A0کلوین",
    );
    expect(ValueFormatter.formatValue(3600, "s", german)).toBe("1\u00A0Stunde");
    // A rate keeps the slash a chart writes it with (#8049).
    expect(ValueFormatter.formatValue(12.5, "1/s", german)).toBe("12,5/s");
    expect(ValueFormatter.formatValue(12.5, "{request}/s", german)).toBe(
      "12,5\u00A0request/s",
    );
  });

  test("it carries the metric's name, for the formatter's name-based rules", () => {
    const options: ReturnType<typeof getValueFormatterOptionsForReader> =
      getValueFormatterOptionsForReader(
        translatorFor("de"),
        "system.cpu.utilization",
      );

    expect(options.metricName).toBe("system.cpu.utilization");
    expect(options.language).toBe("de");
    expect(ValueFormatter.formatValue(0.25, "1", options)).toBe(
      `25,00${String.fromCharCode(0xa0)}%`,
    );
    expect(
      getValueFormatterOptionsForReader(translatorFor("de")).metricName,
    ).toBeUndefined();
  });
});
