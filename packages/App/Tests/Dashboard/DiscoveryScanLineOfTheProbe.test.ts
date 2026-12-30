// UX rule: Docs/ux/README.md#numbers-dates-and-plurals
import { getRustLiterals } from "../../FeatureSet/Dashboard/scripts/i18n/RustLiterals";
import {
  DISCOVERY_SCAN_SENTENCES,
  ScanSentence,
} from "Common/Utils/NetworkDiscovery/DiscoveryScanMessage";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE LINE UNDER A DISCOVERY SCAN, AS THE PROBE WRITES IT (#22199).
 *
 * The probe and the server write the line in English, and the page reads it
 * back from a table of their sentences to say it in the reader's language
 * (Common/Utils/NetworkDiscovery/DiscoveryScanMessage.ts). A sentence that is
 * not in the table is drawn in English, which nobody who reads English sees.
 *
 * So the table is held here against the Rust code, both ways: a sentence
 * added or reworded there is missing from the table, and one of the table
 * that nothing writes any more is missing there. The values a sentence has
 * are left out of the comparison: `{all}` is `{{total}}`.
 */

const ROOT: string = path.resolve(__dirname, "../../../..");

interface Source {
  file: string;
  // Whether a string of the file is a sentence of the line.
  isOfTheLine: (literal: string) => boolean;
}

// A log's fields and a statement for the database do not end so.
const END_OF_A_SENTENCE: RegExp = /[.:] ?(?:\{\w*\})?$/;

function isSentence(literal: string): boolean {
  return END_OF_A_SENTENCE.test(literal) && !literal.startsWith("SELECT ");
}

// What the server's job says to its log: "Discovery scan {id} …", "3 scan(s)".
const SAID_TO_THE_LOG: RegExp = /^Discovery scan |\(s\)/;

const WRITERS: ReadonlyArray<Source> = [
  {
    file: "rust/crates/ou-probe/src/discovery/status_message.rs",
    isOfTheLine: (): boolean => {
      return true;
    },
  },
  {
    file: "rust/crates/ou-probe/src/discovery/scanner.rs",
    isOfTheLine: isSentence,
  },
  {
    file: "rust/crates/ou-domain-core/src/infra_jobs/discovery_scans.rs",
    isOfTheLine: (literal: string): boolean => {
      return isSentence(literal) && !SAID_TO_THE_LOG.test(literal);
    },
  },
];

/*
 * Two sentences of the line are here, among those that refuse what a scan is
 * set to, which no scan has.
 */
const SCAN_SETTINGS: string =
  "rust/crates/ou-domain-core/src/network_sites/discovery_scan_hooks.rs";

// What the page never shows, and why.
const NOT_READ: Readonly<Record<string, string>> = {
  "host was": "the noun and the verb of a count, which is read with it",
  "Scan target expands to no addresses:":
    "the form and the server refuse such a target before a probe has it",
  "Scan cancelled.":
    "only a sweep that ran out of time is cancelled, and that is what its line says",
};

function literalsOf(file: string): Array<string> {
  const source: string = fs.readFileSync(path.join(ROOT, file), "utf8");

  return getRustLiterals(source.split("#[cfg(test)]\nmod tests")[0] as string);
}

const VALUE: RegExp = /PROBE_[A-Z_]+|\{+\w*\}+/;
const SENTENCE_START: RegExp = /(?<=[.:]) (?=[A-Z])/;
const TWO_WORDS: RegExp = /[A-Za-z]+ [A-Za-z(]+/;

// The words of a text between its values, sentence by sentence.
function wordsOf(text: string): Array<string> {
  return text
    .split(VALUE)
    .flatMap((part: string): Array<string> => {
      return part.split(SENTENCE_START);
    })
    .map((part: string): string => {
      return part.replace(/^[.;,\s]+/, "").trim();
    })
    .filter((part: string): boolean => {
      return TWO_WORDS.test(part);
    });
}

const WRITTEN: ReadonlyArray<string> = DISCOVERY_SCAN_SENTENCES.map(
  (sentence: ScanSentence): string => {
    return sentence.written.replace(/[[\]]/g, "");
  },
);

describe("the sentences the page reads from a scan's line are the ones that are written (#22199)", () => {
  test.each(
    WRITERS.map((source: Source): [string, Source] => {
      return [source.file, source];
    }),
  )("the table has every sentence of %s", (_file: string, source: Source) => {
    const literals: Array<string> = literalsOf(source.file).filter(
      source.isOfTheLine,
    );

    const missing: Array<string> = literals
      .flatMap(wordsOf)
      .filter((words: string): boolean => {
        return (
          !NOT_READ[words] &&
          !WRITTEN.some((sentence: string): boolean => {
            return sentence.includes(words);
          })
        );
      });

    // The file still writes the line: a rename must not empty the check.
    expect(literals.length).toBeGreaterThan(4);
    expect(missing).toEqual([]);
  });

  test("every sentence of the table is written somewhere", () => {
    // The longest first, as "the one host" stands in "the one host got no reverse DNS name".
    const pieces: Array<string> = [
      ...WRITERS.map((source: Source): string => {
        return source.file;
      }),
      SCAN_SETTINGS,
    ]
      .flatMap(literalsOf)
      .flatMap(wordsOf)
      .sort((a: string, b: string): number => {
        return b.length - a.length;
      });

    const unwritten: Array<string> = WRITTEN.filter(
      (sentence: string): boolean => {
        const rest: string = pieces.reduce(
          (left: string, piece: string): string => {
            return left.split(piece).join("|");
          },
          sentence.replace(new RegExp(VALUE, "g"), "|"),
        );

        return TWO_WORDS.test(rest);
      },
    );

    expect(unwritten).toEqual([]);
  });

  test("an exception that nothing writes any more is taken out", () => {
    const written: Array<string> = WRITERS.flatMap(
      (source: Source): Array<string> => {
        return literalsOf(source.file).filter(source.isOfTheLine);
      },
    ).flatMap(wordsOf);

    expect(
      Object.keys(NOT_READ).filter((words: string): boolean => {
        return !written.includes(words);
      }),
    ).toEqual([]);
  });
});
