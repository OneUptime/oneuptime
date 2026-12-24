import LogRecordingRuleDefinition, {
  LogRecordingRuleDefinitionUtil,
} from "../../../Types/Log/LogRecordingRuleDefinition";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE SERVER ANSWERS A LOG RECORDING RULE'S DEFINITION AS THE EDITOR DOES (#17170).
 *
 * The dashboard's editor checks a definition as it is written, here in
 * LogRecordingRuleDefinitionUtil. The Rust server checks it again when the
 * rule is saved - someone who uses the API, MCP or Terraform has no editor -
 * and stores what it accepts (rust/crates/ou-telemetry/src/log_recording_rule_definition.rs).
 * The file below holds definitions, each with what is wrong with it or what is
 * stored for it. ou-telemetry's own test holds the server to it, and this one
 * the editor: a change of a check, of its words or of what is stored is made
 * on both sides, and in the file.
 */

const CASES_FILE: string = path.resolve(
  __dirname,
  "../../../../..",
  "rust/crates/ou-telemetry/tests/fixtures/log_recording_rule_definitions.json",
);

type Case = {
  definition: unknown;
  refusal?: string;
  stored?: LogRecordingRuleDefinition;
};

const cases: Array<Case> = JSON.parse(
  fs.readFileSync(CASES_FILE, "utf8"),
) as Array<Case>;

describe("a log recording rule's definition, on the server and in the editor", () => {
  test("the editor answers each as the server's file says", () => {
    expect(cases.length).toBeGreaterThan(80);

    for (const { definition, refusal, stored } of cases) {
      const error: string | null =
        LogRecordingRuleDefinitionUtil.getValidationError(definition);

      expect({ definition, error }).toEqual({
        definition,
        error: refusal ?? null,
      });

      if (error === null) {
        expect(
          LogRecordingRuleDefinitionUtil.normalize(
            LogRecordingRuleDefinitionUtil.fromJSON(definition)!,
          ),
        ).toEqual(stored);
      }
    }
  });
});
