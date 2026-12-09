import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  scrubSecretsFromMessage,
  scrubSecretsFromText,
} from "../../API/AdminHealthProbes";

/*
 * THE APP'S SCRUB, OVER THE CORPUS THE COMMAND-LINE BUNDLES SHARE (#12797).
 *
 * The rules of text behind scrubSecretsFromText moved to Common's
 * SecretPatterns.json, which `npm run doctor -- --bundle` and
 * `./diagnose.sh --bundle` read too. Each line of the corpus says what the
 * App makes of it: what it masked before the move, for the command-line
 * bundles run the same rules first, then hide the values they read and the
 * settings written NAME=value besides (Tests/Ops/SupportBundle.test.js and
 * DiagnoseSupportBundle.test.js). And what scrubSecretsFromMessage makes of
 * it, for a message an admin reads on Health (#13393, #13400).
 */

interface CorpusLine {
  text: string;
  secrets: Array<string>;
  scrubbed: string;
  app: string;
  message: string;
}

const CORPUS: { lines: Array<CorpusLine> } = JSON.parse(
  fs.readFileSync(
    path.resolve(
      __dirname,
      "../../../Common/Tests/Server/Utils/SecretPatternsCorpus.json",
    ),
    "utf8",
  ),
) as { lines: Array<CorpusLine> };

describe("scrubSecretsFromText, over the corpus of every support bundle", () => {
  test.each(
    CORPUS.lines.map((line: CorpusLine): [string, CorpusLine] => {
      return [line.text, line];
    }),
  )("%j", (_text: string, line: CorpusLine) => {
    expect(scrubSecretsFromText(line.text)).toBe(line.app);
  });
});

describe("scrubSecretsFromMessage, over the corpus of every support bundle", () => {
  test.each(
    CORPUS.lines.map((line: CorpusLine): [string, CorpusLine] => {
      return [line.text, line];
    }),
  )("%j", (_text: string, line: CorpusLine) => {
    expect(scrubSecretsFromMessage(line.text)).toBe(line.message);
  });
});
