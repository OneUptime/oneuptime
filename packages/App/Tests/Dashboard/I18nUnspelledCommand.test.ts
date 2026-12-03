import {
  CheckResult,
  getCheckResult,
  I18nContext,
  main,
  runUnspelled,
  UnspelledSummary,
} from "../../FeatureSet/Dashboard/scripts/i18n/I18n";
import {
  LocaleTree,
  serializeLocale,
} from "../../FeatureSet/Dashboard/scripts/i18n/LocaleFiles";
import {
  readLocaleProgress,
  serializeLocaleProgress,
} from "../../FeatureSet/Dashboard/scripts/i18n/LocaleStatus";
import {
  getEnglishSentences,
  listCodeFiles,
  NOT_SPELLED_WHOLE_FILE,
  withoutSentences,
} from "../../FeatureSet/Dashboard/scripts/i18n/UnspelledSentences";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";

/*
 * npm run i18n:unspelled (#12562), end to end, against a throwaway
 * repository: a Dashboard page, a server and a probe that hand pages
 * sentences, tests, en.json and two locales with their baselines.
 *
 * A sentence no code spells whole loads with every language's core, before
 * the first render (Common/UI/esbuild-locale-areas.js), and nothing used to
 * take out of the locales one the code stopped using.
 */

let repository: string = "";
let output: Array<string> = [];

const context: () => I18nContext = (): I18nContext => {
  return {
    repositoryRoot: repository,
    localesDirectory: path.join(repository, "Locales"),
    trackingDirectory: path.join(repository, "i18n"),
    sourceRoots: [{ directory: "packages/Dashboard/src", kind: "ui" }],
    codeDirectories: ["packages", "ee"],
    locales: ["de", "ru"],
    readStage: (): undefined => {
      return undefined;
    },
    write: (text: string): void => {
      output.push(text);
    },
  };
};

const write: (relativePath: string, content: string) => void = (
  relativePath: string,
  content: string,
): void => {
  const filePath: string = path.join(repository, relativePath);

  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, content);
};

const readJson: (relativePath: string) => unknown = (
  relativePath: string,
): unknown => {
  return JSON.parse(
    fs.readFileSync(path.join(repository, relativePath), "utf8"),
  );
};

const english: LocaleTree = {
  // The page's JSX: the extractor finds it.
  "No monitors yet.": "No monitors yet.",
  // A server's literal: it can reach any page as data.
  "Monitor is online.": "Monitor is online.",
  // A probe's literal.
  "Probe could not reach the host.": "Probe could not reach the host.",
  // Reworded on the page: no code spells it.
  "Every monitor of the project, old wording.":
    "Every monitor of the project, old wording.",
  // A plural no code spells, its "_one" form with it.
  "{{count}} old monitors": "{{count}} old monitors",
  "{{count}} old monitors_one": "{{count}} old monitor",
  // Only a test spells it.
  "Old wording a test says is gone.": "Old wording a test says is gone.",
  // Only an E2E fixture spells it.
  "Drawn by a browser fixture.": "Drawn by a browser fixture.",
  // Put together while the page runs, and listed.
  "No teams yet.": "No teams yet.",
  // Listed, though the page spells it now.
  "Listed but spelled.": "Listed but spelled.",
  // Spelled only in a folder no code a reader sees is in.
  "Only in node_modules.": "Only in node_modules.",
  navbar: { items: { formsTitle: "Forms" } },
};

const translated: (code: string) => LocaleTree = (code: string): LocaleTree => {
  const tree: LocaleTree = {};

  for (const key of Object.keys(english)) {
    const value: LocaleTree[string] = english[key] as LocaleTree[string];

    tree[key] =
      typeof value === "string"
        ? key === "Only in node_modules."
          ? value
          : `${code}: ${value}`
        : { items: { formsTitle: `${code}: Forms` } };
  }

  return tree;
};

beforeEach(() => {
  repository = fs.mkdtempSync(path.join(os.tmpdir(), "i18n-unspelled-"));
  output = [];

  write(
    "packages/Dashboard/src/Pages/Monitors.tsx",
    `export default () => {
      const shown = "Listed but spelled.";
      return <p>No monitors yet.</p>;
    };\n`,
  );
  write(
    "packages/Server/Services/Monitor.ts",
    'export const ONLINE: string = "Monitor is online.";\n',
  );
  write(
    "packages/Probe/Utils/Reach.ts",
    'export const UNREACHABLE: string = "Probe could not reach the host.";\n',
  );
  write(
    "packages/Dashboard/Tests/Wording.test.ts",
    'expect(page).not.toContain("Old wording a test says is gone.");\n',
  );
  write(
    "packages/E2E/Monitors/Fixture.js",
    'module.exports = { title: "Drawn by a browser fixture." };\n',
  );
  write(
    "packages/Dashboard/node_modules/some-package/index.ts",
    'export const x = "Only in node_modules.";\n',
  );
  write(
    "packages/Dashboard/public/dist/Index.js",
    'var e="Every monitor of the project, old wording.";\n',
  );
  // A mock stands in for code in tests: what it spells keeps nothing alive.
  write(
    "packages/Server/__mocks__/Monitor.ts",
    'export const OLD: string = "{{count}} old monitors";\n',
  );
  write(
    "packages/Server/Types/Monitor.d.ts",
    'declare const old: "{{count}} old monitors";\n',
  );
  write("Locales/en.json", serializeLocale(english));
  write("Locales/de.json", serializeLocale(translated("de")));
  write("Locales/ru.json", serializeLocale(translated("ru")));

  for (const code of ["de", "ru"]) {
    write(
      `i18n/Progress/${code}.json`,
      serializeLocaleProgress({
        baseline: { keys: 12, untranslated: 1 },
        // German's names a plural's one form no code spells, and a sentence that stays.
        sameAsEnglish:
          code === "de" ? ["{{count}} old monitor", "No monitors yet."] : [],
      }),
    );
  }

  write(
    "i18n/SameAsEnglish.json",
    `${JSON.stringify(["Drawn by a browser fixture.", "Forms"], null, 2)}\n`,
  );

  write(
    `i18n/${NOT_SPELLED_WHOLE_FILE}`,
    `${JSON.stringify(["Listed but spelled.", "No teams yet."], null, 2)}\n`,
  );
});

afterEach(() => {
  fs.rmSync(repository, { recursive: true, force: true });
});

describe("the sentences no code spells whole (#12562)", () => {
  test("are those neither the extractor finds nor any code's literal spells, tests and folders no reader's code is in aside", () => {
    const summary: UnspelledSummary = runUnspelled(context());

    expect(
      summary.report.unspelled.map(
        (entry: UnspelledSummary["report"]["unspelled"][number]) => {
          return [entry.sentence, entry.isListed, entry.spelledByTest];
        },
      ),
    ).toEqual([
      ["Every monitor of the project, old wording.", false, undefined],
      ["{{count}} old monitors", false, "packages/Server/__mocks__/Monitor.ts"],
      [
        "Old wording a test says is gone.",
        false,
        "packages/Dashboard/Tests/Wording.test.ts",
      ],
      [
        "Drawn by a browser fixture.",
        false,
        "packages/E2E/Monitors/Fixture.js",
      ],
      ["No teams yet.", true, undefined],
      ["Only in node_modules.", false, undefined],
    ]);
    expect(summary.report.sentences).toBe(10);
    expect(summary.report.staleListed).toEqual(["Listed but spelled."]);
    // A report, not a change: it fails while a sentence is neither spelled nor kept.
    expect(summary.exitCode).toBe(1);
    expect(summary.removed).toEqual([]);
    expect(readJson("Locales/en.json")).toEqual(english);

    const printed: string = output.join("");

    expect(printed).toContain(
      "6 of en.json's 10 sentences no code spells whole",
    );
    expect(printed).toContain("keeps 1 of them on purpose");
    expect(printed).toContain(
      '"Old wording a test says is gone.": only a test spells it (packages/Dashboard/Tests/Wording.test.ts)',
    );
    expect(printed).toContain(
      '"Every monitor of the project, old wording.": no code spells it',
    );
    expect(printed).toContain(
      `"Listed but spelled.": kept in i18n/${NOT_SPELLED_WHOLE_FILE}, but code spells it now`,
    );
    expect(printed).toContain("npm run i18n:unspelled -- --remove");
  });

  test("--remove takes each one no list keeps out of en.json and every locale, its plural's forms with it, and the list's stale entries off it", () => {
    const summary: UnspelledSummary = runUnspelled(context(), {
      remove: true,
    });

    expect(summary.exitCode).toBe(0);
    expect(summary.removed).toEqual([
      "Every monitor of the project, old wording.",
      "{{count}} old monitors",
      "Old wording a test says is gone.",
      "Drawn by a browser fixture.",
      "Only in node_modules.",
    ]);
    expect(summary.delisted).toEqual(["Listed but spelled."]);

    const kept: Array<string> = [
      "No monitors yet.",
      "Monitor is online.",
      "Probe could not reach the host.",
      "No teams yet.",
      "Listed but spelled.",
      "navbar",
    ];

    expect(Object.keys(readJson("Locales/en.json") as LocaleTree)).toEqual(
      kept,
    );

    for (const code of ["de", "ru"]) {
      const locale: LocaleTree = readJson(`Locales/${code}.json`) as LocaleTree;

      expect(Object.keys(locale)).toEqual(kept);
      // Each kept translation as it was.
      expect(locale["No teams yet."]).toBe(`${code}: No teams yet.`);
      expect(locale["navbar"]).toEqual({
        items: { formsTitle: `${code}: Forms` },
      });
    }

    expect(readJson(`i18n/${NOT_SPELLED_WHOLE_FILE}`)).toEqual([
      "No teams yet.",
    ]);

    /*
     * A same-as-English list names only English en.json has
     * (DashboardLocalesGuard): what went goes off them, and the rest stays.
     */
    expect(readJson("i18n/SameAsEnglish.json")).toEqual(["Forms"]);
    expect(
      readLocaleProgress("de", path.join(repository, "i18n", "Progress"))!
        .sameAsEnglish,
    ).toEqual(["No monitors yet."]);
    expect(
      readLocaleProgress("ru", path.join(repository, "i18n", "Progress"))!
        .sameAsEnglish,
    ).toEqual([]);

    // Run again, it finds nothing.
    output = [];
    expect(runUnspelled(context()).exitCode).toBe(0);
    expect(output.join("")).toContain(
      "1 of en.json's 5 sentences no code spells whole",
    );
  });

  test("--remove moves each locale's baseline by just what the sentences took, so i18n:check reads no translation as lost", () => {
    const before: CheckResult = getCheckResult(context());

    runUnspelled(context(), { remove: true });

    const after: CheckResult = getCheckResult(context());

    for (const code of ["de", "ru"]) {
      const was: CheckResult["locales"][number] = before.locales.find(
        (locale: CheckResult["locales"][number]) => {
          return locale.status.locale === code;
        },
      )!;
      const is: CheckResult["locales"][number] = after.locales.find(
        (locale: CheckResult["locales"][number]) => {
          return locale.status.locale === code;
        },
      )!;

      // Six sentences went, one of them a plural with its "_one" form.
      expect(was.status.keys - is.status.keys).toBe(6);
      // "Only in node_modules." was untranslated, and went.
      expect(
        was.status.untranslated.length - is.status.untranslated.length,
      ).toBe(1);
      expect(is.baselineRegression).toBe(was.baselineRegression);
      expect(
        readLocaleProgress(code, path.join(repository, "i18n", "Progress"))!
          .baseline,
      ).toEqual({
        keys: 6,
        untranslated: 0,
      });
      expect(is.status.problems).toEqual([]);
    }
  });

  test("npm run i18n:unspelled runs it, and passes --remove and --list on", () => {
    expect(main(["unspelled"], context())).toBe(1);
    expect(main(["unspelled", "--remove"], context())).toBe(0);
    expect(main(["unspelled", "--list"], context())).toBe(0);
  });

  test("names the first 50 it finds, and --list every one", () => {
    const many: LocaleTree = { ...english };

    for (let index: number = 0; index < 60; index++) {
      many[`Old sentence number ${index}.`] = `Old sentence number ${index}.`;
    }

    write("Locales/en.json", serializeLocale(many));
    runUnspelled(context());
    expect(output.join("")).toContain(
      "... and 15 more (--list names them all).",
    );
    expect(output.join("")).not.toContain('"Old sentence number 59."');

    output = [];
    runUnspelled(context(), { list: true });
    expect(output.join("")).toContain('"Old sentence number 59."');
    expect(output.join("")).not.toContain("more (--list names them all)");
  });
});

describe("what the report reads", () => {
  test("en.json's sentences are its flat keys, not a plural's _one form, nor a nested key", () => {
    expect(getEnglishSentences(english)).toEqual([
      "No monitors yet.",
      "Monitor is online.",
      "Probe could not reach the host.",
      "Every monitor of the project, old wording.",
      "{{count}} old monitors",
      "Old wording a test says is gone.",
      "Drawn by a browser fixture.",
      "No teams yet.",
      "Listed but spelled.",
      "Only in node_modules.",
    ]);
  });

  test("code is every script of the folders, tests, mocks, declarations, dependencies and built files aside", () => {
    expect(listCodeFiles(repository, ["packages", "ee"])).toEqual({
      code: [
        "packages/Dashboard/src/Pages/Monitors.tsx",
        "packages/Probe/Utils/Reach.ts",
        "packages/Server/Services/Monitor.ts",
      ],
      tests: [
        "packages/Dashboard/Tests/Wording.test.ts",
        "packages/E2E/Monitors/Fixture.js",
        "packages/Server/__mocks__/Monitor.ts",
      ],
    });
  });

  test("a sentence goes with its plural's _one form, and a nested key is never one", () => {
    expect(
      withoutSentences(english, ["{{count}} old monitors", "navbar"]),
    ).toEqual(
      Object.fromEntries(
        Object.entries(english).filter(([key]: [string, unknown]) => {
          return (
            key !== "{{count}} old monitors" &&
            key !== "{{count}} old monitors_one"
          );
        }),
      ),
    );
  });
});
