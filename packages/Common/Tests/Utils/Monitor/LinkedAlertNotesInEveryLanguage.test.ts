import { Translator } from "../../../Types/Translator";
import { wordStatusChangeNote } from "../../../Utils/Monitor/StatusChangeNotes";
import {
  DASHBOARD_LANGUAGES,
  dashboardTranslator,
} from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { describe, expect, test } from "@jest/globals";

/*
 * WHY OneUptime MOVED AN ALERT WITH ITS INCIDENT, OR AN INCIDENT WITH ITS
 * ALERTS, IN EVERY LANGUAGE THE DASHBOARD SHIPS (issue #17650).
 *
 * The server writes these causes in English, as the guide "Linked alerts"
 * quotes them (rust/crates/ou-domain-incidents/src/hooks/lifecycle/
 * linked_alerts.rs), and the Dashboard shows them in its reader's language.
 */

const CAUSES: ReadonlyArray<string> = [
  "Acknowledged because linked Incident INC-42 was acknowledged.",
  "Acknowledged because linked Incident INC-42 was resolved.",
  "Resolved because linked Incident INC-42 was resolved.",
  "Resolved automatically because all linked alerts were resolved.",
];

describe("why a linked alert or its incident changed state", () => {
  test.each([...CAUSES])("English reads %s as written", (cause: string) => {
    const english: Translator = dashboardTranslator("en");

    expect(
      withoutIsolateMarks(wordStatusChangeNote(cause, english) || ""),
    ).toBe(cause);
  });

  test.each([...DASHBOARD_LANGUAGES])(
    "%s has words of its own for each cause",
    (language: string) => {
      const translator: Translator = dashboardTranslator(language);

      for (const cause of CAUSES) {
        const worded: string = withoutIsolateMarks(
          wordStatusChangeNote(cause, translator) || cause,
        );

        expect({ cause, isWorded: worded !== cause }).toEqual({
          cause,
          isWorded: true,
        });
        expect(worded.includes("INC-42")).toBe(cause.includes("INC-42"));
      }
    },
  );
});
