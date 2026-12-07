import { describe, expect, test } from "@jest/globals";
import { getLogMessage } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstanceHealthLogs";
import {
  INSTANCE_HEALTH_LOG_WHO,
  QUEUE_FAILED_JOBS_AUDIT_WORDS,
  getInstanceHealthLogColumns,
  getInstanceHealthLogWho,
} from "../../../Types/InstallationHealth/InstanceHealthLogWords";
import { JSONObject } from "../../../Types/JSON";
import { Translator, createTranslator } from "../../../Types/Translator";

/*
 * ONEUPTIME HEALTH > INSTANCE LOGS, IN THE READER'S LANGUAGE (#12803).
 *
 * A row the server kept words of is written in the reader's language; one
 * it did not - written before, or by a check that keeps no words - shows
 * the English message it always showed.
 */

const GERMAN: Record<string, string> = {
  [INSTANCE_HEALTH_LOG_WHO.masterAdmin]: "Master-Admin {{userId}}",
  [QUEUE_FAILED_JOBS_AUDIT_WORDS.retried.other]:
    "{{who}} hat {{count}} fehlgeschlagene Jobs der Warteschlange {{queue}} erneut gestartet.",
};

const german: Translator = createTranslator((text: string) => {
  return GERMAN[text];
}, "de");

// The isolates that set a value apart from the sentence, which a reader never sees.
const withoutIsolateMarks: (text: string) => string = (
  text: string,
): string => {
  return text.replace(/[⁦-⁩]/g, "");
};

describe("a health-log row's message", () => {
  test("is written in the reader's language where the row keeps its words", () => {
    const row: JSONObject = {
      message:
        "Master admin abc retried 3 failed jobs of the Workflow queue: each runs once more.",
      ...getInstanceHealthLogColumns({
        template: QUEUE_FAILED_JOBS_AUDIT_WORDS.retried.other,
        values: {
          who: getInstanceHealthLogWho("abc"),
          count: 3,
          queue: "Workflow",
        },
      }),
    };

    expect(withoutIsolateMarks(getLogMessage(row, german))).toBe(
      "Master-Admin abc hat 3 fehlgeschlagene Jobs der Warteschlange Workflow erneut gestartet.",
    );
  });

  test("is the English message of a row that keeps no words, or words it does not hold", () => {
    expect(
      getLogMessage(
        { message: "PostgreSQL storage reached 91% of its 100 GB limit." },
        german,
      ),
    ).toBe("PostgreSQL storage reached 91% of its 100 GB limit.");

    expect(
      getLogMessage(
        {
          message: "An older sentence.",
          messageTemplate: "A template this version does not know {{x}}",
          messageValues: { x: 1 },
        },
        german,
      ),
    ).toBe("An older sentence.");
  });
});
