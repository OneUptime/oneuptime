import {
  AI_RUN_REFUSALS,
  AiRunRefusalCode,
} from "../../../Types/AI/AiRunRefusal";
import { WORDED_NOT_STARTED_CODES } from "../../../../App/FeatureSet/Dashboard/src/Components/AI/InvestigationNotStartedWords";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * EVERY REASON ONEUPTIME AI DID NOT START IS ONE THE DASHBOARD WORDS.
 *
 * When OneUptime AI does not start what somebody asked for, the server
 * answers an English sentence and beside it the refusal's code, by which the
 * Dashboard says it in the reader's language (AiRunRefusal). This reads the
 * refusals of the Rust server (ou-ai): each has a code and the sentence the
 * Dashboard knows by it, and every code belongs to a refusal the server
 * sends. So does each reason the server gives why an incident or alert was
 * not investigated on its own.
 */

const RUST_AI_SOURCES: string = path.resolve(
  __dirname,
  "../../../../../rust/crates/ou-ai/src",
);

/*
 * Said to somebody who may not change the record (422), without a code: the
 * Dashboard words these by the sentence itself.
 */
const SENT_AS_A_SENTENCE: Array<AiRunRefusalCode> = [
  AiRunRefusalCode.IncidentTryAgainNotAllowed,
  AiRunRefusalCode.AlertTryAgainNotAllowed,
  AiRunRefusalCode.IncidentInvestigateNowNotAllowed,
  AiRunRefusalCode.AlertInvestigateNowNotAllowed,
];

const readSources: () => string = (): string => {
  return fs
    .readdirSync(RUST_AI_SOURCES, { recursive: true })
    .map((entry: string | Buffer): string => {
      return path.join(RUST_AI_SOURCES, entry.toString());
    })
    .filter((file: string): boolean => {
      return file.endsWith(".rs");
    })
    .map((file: string): string => {
      return fs.readFileSync(file, "utf8");
    })
    .join("\n");
};

describe("the refusals of AI runs the Rust server sends", () => {
  const sources: string = readSources();

  test("each says the sentence of its code, and every code is sent", () => {
    const sent: Record<string, string> = {};
    for (const [, code, sentence] of sources.matchAll(
      /AiRunRefusal = AiRunRefusal \{\s*code: "([a-z_]+)",\s*message:\s*("(?:[^"\\]|\\.)*"),/g,
    )) {
      sent[code!] = JSON.parse(sentence!);
    }
    const known: Record<string, string> = { ...AI_RUN_REFUSALS };
    for (const code of SENT_AS_A_SENTENCE) {
      delete known[code];
    }
    expect(sent).toEqual(known);
  });

  test.each(SENT_AS_A_SENTENCE)(
    "%s is said in the words the Dashboard knows",
    (code: AiRunRefusalCode) => {
      expect(sources).toContain(JSON.stringify(AI_RUN_REFUSALS[code]));
    },
  );

  test("each reason nothing was investigated is one the AI card words", () => {
    const report: string = fs.readFileSync(
      path.join(RUST_AI_SOURCES, "investigation_report.rs"),
      "utf8",
    );
    const start: number = report.indexOf("fn not_started_copy(");
    const words: string = report.slice(start, report.indexOf("\n}\n", start));
    const codes: Array<string> = Array.from(
      words.matchAll(/^ {8}"([a-z_]+)" => \(/gm),
      (arm: RegExpMatchArray): string => {
        return arm[1]!;
      },
    );
    // The last arm's words, `_`, are those of checks that did not end.
    codes.push("eligibility_check_failed");
    expect(codes.sort()).toEqual([...WORDED_NOT_STARTED_CODES].sort());
  });
});
