import { getSourceLiterals } from "Common/UI/esbuild-locale-areas";
import {
  getEnglishEntries,
  scanSourceRoots,
  SourceRoot,
} from "./ExtractStrings";
import {
  getPluralBases,
  isLocaleTree,
  LocaleTree,
  PLURAL_ONE_SUFFIX,
} from "./LocaleFiles";
import fs from "fs";
import path from "path";

/*
 * THE SENTENCES NO CODE SPELLS WHOLE (#12562).
 *
 * A production build ships each language in parts (#12408,
 * Common/UI/esbuild-locale-areas.js): the words an area's code spells load
 * with the area, and a sentence no code spells loads with the language's
 * core, before the first render, since it may come from data or be put
 * together while the page runs. Most such sentences were neither.
 * `npm run i18n:extract` adds the sentences the code gives, and nothing took
 * out one the code stopped giving: 2,540 sentences the code had reworded or
 * dropped were 0.5 MB of German's core, which every German reader downloaded
 * and parsed before the Dashboard drew.
 *
 * A sentence is spelled when the extractor finds it (scanSourceRoots: what
 * the Dashboard draws, the text of its JSX included), or when code spells it
 * whole, as a literal, in any TypeScript of the repository's packages and of
 * ee: the reading the build gives the server's code (getSourceLiterals), here
 * over every package that can hand a page a sentence. Tests spell no
 * sentence: a test that the old wording is gone keeps nothing alive.
 *
 * i18n/NotSpelledWhole.json lists the sentences no code spells that are kept
 * on purpose: those the page puts together while it runs (`No ${noun} yet.`,
 * looked up whole before its template), short names that may arrive as
 * data, and those only tests spell. Every other one is a sentence the code
 * no longer uses: `npm run i18n:unspelled -- --remove` takes it out of
 * en.json and every locale. App/Tests/Dashboard/I18nUnspelledSentences
 * holds every sentence to one or the other.
 */

export const NOT_SPELLED_WHOLE_FILE: string = "NotSpelledWhole.json";

// Where the code that can hand a page a sentence lives, from the repository's root.
export const CODE_DIRECTORIES: ReadonlyArray<string> = ["packages", "ee"];

// Folders no code a reader is shown is in: dependencies, outputs, the locales themselves.
const SKIPPED_DIRECTORIES: ReadonlySet<string> = new Set<string>([
  "node_modules",
  "build",
  "dist",
  "public",
  "Locales",
]);

// Folders of tests and their mocks: what they spell keeps no sentence alive.
const TEST_DIRECTORIES: ReadonlySet<string> = new Set<string>([
  "Tests",
  "__tests__",
  "__mocks__",
  "E2E",
]);

const CODE_FILE_NAME: RegExp = /\.(tsx?|jsx?|mjs|cjs)$/;

const TEST_FILE_NAME: RegExp = /\.(test|spec)\.[cm]?[jt]sx?$/;

const DECLARATION_FILE_NAME: RegExp = /\.d\.ts$/;

// The flat keys of en.json that are sentences: not a plural's "_one" form.
export const getEnglishSentences: (english: LocaleTree) => Array<string> = (
  english: LocaleTree,
): Array<string> => {
  const pluralOneForms: Set<string> = new Set<string>(
    getPluralBases(english).map((base: string): string => {
      return `${base}${PLURAL_ONE_SUFFIX}`;
    }),
  );

  return Object.keys(english).filter((key: string): boolean => {
    return typeof english[key] === "string" && !pluralOneForms.has(key);
  });
};

export interface CodeFiles {
  // Repository-relative paths, with forward slashes.
  code: Array<string>;
  tests: Array<string>;
}

// Every code file under the directories, sorted, each as code or as a test.
export const listCodeFiles: (
  repositoryRoot: string,
  directories: ReadonlyArray<string>,
) => CodeFiles = (
  repositoryRoot: string,
  directories: ReadonlyArray<string>,
): CodeFiles => {
  const code: Array<string> = [];
  const tests: Array<string> = [];

  const walk: (current: string, inTests: boolean) => void = (
    current: string,
    inTests: boolean,
  ): void => {
    const entries: Array<fs.Dirent> = fs
      .readdirSync(current, { withFileTypes: true })
      .sort((a: fs.Dirent, b: fs.Dirent): number => {
        return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
      });

    for (const entry of entries) {
      if (entry.name.startsWith(".")) {
        continue;
      }

      const fullPath: string = path.join(current, entry.name);

      if (entry.isDirectory()) {
        if (!SKIPPED_DIRECTORIES.has(entry.name)) {
          walk(fullPath, inTests || TEST_DIRECTORIES.has(entry.name));
        }
      } else if (
        entry.isFile() &&
        CODE_FILE_NAME.test(entry.name) &&
        !DECLARATION_FILE_NAME.test(entry.name)
      ) {
        const relative: string = path
          .relative(repositoryRoot, fullPath)
          .split(path.sep)
          .join("/");

        if (inTests || TEST_FILE_NAME.test(entry.name)) {
          tests.push(relative);
        } else {
          code.push(relative);
        }
      }
    }
  };

  for (const directory of directories) {
    const fullPath: string = path.join(repositoryRoot, directory);

    if (fs.existsSync(fullPath) && fs.statSync(fullPath).isDirectory()) {
      walk(fullPath, TEST_DIRECTORIES.has(path.basename(fullPath)));
    }
  }

  return { code: code, tests: tests };
};

// The first file of each that spells a sentence of `sentences` whole.
const getSpellers: (
  repositoryRoot: string,
  files: ReadonlyArray<string>,
  sentences: ReadonlySet<string>,
) => Map<string, string> = (
  repositoryRoot: string,
  files: ReadonlyArray<string>,
  sentences: ReadonlySet<string>,
): Map<string, string> => {
  const spellers: Map<string, string> = new Map<string, string>();

  for (const file of files) {
    for (const literal of getSourceLiterals(
      fs.readFileSync(path.join(repositoryRoot, file), "utf8"),
    )) {
      if (sentences.has(literal) && !spellers.has(literal)) {
        spellers.set(literal, file);
      }
    }
  }

  return spellers;
};

export const readNotSpelledWhole: (
  trackingDirectory: string,
) => Array<string> = (trackingDirectory: string): Array<string> => {
  const location: string = path.join(trackingDirectory, NOT_SPELLED_WHOLE_FILE);

  if (!fs.existsSync(location)) {
    return [];
  }

  const parsed: unknown = JSON.parse(fs.readFileSync(location, "utf8"));

  if (
    !Array.isArray(parsed) ||
    !parsed.every((value: unknown): boolean => {
      return typeof value === "string";
    })
  ) {
    throw new Error(`${location} must hold a JSON array of sentences.`);
  }

  return parsed as Array<string>;
};

export interface UnspelledSentence {
  sentence: string;
  // On i18n/NotSpelledWhole.json: kept on purpose.
  isListed: boolean;
  // The first test that spells it, where one does.
  spelledByTest?: string | undefined;
}

export interface UnspelledReport {
  // en.json's sentences.
  sentences: number;
  // Those no code spells whole, in en.json's order.
  unspelled: Array<UnspelledSentence>;
  // Listed sentences code spells now, or en.json no longer has.
  staleListed: Array<string>;
}

export const getUnspelledReport: (data: {
  repositoryRoot: string;
  english: LocaleTree;
  sourceRoots: ReadonlyArray<SourceRoot>;
  codeDirectories: ReadonlyArray<string>;
  listed: ReadonlyArray<string>;
}) => UnspelledReport = (data: {
  repositoryRoot: string;
  english: LocaleTree;
  sourceRoots: ReadonlyArray<SourceRoot>;
  codeDirectories: ReadonlyArray<string>;
  listed: ReadonlyArray<string>;
}): UnspelledReport => {
  const sentences: Array<string> = getEnglishSentences(data.english);
  const remaining: Set<string> = new Set<string>(sentences);

  // What the extractor finds: the text of JSX, a column's title, a model's name.
  for (const key of Object.keys(
    getEnglishEntries(
      scanSourceRoots(data.sourceRoots, data.repositoryRoot).strings,
    ),
  )) {
    remaining.delete(key);
  }

  const files: CodeFiles = listCodeFiles(
    data.repositoryRoot,
    data.codeDirectories,
  );

  for (const sentence of getSpellers(
    data.repositoryRoot,
    files.code,
    remaining,
  ).keys()) {
    remaining.delete(sentence);
  }

  const byTests: Map<string, string> = getSpellers(
    data.repositoryRoot,
    files.tests,
    remaining,
  );
  const listed: Set<string> = new Set<string>(data.listed);
  const unspelled: Array<UnspelledSentence> = sentences
    .filter((sentence: string): boolean => {
      return remaining.has(sentence);
    })
    .map((sentence: string): UnspelledSentence => {
      return {
        sentence: sentence,
        isListed: listed.has(sentence),
        spelledByTest: byTests.get(sentence),
      };
    });

  return {
    sentences: sentences.length,
    unspelled: unspelled,
    staleListed: data.listed.filter((sentence: string): boolean => {
      return !remaining.has(sentence);
    }),
  };
};

// Every English text en.json holds, its nested keys' with them: what a same-as-English list may name.
export const getEnglishValues: (english: LocaleTree) => Set<string> = (
  english: LocaleTree,
): Set<string> => {
  const values: Set<string> = new Set<string>();

  const collect: (tree: LocaleTree) => void = (tree: LocaleTree): void => {
    for (const value of Object.values(tree)) {
      if (typeof value === "string") {
        values.add(value);
      } else if (isLocaleTree(value)) {
        collect(value);
      }
    }
  };

  collect(english);

  return values;
};

// en.json without the sentences, each with its plural's "_one" form.
export const withoutSentences: (
  english: LocaleTree,
  sentences: ReadonlyArray<string>,
) => LocaleTree = (
  english: LocaleTree,
  sentences: ReadonlyArray<string>,
): LocaleTree => {
  const removed: Set<string> = new Set<string>();

  for (const sentence of sentences) {
    removed.add(sentence);
    removed.add(`${sentence}${PLURAL_ONE_SUFFIX}`);
  }

  const result: LocaleTree = {};

  for (const key of Object.keys(english)) {
    const value: LocaleTree[string] = english[key] as LocaleTree[string];

    if (isLocaleTree(value) || !removed.has(key)) {
      result[key] = value;
    }
  }

  return result;
};
