import SecurityCasePriority from "../../../../../Models/DatabaseModels/SecurityCasePriority";
import SecurityCaseDefaultValues from "../../../../../Server/Utils/SecurityCase/SecurityCaseDefaultValues";
import {
  ALERT_SEVERITY_CHANGE_MARKER,
  ERASED_CASE_PRIORITY_LINE_START,
  INCIDENT_SEVERITY_CHANGE_MARKER,
  createdSeverityLine,
  erasedCasePriorityMarkdown,
  erasedSeverityMarkdown,
  getPriorityOfSeverities,
  getStatedConfidenceBand,
  isPriorityChangeNobodyChose,
  isSevereBand,
} from "../../../../../Server/Utils/SecurityEvent/UserVault/SecurityUserErasureRederive";
import ObjectID from "../../../../../Types/ObjectID";
import OcsfSeverity from "../../../../../Types/SecurityEvent/OcsfSeverity";
import {
  ERASED_THREAT_INTEL_SEVERITY,
  ocsfSeverityForConfidence,
} from "../../../../../Types/SecurityEvent/ThreatIntelConstants";
import { priorityChangedMarkdown } from "../../../../../Utils/SecurityCase/SecurityCaseMarkdown";
import {
  DEFAULT_SECURITY_CASE_PRIORITIES,
  DefaultSecurityCasePriority,
} from "../../../../../Utils/SecurityCase/SecurityCasePriorities";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * What an erased threat intel match's score decided besides its finding
 * (#11535), worked out again where nobody set it by hand: the rules, as
 * plain code. SecurityUserErasurePostgres.test.ts runs them on a real
 * Postgres.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11535000-0000-4000-8000-000000000001",
);

const SERVICES: string = path.resolve(
  __dirname,
  "../../../../../Server/Services",
);

function priorities(): Array<SecurityCasePriority> {
  return DEFAULT_SECURITY_CASE_PRIORITIES.map(
    (value: DefaultSecurityCasePriority, index: number) => {
      const priority: SecurityCasePriority =
        SecurityCaseDefaultValues.buildPriority(PROJECT_ID, value);

      priority._id = `11535000-0000-4000-8000-00000000010${index}`;
      return priority;
    },
  );
}

function nameOf(priority: SecurityCasePriority | null): string {
  return priority?.name || "";
}

describe("which changes of a case's priority nobody chose", () => {
  test("a detection raising it, as SecurityCaseService writes it, is nobody's choice", () => {
    expect(
      isPriorityChangeNobodyChose({
        markdown: priorityChangedMarkdown({
          from: "High",
          to: "Critical",
        }).toString(),
      }),
    ).toBe(true);
  });

  test("a person's change, a playbook's and OneUptime AI's are theirs", () => {
    const markdown: string = priorityChangedMarkdown({
      from: "High",
      to: "Critical",
    }).toString();

    expect(isPriorityChangeNobodyChose({ userId: "a-person", markdown })).toBe(
      false,
    );
    expect(
      isPriorityChangeNobodyChose({
        markdown: priorityChangedMarkdown({
          from: "High",
          to: "Critical",
          playbookName: "Escalate VIPs",
        }).toString(),
      }),
    ).toBe(false);
    expect(
      isPriorityChangeNobodyChose({
        markdown: priorityChangedMarkdown({
          from: "High",
          to: "Critical",
          aiName: "OneUptime AI",
        }).toString(),
      }),
    ).toBe(false);
  });

  test("an erasure's own line is nobody's choice, so a second erasure in the case works it out again", () => {
    expect(
      isPriorityChangeNobodyChose({
        markdown: erasedCasePriorityMarkdown({ priorityName: "Medium" }),
      }),
    ).toBe(true);
    expect(
      erasedCasePriorityMarkdown({ priorityName: "Medium" }).startsWith(
        ERASED_CASE_PRIORITY_LINE_START,
      ),
    ).toBe(true);
  });

  test("anything else on the line is somebody's", () => {
    for (const markdown of [
      "",
      "Priority set by hand.",
      "🚩 Priority changed from **High** to **Critical** by Ana.",
    ]) {
      expect([markdown, isPriorityChangeNobodyChose({ markdown })]).toEqual([
        markdown,
        false,
      ]);
    }
  });
});

describe("the priority a case's detections give", () => {
  test("the most urgent their severities open a case at", () => {
    const list: Array<SecurityCasePriority> = priorities();

    expect(nameOf(getPriorityOfSeverities(list, [OcsfSeverity.Critical]))).toBe(
      "Critical",
    );
    expect(
      nameOf(
        getPriorityOfSeverities(list, [
          OcsfSeverity.Low,
          OcsfSeverity.High,
          OcsfSeverity.Medium,
        ]),
      ),
    ).toBe("High");
    // An erased match's severity alone: the priority of a match with no score.
    expect(
      nameOf(getPriorityOfSeverities(list, [ERASED_THREAT_INTEL_SEVERITY])),
    ).toBe("Medium");
  });

  test("none for no detections, or a project with no priorities", () => {
    expect(getPriorityOfSeverities(priorities(), [])).toBeNull();
    expect(getPriorityOfSeverities([], [OcsfSeverity.Critical])).toBeNull();
  });
});

describe("the band a description's score was", () => {
  test("read from the confidence the indicator's line states, as the matcher bands it", () => {
    for (const confidence of [95, 75, 45, 20]) {
      expect(
        getStatedConfidenceBand(
          `Indicator alice@example.com (email-addr, confidence ${confidence}) matched 2 security events.`,
        ),
      ).toBe(ocsfSeverityForConfidence(confidence));
    }
  });

  test("none where no score is stated: an unscored indicator, or one an erasure took out", () => {
    expect(
      getStatedConfidenceBand(
        "Indicator alice@example.com (email-addr) matched 2 security events.",
      ),
    ).toBeNull();
    expect(getStatedConfidenceBand(null)).toBeNull();
    expect(getStatedConfidenceBand("")).toBeNull();
  });

  test("Critical and High take a project's most severe severity, as the matcher picks", () => {
    expect(isSevereBand(OcsfSeverity.Critical)).toBe(true);
    expect(isSevereBand(OcsfSeverity.High)).toBe(true);
    expect(isSevereBand(OcsfSeverity.Medium)).toBe(false);
    expect(isSevereBand(ERASED_THREAT_INTEL_SEVERITY)).toBe(false);
  });
});

describe("what the lines say", () => {
  test("a case's line names the priority it takes, never the one it had", () => {
    const line: string = erasedCasePriorityMarkdown({ priorityName: "Medium" });

    expect(line).toContain("**Medium**");
    expect(line).toContain("erased from Security Events on request");
    expect(line).not.toMatch(/Critical|High|confidence \d/);
  });

  test("an alert's and an incident's line names the severity it takes, and that nobody was notified", () => {
    for (const record of ["alert", "incident"] as const) {
      const line: string = erasedSeverityMarkdown({
        severityName: "Medium",
        record,
      });

      expect(line).toContain("**Medium**");
      expect(line).toContain(`this ${record}`);
      expect(line).toContain("Nobody was notified.");
      expect(line).not.toMatch(/Critical|confidence \d/);
    }
  });

  test("a name with Markdown in it is written as text", () => {
    expect(erasedCasePriorityMarkdown({ priorityName: "P1 *now*" })).toContain(
      "P1 \\*now\\*",
    );
  });
});

/*
 * The words the erasure finds in what AlertService and IncidentService
 * wrote: the line that announced a record with its severity, and the block
 * a change of severity adds to the record's feed. Should either service
 * word them otherwise, an erasure would no longer find them: these fail
 * first.
 */
describe("the services' own words, as the erasure finds them", () => {
  const alertService: string = fs.readFileSync(
    path.join(SERVICES, "AlertService.ts"),
    "utf8",
  );
  const incidentService: string = fs.readFileSync(
    path.join(SERVICES, "IncidentService.ts"),
    "utf8",
  );

  test("the line that announces an alert or an incident names its severity as createdSeverityLine writes it", () => {
    expect(alertService).toContain(
      "mdText`⚠️ **Severity**: ${alert.alertSeverity.name} \\n\\n`",
    );
    expect(incidentService).toContain(
      "mdText`⚠️ **Severity**: ${incident.incidentSeverity.name} \\n\\n`",
    );
    expect(createdSeverityLine("Critical")).toBe(
      "⚠️ **Severity**: Critical \n\n",
    );
  });

  test("a change of an alert's or an incident's severity is marked as the erasure looks for it", () => {
    expect(alertService).toContain(`${ALERT_SEVERITY_CHANGE_MARKER}:`);
    expect(incidentService).toContain(`${INCIDENT_SEVERITY_CHANGE_MARKER}:`);
  });
});
