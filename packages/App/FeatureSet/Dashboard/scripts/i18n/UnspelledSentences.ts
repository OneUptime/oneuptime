import { getSourceLiterals } from "Common/UI/esbuild-locale-areas";
import { getFeedEventTypeLabel } from "Common/UI/Components/Feed/FeedOptions";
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
import { getRustLiterals } from "./RustLiterals";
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
 * over every package that can hand a page a sentence. The server's Rust, in
 * rust/ and ee/, is read as Rust reads it (getRustLiterals, #15073): a
 * string there runs over lines, and a quote opens a lifetime as often as a
 * character. Tests spell no sentence: a test that the old wording is gone
 * keeps nothing alive.
 *
 * A sentence is spelled, too, when a page makes it of a name while it runs,
 * for no code spells those: a name the code writes, read as words
 * (getSentencesNamesRead) - a feed's event type filter labels
 * "DockerSwarmClusterCreated" as "Docker Swarm Cluster Created", and a
 * dropdown, the workflow step picker and a rule's criteria read an enum's
 * value, a table's name and a column's name as words - and a template with
 * a model's name in its item's slot (getSentencesNamedPhrases), which a
 * button, a dialog or a workflow step looks up whole before the template:
 * "Delete Status Page Subscriber". --remove took eleven feed labels out of
 * every locale before the report read names (#12562).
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
export const CODE_DIRECTORIES: ReadonlyArray<string> = [
  "packages",
  "ee",
  "rust",
];

// Folders no code a reader is shown is in: dependencies, outputs, the locales themselves.
const SKIPPED_DIRECTORIES: ReadonlySet<string> = new Set<string>([
  "node_modules",
  "build",
  "dist",
  "public",
  "Locales",
  "locales",
  "target",
]);

// Folders of tests and their mocks: what they spell keeps no sentence alive.
const TEST_DIRECTORIES: ReadonlySet<string> = new Set<string>([
  "Tests",
  "tests",
  "__tests__",
  "__mocks__",
  "E2E",
]);

const CODE_FILE_NAME: RegExp = /\.(tsx?|jsx?|mjs|cjs|rs)$/;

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

const RUST_FILE_NAME: RegExp = /\.rs$/;

/*
 * The strings a code file writes whole: a Rust file's as Rust reads them
 * (RustLiterals.ts), any other as TypeScript does (getSourceLiterals).
 */
export const getFileLiterals: (
  file: string,
  source: string,
) => Array<string> = (file: string, source: string): Array<string> => {
  return RUST_FILE_NAME.test(file)
    ? getRustLiterals(source)
    : getSourceLiterals(source);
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
    for (const literal of getFileLiterals(
      file,
      fs.readFileSync(path.join(repositoryRoot, file), "utf8"),
    )) {
      if (sentences.has(literal) && !spellers.has(literal)) {
        spellers.set(literal, file);
      }
    }
  }

  return spellers;
};

// A name the code writes: an identifier, or a run of a string's letters, digits, "_" and "-".
const NAME: RegExp = /[A-Za-z0-9][A-Za-z0-9_-]*/g;

/*
 * Words alone, a space or a hyphen between, as a name reads in words
 * ("Docker Swarm Cluster Created", "Deleted by User ID"). A sentence with
 * other marks is no name's words: "Billed monthly." is not billedMonthly.
 */
const WORDS_OF_A_NAME: RegExp = /^[A-Za-z0-9]+(?:[ -][A-Za-z0-9]+)+$/;

/*
 * Each word as the label helpers case a name's: a capital or a digit first
 * ("Cluster", "ID", "7d"), a capital after its first letter ("vCenter"),
 * or, after the first word, a word that joins ("Added to Episode"). A
 * sentence in sentence case ("Add balance") is written, not a name read.
 */
const NAME_WORD: RegExp = /^(?:[A-Z0-9]|[a-z]+[A-Z])/;

const JOINING_WORDS: ReadonlySet<string> = new Set<string>([
  "a",
  "an",
  "and",
  "as",
  "by",
  "for",
  "from",
  "in",
  "of",
  "on",
  "or",
  "the",
  "to",
]);

// A name as an event type is written: a capital first, then letters and digits.
const PASCAL_CASE_NAME: RegExp = /^[A-Z][A-Za-z0-9]*$/;

// What stands between a name's words: a space, or a hyphen ("On-Call").
const BETWEEN_WORDS: RegExp = /[ -]/;

const LETTER_OR_DIGIT: RegExp = /[a-z0-9]/;

const isCasedAsAName: (sentence: string) => boolean = (
  sentence: string,
): boolean => {
  return sentence.split(BETWEEN_WORDS).every((word: string, index: number) => {
    return NAME_WORD.test(word) || (index > 0 && JOINING_WORDS.has(word));
  });
};

// What a name and its words hold alike: their letters and digits, lower case.
export const getNameLetters: (text: string) => string = (
  text: string,
): string => {
  return text.toLowerCase().replace(/[^a-z0-9]/g, "");
};

// The name a model goes by, one or several: `singularName: "Status Page"`.
const MODEL_NAME: RegExp = /\b(?:singularName|pluralName)\s*:\s*"([^"\\\n]+)"/g;

export interface CodeNames {
  // Every name the files write (NAME), as written.
  names: Set<string>;
  // Every name a model goes by (MODEL_NAME), lower case.
  modelNames: Set<string>;
}

export const getCodeNames: (
  repositoryRoot: string,
  files: ReadonlyArray<string>,
) => CodeNames = (
  repositoryRoot: string,
  files: ReadonlyArray<string>,
): CodeNames => {
  const names: Set<string> = new Set<string>();
  const modelNames: Set<string> = new Set<string>();

  for (const file of files) {
    const source: string = fs.readFileSync(
      path.join(repositoryRoot, file),
      "utf8",
    );

    for (const match of source.matchAll(NAME)) {
      names.add(match[0]);
    }

    for (const match of source.matchAll(MODEL_NAME)) {
      modelNames.add((match[1] as string).toLowerCase());
    }
  }

  return { names: names, modelNames: modelNames };
};

// The slots a model's name fills in a sentence: one, or several.
const ITEM_NAME_SLOTS: ReadonlyArray<string> = [
  "{{itemName}}",
  "{{itemsName}}",
];

/*
 * The sentences of `sentences` that are a template of `templates` with its
 * item's slot filled with a name of `modelNames` (lower case), case aside.
 *
 * A button, a dialog and a workflow step put a model's name in a sentence
 * while the page runs, and look the whole phrase up before the template,
 * so a language can word one model's phrase its own way: "Delete Status
 * Page Subscriber" of "Delete {{itemName}}" (translateNamedAction), "Find
 * One Incident" of "Find One {{itemName}}" (composeWords), "Are you sure
 * you want to delete this form?" (DeleteConfirmationMessage). No code
 * spells the phrase; the template and the name are what it is made of.
 */
export const getSentencesNamedPhrases: (data: {
  modelNames: ReadonlySet<string>;
  templates: ReadonlySet<string>;
  sentences: ReadonlySet<string>;
}) => Set<string> = (data: {
  modelNames: ReadonlySet<string>;
  templates: ReadonlySet<string>;
  sentences: ReadonlySet<string>;
}): Set<string> => {
  const phrases: Set<string> = new Set<string>();

  // Whether the words around a name are a template's, the name its item's slot.
  const fillsATemplate: (before: string, after: string) => boolean = (
    before: string,
    after: string,
  ): boolean => {
    return ITEM_NAME_SLOTS.some((slot: string): boolean => {
      return data.templates.has(`${before}${slot}${after}`);
    });
  };

  for (const sentence of data.sentences) {
    const lowerCase: string = sentence.toLowerCase();

    for (const name of data.modelNames) {
      let at: number = lowerCase.indexOf(name);

      while (at !== -1 && !phrases.has(sentence)) {
        const end: number = at + name.length;
        const isAWord: boolean =
          (at === 0 || !LETTER_OR_DIGIT.test(lowerCase.charAt(at - 1))) &&
          (end === lowerCase.length ||
            !LETTER_OR_DIGIT.test(lowerCase.charAt(end)));

        if (
          isAWord &&
          fillsATemplate(sentence.slice(0, at), sentence.slice(end))
        ) {
          phrases.add(sentence);
        }

        at = lowerCase.indexOf(name, at + 1);
      }
    }
  }

  return phrases;
};

/*
 * The sentences of `sentences` that a name of `names` reads as, in words.
 *
 * A page that labels something by its name looks the words up whole, and
 * no code spells them: a feed's event type filter labels each event type
 * by its name (getFeedEventTypeLabel), a dropdown an enum's value
 * (DropdownUtil.getDropdownOptionsFromEnumWithReadableLabels), the
 * workflow step picker a table by its name (tableNameToWords), a rule's
 * criterion a column without a title by its name
 * (getRuleCriteriaFieldTitle). Each splits the name at its capitals, "_"
 * and "-", its own way, and cases the words as a title: a sentence of
 * words alone, so cased, whose letters and digits, case aside, are a
 * name's is one of those (DockerSwarmClusterCreated, "Docker Swarm Cluster
 * Created"). The feed writes some words its own way - "ServiceLevelObjective"
 * as "SLO", "XcpNg" as "XCP-ng", OwnerUserAdded as "User Added as Owner" -
 * so the label of several words it makes of a name written as an event
 * type is one too. A label of one word is the name as written, which the
 * name's literal spells.
 */
export const getSentencesNamesRead: (
  names: ReadonlySet<string>,
  sentences: ReadonlySet<string>,
) => Set<string> = (
  names: ReadonlySet<string>,
  sentences: ReadonlySet<string>,
): Set<string> => {
  const read: Set<string> = new Set<string>();
  const nameLetters: Set<string> = new Set<string>();

  for (const name of names) {
    nameLetters.add(getNameLetters(name));

    if (PASCAL_CASE_NAME.test(name)) {
      const label: string = getFeedEventTypeLabel(name);

      if (BETWEEN_WORDS.test(label) && sentences.has(label)) {
        read.add(label);
      }
    }
  }

  for (const sentence of sentences) {
    if (
      WORDS_OF_A_NAME.test(sentence) &&
      isCasedAsAName(sentence) &&
      nameLetters.has(getNameLetters(sentence))
    ) {
      read.add(sentence);
    }
  }

  return read;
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

  const codeNames: CodeNames = getCodeNames(data.repositoryRoot, files.code);

  // Words a page makes of a name while it runs: a feed's event type label.
  for (const sentence of getSentencesNamesRead(codeNames.names, remaining)) {
    remaining.delete(sentence);
  }

  // A phrase a page fills with a model's name: "Delete Status Page Subscriber".
  for (const sentence of getSentencesNamedPhrases({
    modelNames: codeNames.modelNames,
    templates: new Set<string>(
      sentences.filter((sentence: string): boolean => {
        return (
          !remaining.has(sentence) &&
          ITEM_NAME_SLOTS.some((slot: string): boolean => {
            return sentence.includes(slot);
          })
        );
      }),
    ),
    sentences: remaining,
  })) {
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
