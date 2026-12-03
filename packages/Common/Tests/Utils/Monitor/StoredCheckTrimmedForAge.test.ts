import {
  TRIMMED_BY_CLEANUP_FIELD,
  TRIMMED_BY_CLEANUP_NOTE,
} from "../../../Server/Utils/Retention/OversizedStoredChecks";
import {
  TRIMMED_FOR_AGE_FIELD,
  TRIMMED_FOR_AGE_NOTE,
} from "../../../Server/Utils/Retention/AgedStoredChecks";
import { JSONObject } from "../../../Types/JSON";
import MonitorType from "../../../Types/Monitor/MonitorType";
import MonitorSummarySnapshot from "../../../Types/Monitor/MonitorSummarySnapshot";
import { getChangeLogFindings } from "../../../Utils/Monitor/StatusChangeCauseWording";
import MonitorSummarySnapshotUtil from "../../../Utils/Monitor/MonitorSummarySnapshotUtil";
import StoredCheckEvidence, {
  EVIDENCE_TRIMMED_FOR_AGE_FIELD,
  EVIDENCE_TRUNCATED_FIELD,
} from "../../../Utils/Monitor/StoredCheckEvidence";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * A CHECK TRIMMED TO ITS SUMMARY FOR ITS AGE (#12203), AS THE DASHBOARD
 * READS IT.
 *
 * Once a check is kept in full long enough, AgedStoredChecks keeps its
 * evaluation summary and its smaller fields - the status code, the
 * response time, the headers - and drops its response body, marking it
 * isEvidenceTruncated and evidenceTrimmedForAge. Here, what each reader of
 * a stored check makes of one:
 *
 *   - View Logs says it was trimmed, and why: for its age, not to fit
 *     (StoredCheckEvidence.isTrimmedForAge, TrimmedLogNote);
 *   - View Cause words a change's root cause from the same findings as the
 *     whole check gave (StatusChangeCauseWording.getChangeLogFindings);
 *   - an old incident's or alert's summary card, built from its
 *     createdStateLog where it has no snapshot of its own, still shows the
 *     status code and the response time, without the body;
 *   - one replaced by the markers alone builds no card and breaks nothing.
 */

const SUMMARY: JSONObject = {
  evaluatedAt: "2026-06-01T10:00:00.000Z",
  criteriaResults: [
    {
      criteriaId: "c-offline",
      criteriaName: "Offline",
      met: true,
      filters: [
        {
          checkOn: "Response Status Code",
          met: true,
          message:
            "Response Status Code was 503, at or above the 500 threshold.",
          messageSentence: {
            template: "{0} was {1}, at or above the {2} threshold.",
            values: ["Response Status Code", "503", "500"],
          },
        },
      ],
    },
  ],
};

const WHOLE: JSONObject = {
  monitorId: "6c9b6a52-3f3e-4c4a-8c1e-3a9a2f1f2b10",
  probeId: "9e0f3c1e-7a51-4bb1-a0c3-5f5d6f7a8b90",
  monitorStepId: "0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e",
  isOnline: false,
  responseCode: 503,
  responseTimeInMs: 412.53,
  responseHeaders: { "content-type": "text/html; charset=utf-8" },
  responseBody: `<html><body>${"<p>Service Unavailable</p>".repeat(4000)}</body></html>`,
  monitorDestination: "https://status.example.com/",
  monitoredAt: "2026-06-01T10:00:00.000Z",
  evaluationSummary: SUMMARY,
};

// What AgedStoredChecks writes in its place.
const KEPT: JSONObject = { ...WHOLE };
delete KEPT["responseBody"];

const TRIMMED_FOR_AGE: JSONObject = {
  ...KEPT,
  [EVIDENCE_TRUNCATED_FIELD]: true,
  [TRIMMED_FOR_AGE_FIELD]: {
    note: TRIMMED_FOR_AGE_NOTE,
    keptInFullForDays: 90,
    removedFields: ["responseBody"],
  },
};

const MARKERS_ONLY: JSONObject = {
  [EVIDENCE_TRUNCATED_FIELD]: true,
  [TRIMMED_FOR_AGE_FIELD]: {
    note: TRIMMED_FOR_AGE_NOTE,
    keptInFullForDays: 90,
    removedFields: "all",
  },
};

describe("StoredCheckEvidence.isTrimmedForAge", () => {
  test("its marker is the one AgedStoredChecks writes", () => {
    expect(EVIDENCE_TRIMMED_FOR_AGE_FIELD).toBe(TRIMMED_FOR_AGE_FIELD);
  });

  test("is true for a check trimmed for its age, or replaced by its markers, read as JSON or as text", () => {
    for (const log of [TRIMMED_FOR_AGE, MARKERS_ONLY]) {
      expect(StoredCheckEvidence.isTrimmedForAge(log)).toBe(true);
      expect(StoredCheckEvidence.isTrimmedForAge(JSON.stringify(log))).toBe(
        true,
      );
      // And is trimmed, for every reader that asks only that.
      expect(StoredCheckEvidence.isTrimmed(log)).toBe(true);
    }
  });

  test.each([
    ["a check kept whole", WHOLE],
    [
      "a check cut to fit as it was stored",
      { responseCode: 503, [EVIDENCE_TRUNCATED_FIELD]: true },
    ],
    [
      "a check trimmed by the clean-up of oversized checks",
      {
        responseCode: 503,
        [EVIDENCE_TRUNCATED_FIELD]: true,
        [TRIMMED_BY_CLEANUP_FIELD]: {
          note: TRIMMED_BY_CLEANUP_NOTE,
          trimmedFields: ["metricResult"],
        },
      },
    ],
    [
      "a marker without isEvidenceTruncated",
      { [TRIMMED_FOR_AGE_FIELD]: { keptInFullForDays: 90 } },
    ],
    [
      "a marker that is not an object",
      { [EVIDENCE_TRUNCATED_FIELD]: true, [TRIMMED_FOR_AGE_FIELD]: true },
    ],
    [
      "a marker that is a list",
      { [EVIDENCE_TRUNCATED_FIELD]: true, [TRIMMED_FOR_AGE_FIELD]: [] },
    ],
    ["no log", undefined],
    ["null", null],
    ["text that is not JSON", "No logs for this status event."],
    ["a list", [TRIMMED_FOR_AGE]],
  ])("is false for %s", (_name: string, log: unknown) => {
    expect(StoredCheckEvidence.isTrimmedForAge(log)).toBe(false);
  });
});

describe("as the dashboard reads it", () => {
  test("View Cause words the change from the same findings as the whole check gave", () => {
    const findings: ReturnType<typeof getChangeLogFindings> =
      getChangeLogFindings(WHOLE);

    expect(findings.length).toBe(1);
    expect(getChangeLogFindings(TRIMMED_FOR_AGE)).toEqual(findings);
    expect(
      getChangeLogFindings(JSON.parse(JSON.stringify(TRIMMED_FOR_AGE))),
    ).toEqual(findings);
  });

  test("an old incident's summary card keeps the status code and the response time, without the body", () => {
    const whole: MonitorSummarySnapshot | null =
      MonitorSummarySnapshotUtil.fromLegacyCreatedStateLog({
        createdStateLog: WHOLE,
        monitorType: MonitorType.Website,
        capturedAt: new Date("2026-06-01T10:00:00.000Z"),
      });
    const trimmed: MonitorSummarySnapshot | null =
      MonitorSummarySnapshotUtil.fromLegacyCreatedStateLog({
        createdStateLog: TRIMMED_FOR_AGE,
        monitorType: MonitorType.Website,
        capturedAt: new Date("2026-06-01T10:00:00.000Z"),
      });

    expect(whole).not.toBeNull();
    expect(trimmed).not.toBeNull();

    const text: string = JSON.stringify(trimmed);

    expect(text).toContain("503");
    expect(text).toContain("412.53");
    expect(text).not.toContain("Service Unavailable");
    expect(trimmed?.evaluationSummary).toEqual(SUMMARY);
  });

  test("one replaced by the markers alone builds no card's body, and breaks nothing", () => {
    expect(() => {
      MonitorSummarySnapshotUtil.fromLegacyCreatedStateLog({
        createdStateLog: MARKERS_ONLY,
        monitorType: MonitorType.Website,
        capturedAt: new Date("2026-06-01T10:00:00.000Z"),
      });
    }).not.toThrow();
    expect(getChangeLogFindings(MARKERS_ONLY)).toEqual([]);
  });

  test("the three View Logs dialogs say why a check is not whole", () => {
    const pages: Array<[string, string]> = [
      ["Incidents/View/StateTimeline.tsx", "stateChangeLog"],
      ["Alerts/View/StateTimeline.tsx", "stateChangeLog"],
      ["Monitor/View/StatusTimeline.tsx", "statusChangeLog"],
    ];

    const PASSES_THE_MARKER: RegExp =
      /<TrimmedLogNote\s+isTrimmed=\{isLogTrimmed\}\s+isTrimmedForAge=\{isLogTrimmedForAge\}\s*\/>/;

    for (const [page, column] of pages) {
      const source: string = fs.readFileSync(
        path.join(
          __dirname,
          "..",
          "..",
          "..",
          "..",
          "App",
          "FeatureSet",
          "Dashboard",
          "src",
          "Pages",
          page,
        ),
        "utf8",
      );

      expect({
        page,
        readsTheMarker: source.includes(
          `StoredCheckEvidence.isTrimmedForAge(item["${column}"])`,
        ),
        passesIt: PASSES_THE_MARKER.test(source),
      }).toEqual({ page, readsTheMarker: true, passesIt: true });
    }
  });
});
