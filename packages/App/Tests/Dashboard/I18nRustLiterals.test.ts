import { getRustLiterals } from "../../FeatureSet/Dashboard/scripts/i18n/RustLiterals";
import { LocaleTree } from "../../FeatureSet/Dashboard/scripts/i18n/LocaleFiles";
import {
  getFileLiterals,
  getUnspelledReport,
  UnspelledReport,
  UnspelledSentence,
} from "../../FeatureSet/Dashboard/scripts/i18n/UnspelledSentences";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";

/*
 * THE SENTENCES REPORT READS RUST AS RUST DOES (#15073).
 *
 * npm run i18n:unspelled counts a sentence as spelled when code writes it
 * whole as a literal, and reads rust/ and ee/ too. It read Rust with the
 * TypeScript reader (getSourceLiterals), which ends a string at the end of
 * its line and takes every quote for a string's start: a literal after a
 * lifetime (`-> &'static str { "..." }`) was missed, so --remove could take
 * out of every locale a sentence the server sends; and a word a multi-line
 * prompt quotes on a later line ('TL;DR' in ou-ai's TLDR_PROMPT) read as a
 * literal, so the report called it spelled by code.
 */

describe("the strings a Rust source writes (#15073)", () => {
  test.each([
    [
      "a literal after a lifetime",
      `fn label() -> &'static str { "Affected monitors" }\n`,
      ["Affected monitors"],
    ],
    [
      "a literal after a third lifetime on its line",
      `fn f<'a>(x: &'a str) -> &'a str { "Affected monitors" }\n`,
      ["Affected monitors"],
    ],
    [
      "a string over lines, and no word it quotes",
      `const P: &str = "first line\nno 'TL;DR' prefix.";\n`,
      ["first line\nno 'TL;DR' prefix."],
    ],
    [
      "a line continuation, without the next line's indentation",
      `let s = "Affected \\\n    monitors";\n`,
      ["Affected monitors"],
    ],
    [
      "a raw string, to the quote and the hashes that opened it",
      `const R: &str = r#"say "hi" then"#; let s = "Affected monitors";\n`,
      ['say "hi" then', "Affected monitors"],
    ],
    [
      "byte, C and raw byte strings",
      `let a = b"bytes"; let c = c"cstr"; let d = br#"raw"bytes"#;\n`,
      ["bytes", "cstr", 'raw"bytes'],
    ],
    [
      "characters, a quote and an escaped quote among them, as no string",
      `let q = '"'; let a = 'a'; let e = '\\''; let u = '\\u{1F600}'; let b = b'x'; let e = '😀'; let s = "after";\n`,
      ["after"],
    ],
    [
      "a label, as no string",
      `'outer: loop { break 'outer; } let s = "after";\n`,
      ["after"],
    ],
    [
      "a raw identifier, as no string",
      `let r#type = 1; let s = "after";\n`,
      ["after"],
    ],
    [
      "comments, nested ones too, as no string",
      `/* outer /* "inner" */ "still a comment" */ // "a line comment"\nlet s = "code";\n`,
      ["code"],
    ],
    [
      "escapes, read",
      `let s = "say \\"hi\\"\\n\\x41\\u{e9}\\t\\\\";\n`,
      ['say "hi"\nAé\t\\'],
    ],
    [
      "a string left open, to the end",
      `let s = "never closed`,
      ["never closed"],
    ],
  ])("%s", (_case: string, source: string, literals: Array<string>) => {
    expect(getRustLiterals(source)).toEqual(literals);
  });

  test("a Rust file is read as Rust, any other as TypeScript", () => {
    const source: string = `let a = 'Affected monitors'; let b = "first line\nno 'TL;DR' prefix.";\n`;

    expect(getFileLiterals("rust/crates/ou-ai/src/lib.rs", source)).toEqual([
      "first line\nno 'TL;DR' prefix.",
    ]);
    expect(getFileLiterals("packages/Server/Utils/Words.ts", source)).toEqual([
      "Affected monitors",
      "TL;DR",
    ]);
  });
});

describe("the sentences report over Rust (#15073)", () => {
  let repository: string = "";

  beforeEach(() => {
    repository = fs.mkdtempSync(path.join(os.tmpdir(), "i18n-rust-literals-"));
  });

  afterEach(() => {
    fs.rmSync(repository, { recursive: true, force: true });
  });

  test("counts a sentence after a lifetime spelled, and a word quoted inside a multi-line string not", () => {
    const filePath: string = path.join(
      repository,
      "rust/crates/ou-ai/src/investigation.rs",
    );

    fs.mkdirSync(path.dirname(filePath), { recursive: true });
    fs.writeFileSync(
      filePath,
      [
        'fn monitors_label() -> &\'static str { "Affected monitors" }',
        "",
        'const TLDR_PROMPT: &str = "Reply with a short summary.',
        "Use plain text only, and no 'TL;DR' prefix.\";",
        "",
      ].join("\n"),
    );

    const english: LocaleTree = {
      "Affected monitors": "Affected monitors",
      "TL;DR": "TL;DR",
    };
    const report: UnspelledReport = getUnspelledReport({
      repositoryRoot: repository,
      english: english,
      sourceRoots: [],
      codeDirectories: ["rust"],
      listed: [],
    });

    expect(
      report.unspelled.map((entry: UnspelledSentence): string => {
        return entry.sentence;
      }),
    ).toEqual(["TL;DR"]);
  });
});
