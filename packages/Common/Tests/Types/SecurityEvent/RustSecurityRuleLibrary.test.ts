import fs from "fs";
import path from "path";
import { describe, expect, test } from "@jest/globals";
import {
  DETECTION_RULE_LIBRARY,
  DetectionRuleLibraryEntry,
  isRecommendedDetectionRule,
} from "../../../Types/SecurityEvent/DetectionRuleLibrary";
import { getDetectionRuleLibraryResponseSteps } from "../../../Types/SecurityEvent/DetectionRuleLibraryResponseSteps";

/*
 * The Rust server adds the recommended rules, and tells the steps of a rule,
 * out of a copy of the Rule Library: it cannot run DetectionRuleLibrary.ts.
 * This keeps the copy the same.
 * UPDATE_RUST_SECURITY_RULE_LIBRARY=1 npx jest RustSecurityRuleLibrary writes it.
 */

const RUST_LIBRARY_FILE: string = path.resolve(
  __dirname,
  "../../../../../rust/crates/ou-domain-platform/src/security_rule_library.json",
);

// What the server reads of each rule: how the library sorts them is the Dashboard's.
const expectedFile: () => string = (): string => {
  const rules: Array<unknown> = DETECTION_RULE_LIBRARY.map(
    (entry: DetectionRuleLibraryEntry): unknown => {
      return {
        id: entry.id,
        title: entry.title,
        description: entry.description,
        sigmaRuleYaml: entry.sigmaRuleYaml,
        evaluationIntervalInMinutes: entry.evaluationIntervalInMinutes,
        groupByField: entry.groupByField ?? null,
        distinctCountField: entry.distinctCountField ?? null,
        matchCountThreshold: entry.matchCountThreshold,
        recommended: isRecommendedDetectionRule(entry),
        responseSteps: getDetectionRuleLibraryResponseSteps(entry.id),
      };
    },
  );

  return `${JSON.stringify({ rules }, null, 2)}\n`;
};

describe("the Rust server's copy of the Rule Library", () => {
  test("rust/crates/ou-domain-platform/src/security_rule_library.json is the library", () => {
    const expected: string = expectedFile();

    if (process.env["UPDATE_RUST_SECURITY_RULE_LIBRARY"] === "1") {
      fs.writeFileSync(RUST_LIBRARY_FILE, expected);
    }

    // Written again with UPDATE_RUST_SECURITY_RULE_LIBRARY=1 npx jest RustSecurityRuleLibrary.
    expect(fs.readFileSync(RUST_LIBRARY_FILE, "utf8")).toBe(expected);
  });
});
