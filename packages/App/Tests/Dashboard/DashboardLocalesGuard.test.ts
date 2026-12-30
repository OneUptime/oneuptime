// UX rule: Docs/ux/README.md#in-every-language
import {
  listSourceFiles,
  SOURCE_ROOTS,
  SourceRoot,
  toRepositoryPath,
} from "../../FeatureSet/Dashboard/scripts/i18n/ExtractStrings";
import {
  ENGLISH,
  getLocalePath,
  getPluralBases,
  getPluralCategories,
  getValueAt,
  LocaleTree,
  parseLocaleText,
  PLURAL_ONE_SUFFIX,
  REPOSITORY_ROOT,
  TRACKING_DIRECTORY,
  TRANSLATED_LOCALES,
} from "../../FeatureSet/Dashboard/scripts/i18n/LocaleFiles";
import {
  getBaselineRegression,
  getEnglishProblems,
  getLocaleStatus,
  getProgressPath,
  LocaleProblem,
  LocaleProblemKind,
  LocaleProgress,
  LocaleStatus,
  readGlobalSameAsEnglish,
  readLocaleProgress,
  serializeLocaleProgress,
} from "../../FeatureSet/Dashboard/scripts/i18n/LocaleStatus";
import {
  DEFAULT_DASHBOARD_LANGUAGE,
  SUPPORTED_DASHBOARD_LANGUAGE_CODES,
} from "Common/Types/Dashboard/DashboardLanguage";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The Dashboard's translations can only move forward.
 *
 * en.json is the source of truth: every key there is the English text a page
 * shows (or a nested key a component reads), and every other locale must
 * have each of those keys - untranslated ones hold the English as a
 * placeholder - keep each {{placeholder}} of the English, and list its keys
 * in en.json's order, so one feature's keys land at the same spot in all
 * seventeen files.
 *
 * Each locale's i18n/Progress/<code>.json records how many of its keys were
 * untranslated when its baseline was taken, and there may be no more: a
 * translation turned back into English, deleted or overwritten fails here, and
 * so does a new sentence left in English. Translators lower the baseline with
 * npm run i18n:baseline.
 *
 * npm run i18n:check reports the same, with the keys to fix; npm run
 * i18n:extract repairs order, missing keys and merge conflicts. See
 * App/FeatureSet/Dashboard/src/Locales/README.md.
 */

const readText: (code: string) => string = (code: string): string => {
  return fs.readFileSync(getLocalePath(code), "utf8");
};

const englishText: string = readText(ENGLISH);
const english: LocaleTree = parseLocaleText(englishText);
const globalSameAsEnglish: Array<string> = readGlobalSameAsEnglish();

interface LocaleCheck {
  code: string;
  status: LocaleStatus;
  progress: LocaleProgress | undefined;
}

const checks: Array<LocaleCheck> = TRANSLATED_LOCALES.map(
  (code: string): LocaleCheck => {
    const text: string = readText(code);
    const progress: LocaleProgress | undefined = readLocaleProgress(code);

    return {
      code: code,
      progress: progress,
      status: getLocaleStatus({
        code: code,
        english: english,
        locale: parseLocaleText(text),
        localeText: text,
        globalSameAsEnglish: globalSameAsEnglish,
        localeSameAsEnglish: progress?.sameAsEnglish,
      }),
    };
  },
);

const problemKeys: (
  problems: ReadonlyArray<LocaleProblem>,
  kind: LocaleProblemKind,
) => Array<string> = (
  problems: ReadonlyArray<LocaleProblem>,
  kind: LocaleProblemKind,
): Array<string> => {
  return problems
    .filter((problem: LocaleProblem): boolean => {
      return problem.kind === kind;
    })
    .map((problem: LocaleProblem): string => {
      return problem.detail
        ? `${problem.key} (${problem.detail})`
        : problem.key;
    });
};

const checkFor: (code: string) => LocaleCheck = (code: string): LocaleCheck => {
  return checks.find((check: LocaleCheck): boolean => {
    return check.code === code;
  }) as LocaleCheck;
};

describe("Dashboard locales", () => {
  test("cover every Dashboard language", () => {
    expect([DEFAULT_DASHBOARD_LANGUAGE, ...TRANSLATED_LOCALES].sort()).toEqual(
      [...SUPPORTED_DASHBOARD_LANGUAGE_CODES].sort(),
    );

    for (const code of SUPPORTED_DASHBOARD_LANGUAGE_CODES) {
      expect([code, fs.existsSync(getLocalePath(code))]).toEqual([code, true]);
    }
  });

  test("en.json maps every flat key to itself, has nothing empty and is canonical", () => {
    expect(
      getEnglishProblems(english, englishText).map(
        (problem: LocaleProblem): string => {
          return `${problem.kind} ${problem.key}`;
        },
      ),
    ).toEqual([]);
  });

  test.each(TRANSLATED_LOCALES)(
    "%s has every key en.json has",
    (code: string) => {
      expect(problemKeys(checkFor(code).status.problems, "missing")).toEqual(
        [],
      );
      expect(
        problemKeys(checkFor(code).status.problems, "not-a-string"),
      ).toEqual([]);
    },
  );

  test.each(TRANSLATED_LOCALES)(
    "%s has no key en.json lacks, beyond its own plural forms",
    (code: string) => {
      expect(problemKeys(checkFor(code).status.problems, "extra")).toEqual([]);
    },
  );

  test.each(TRANSLATED_LOCALES)(
    "%s keeps every {{placeholder}} of the English",
    (code: string) => {
      expect(
        problemKeys(checkFor(code).status.problems, "placeholders"),
      ).toEqual([]);
    },
  );

  test.each(TRANSLATED_LOCALES)(
    "%s has no empty translation",
    (code: string) => {
      expect(problemKeys(checkFor(code).status.problems, "empty")).toEqual([]);
    },
  );

  test.each(TRANSLATED_LOCALES)(
    "%s lists its keys in en.json's order, formatted like en.json",
    (code: string) => {
      expect(
        problemKeys(checkFor(code).status.problems, "not-canonical"),
      ).toEqual([]);
    },
  );

  test.each(TRANSLATED_LOCALES)(
    "%s has a recorded baseline",
    (code: string) => {
      const progress: LocaleProgress | undefined = checkFor(code).progress;

      expect(progress?.baseline).toBeDefined();
      /*
       * As the tool writes it, and with nothing that changes with every
       * sentence: two branches that each add one would conflict (#22185).
       */
      expect(fs.readFileSync(getProgressPath(code), "utf8")).toBe(
        serializeLocaleProgress(progress!),
      );
    },
  );

  /*
   * The ratchet. When this fails, a translation was lost, or a new sentence
   * has none in this language yet: translate it (npm run i18n:apply) rather
   * than raise the baseline.
   */
  test.each(TRANSLATED_LOCALES)(
    "%s has no more untranslated than its baseline",
    (code: string) => {
      const check: LocaleCheck = checkFor(code);

      expect({
        locale: code,
        moreUntranslated: Math.max(
          0,
          getBaselineRegression(check.status, check.progress!.baseline!),
        ),
      }).toEqual({ locale: code, moreUntranslated: 0 });
    },
  );
});

/*
 * A nested key read with t("eventItem.view") has to be in en.json: i18next
 * answers a nested key it cannot find with the key itself, so the reader sees
 * "eventItem.view". npm run i18n:extract reports such a key ("Undefined
 * nested key"); this keeps one from reaching master, as EventItem's did.
 *
 * It reads the files the extractor reads for the Dashboard's UI, but by text
 * rather than by syntax tree, which takes seconds instead of most of a
 * minute: a t( call whose first argument is a dotted path literal. Comments
 * are left out first: a comment that shows a call (Page.tsx's "the Admin
 * Dashboard's t("pages.settings.title")") reads no key, and the guard went
 * red on four such comments in Page, ModelPage and SideMenuSection.
 */
const NESTED_KEY_CALL: RegExp =
  /\bt\(\s*(["'`])([A-Za-z][A-Za-z0-9_]*(?:\.[A-Za-z0-9_]+)+)\1/g;

// A block comment, and a line comment that starts a line or follows a space.
const BLOCK_COMMENT: RegExp = /\/\*[\s\S]*?\*\//g;
const LINE_COMMENT: RegExp = /(^|\s)\/\/.*$/gm;

/*
 * The nested keys a source's t( calls read, in order, comments aside. A line
 * comment's "//" must start the line or follow a space, so an address in a
 * string ("https://...") is not taken for one.
 */
function nestedKeysReadIn(source: string): Array<string> {
  const code: string = source
    .replace(BLOCK_COMMENT, (comment: string): string => {
      // Keep the line breaks, so nothing after the comment moves line.
      return comment.replace(/[^\n]/g, " ");
    })
    .replace(LINE_COMMENT, "$1");

  return Array.from(code.matchAll(NESTED_KEY_CALL)).map(
    (match: RegExpMatchArray): string => {
      return match[2] as string;
    },
  );
}

describe("reading a source's nested keys", () => {
  test("reads each t( call's dotted key, with any quote", () => {
    expect(
      nestedKeysReadIn(
        [
          'const a: string = t("eventItem.view");',
          "const b: string = t('navbar.items.formsTitle');",
          "const c: string = t(`pages.settings.title`, { count: 2 });",
          'const d: string = t(\n  "eventItem.affectedResources",\n);',
        ].join("\n"),
      ),
    ).toEqual([
      "eventItem.view",
      "navbar.items.formsTitle",
      "pages.settings.title",
      "eventItem.affectedResources",
    ]);
  });

  test("leaves out a flat key and a key that is not a literal", () => {
    expect(
      nestedKeysReadIn(
        [
          't("Save changes");',
          "t(key);",
          "t(`pages.${name}.title`);",
          'format("eventItem.view");',
        ].join("\n"),
      ),
    ).toEqual([]);
  });

  test("leaves out a call a block comment or a line comment shows", () => {
    expect(
      nestedKeysReadIn(
        [
          "/*",
          " * text (the Admin Dashboard's t(\"pages.settings.title\"), a status page's",
          ' * t("incidents.title")), a sentence the page built around a value',
          " */",
          '/** t("sideMenu.basic"): drawn as given */',
          '// t("pages.users.title") is drawn as given',
          'const a: string = t("eventItem.view"); // not t("eventItem.hidden")',
          '  // t("eventItem.indented")',
        ].join("\n"),
      ),
    ).toEqual(["eventItem.view"]);
  });

  test("reads a call after an address in a string, and after a comment", () => {
    expect(
      nestedKeysReadIn(
        [
          'const url: string = "https://oneuptime.com/docs"; const a: string = t("eventItem.view");',
          '/* a comment */ const b: string = t("eventItem.affectedResources");',
          "// a comment",
          'const c: string = t("navbar.items.formsTitle");',
        ].join("\n"),
      ),
    ).toEqual([
      "eventItem.view",
      "eventItem.affectedResources",
      "navbar.items.formsTitle",
    ]);
  });
});

describe("the nested keys the Dashboard's code reads", () => {
  interface NestedKeyRead {
    file: string;
    key: string;
  }

  const reads: Array<NestedKeyRead> = SOURCE_ROOTS.filter(
    (root: SourceRoot): boolean => {
      return root.kind === "ui";
    },
  ).flatMap((root: SourceRoot): Array<NestedKeyRead> => {
    return listSourceFiles(path.join(REPOSITORY_ROOT, root.directory)).flatMap(
      (file: string): Array<NestedKeyRead> => {
        return nestedKeysReadIn(fs.readFileSync(file, "utf8")).map(
          (key: string): NestedKeyRead => {
            return { file: toRepositoryPath(file), key: key };
          },
        );
      },
    );
  });

  test("the scan finds the nested keys components read", () => {
    const keys: Set<string> = new Set<string>(
      reads.map((read: NestedKeyRead): string => {
        return read.key;
      }),
    );

    expect(keys.size).toBeGreaterThan(100);
    expect(Array.from(keys)).toEqual(
      expect.arrayContaining([
        "navbar.items.formsTitle",
        "eventItem.affectedResources",
        "eventItem.view",
      ]),
    );
  });

  test("every one is a string in en.json", () => {
    expect(
      reads
        .filter((read: NestedKeyRead): boolean => {
          return typeof getValueAt(english, read.key.split(".")) !== "string";
        })
        .map((read: NestedKeyRead): string => {
          return `${read.file}: ${read.key}`;
        }),
    ).toEqual([]);
  });
});

describe("the same-as-English lists", () => {
  const englishValues: Set<string> = new Set<string>();

  const collect: (node: LocaleTree) => void = (node: LocaleTree): void => {
    for (const value of Object.values(node)) {
      if (typeof value === "string") {
        englishValues.add(value);
      } else {
        collect(value);
      }
    }
  };

  collect(english);

  const isSortedAndUnique: (values: ReadonlyArray<string>) => boolean = (
    values: ReadonlyArray<string>,
  ): boolean => {
    return values.every((value: string, index: number): boolean => {
      return index === 0 || (values[index - 1] as string) < value;
    });
  };

  test("the global list holds English en.json has, sorted and without repeats", () => {
    expect(
      fs.existsSync(path.join(TRACKING_DIRECTORY, "SameAsEnglish.json")),
    ).toBe(true);
    expect(globalSameAsEnglish.length).toBeGreaterThan(0);
    expect(isSortedAndUnique(globalSameAsEnglish)).toBe(true);
    expect(
      globalSameAsEnglish.filter((value: string): boolean => {
        return !englishValues.has(value);
      }),
    ).toEqual([]);
  });

  test.each(TRANSLATED_LOCALES)(
    "%s's list holds English en.json has, sorted and without repeats",
    (code: string) => {
      const list: Array<string> = checkFor(code).progress?.sameAsEnglish || [];

      expect(isSortedAndUnique(list)).toBe(true);
      expect(
        list.filter((value: string): boolean => {
          return !englishValues.has(value);
        }),
      ).toEqual([]);
    },
  );
});

/*
 * A plural's one form is worded wherever its general form is. A language
 * that words "{{reporting}} of {{count}} services" and leaves its one form
 * English writes "1 of 1 service" in English beside its own words; French
 * at 0 and Russian at 21 - counts they read the one form at - fell back to
 * English's plural besides (#7789).
 *
 * A form is worded when it differs from the English, has no letters of its
 * own, or is on the language's same-as-English lists - English's text kept
 * on purpose, which the bundle marks as the language's own (Common/UI/
 * esbuild-locales.js). A one form that reads as the language's general form
 * is worded too: the language words the sentence alike for every count.
 */
describe("a plural's one form", () => {
  const pluralBases: Array<string> = getPluralBases(english);
  const LETTER: RegExp = /\p{L}/u;

  const hasNoLetters: (text: string) => boolean = (text: string): boolean => {
    return !LETTER.test(text.replace(/\{\{[^{}]*\}\}/g, ""));
  };

  const readsOneForm: Array<string> = TRANSLATED_LOCALES.filter(
    (code: string): boolean => {
      return getPluralCategories(code).includes("one");
    },
  );

  test("the plurals and the languages that read one forms are there", () => {
    expect(pluralBases.length).toBeGreaterThan(1000);
    expect(readsOneForm).toEqual(
      expect.arrayContaining(["de", "fr", "pt", "ru", "hi", "fa", "ar"]),
    );
    expect(readsOneForm).not.toContain("ja");
  });

  test.each(readsOneForm)(
    "%s words its one form wherever it words the general form",
    (code: string) => {
      const locale: LocaleTree = parseLocaleText(readText(code));
      const kept: Set<string> = new Set<string>([
        ...globalSameAsEnglish,
        ...(checkFor(code).progress?.sameAsEnglish || []),
      ]);

      const isWorded: (value: unknown, englishText: string) => boolean = (
        value: unknown,
        englishText: string,
      ): boolean => {
        return (
          typeof value === "string" &&
          (value !== englishText ||
            hasNoLetters(englishText) ||
            kept.has(englishText))
        );
      };

      const leftInEnglish: Array<string> = pluralBases
        .map((base: string): string => {
          return `${base}${PLURAL_ONE_SUFFIX}`;
        })
        .filter((oneKey: string): boolean => {
          const base: string = oneKey.slice(0, -PLURAL_ONE_SUFFIX.length);
          const general: unknown = locale[base];
          const one: unknown = locale[oneKey];

          if (!isWorded(general, english[base] as string)) {
            return false;
          }

          return !isWorded(one, english[oneKey] as string) && one !== general;
        });

      expect({ locale: code, leftInEnglish: leftInEnglish }).toEqual({
        locale: code,
        leftInEnglish: [],
      });
    },
  );
});
