import {
  CLOUD_COST_REPORT_NOT_READ,
  CLOUD_COST_REPORT_SEND_ERRORS,
} from "Common/Types/Cloud/CloudCostReportSendErrors";
import { RefusalWithValues } from "Common/Types/Exception/RefusalWithValues";
import {
  REPORT_DELIVERY_PROBLEMS,
  REPORT_MAIL_SERVER_PROBLEM,
  UNDELIVERED_REPORT_PROBLEMS,
} from "Common/Types/StatusPage/UndeliveredReport";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Why a status page's report or a cloud cost report is not with everyone is
 * written by the server, in English, and said in the reader's language by
 * looking the sentence up (#17781). A word changed on one side alone would
 * read in English in every language: this holds the two sides together.
 */

const CRATES: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "rust",
  "crates",
);

function readCrateFile(...file: Array<string>): string {
  return fs.readFileSync(path.join(CRATES, ...file), "utf8");
}

// The sentence's words, without its values.
function wordsOf(refusal: RefusalWithValues): Array<string> {
  return refusal.template
    .split(/\{\{\w+\}\}/)
    .map((words: string): string => {
      return words.replace(/^[:\s]+/, "").trim();
    })
    .filter((words: string): boolean => {
      return words.length > 1;
    });
}

describe("the words of a report that is not with everyone", () => {
  test("a status page's report says what the server writes", () => {
    const server: string = readCrateFile(
      "ou-workers",
      "src",
      "executors",
      "status_page_subscribers",
      "undelivered_reports.rs",
    );

    for (const sentence of UNDELIVERED_REPORT_PROBLEMS) {
      expect(server).toContain(`"${sentence}"`);
    }

    for (const words of wordsOf(REPORT_MAIL_SERVER_PROBLEM)) {
      expect(server).toContain(words);
    }

    for (const problem of REPORT_DELIVERY_PROBLEMS) {
      for (const words of wordsOf(problem)) {
        expect(server).toContain(words);
      }
    }
  });

  test("a cloud cost report says what the server writes", () => {
    const server: string = ["run.rs", "sender.rs"]
      .map((file: string): string => {
        return readCrateFile(
          "ou-domain-core",
          "src",
          "cloud_cost_reports",
          file,
        );
      })
      .join("\n");
    const again: string =
      "OneUptime tries again every minute until the next one is due.";

    // What could not be read, and that it is tried again, are written apart.
    const sentences: Array<string> = [
      ...CLOUD_COST_REPORT_NOT_READ,
      ...CLOUD_COST_REPORT_SEND_ERRORS.flatMap(wordsOf),
    ].flatMap((sentence: string): Array<string> => {
      return sentence.endsWith(again)
        ? [sentence.slice(0, -again.length).trim(), again]
        : [sentence];
    });

    expect(sentences.length).toBeGreaterThan(5);

    for (const sentence of sentences) {
      expect(server).toContain(sentence);
    }
  });
});
