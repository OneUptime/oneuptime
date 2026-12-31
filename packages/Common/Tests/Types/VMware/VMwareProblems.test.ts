import {
  VMwareProblem,
  VMwareProblemReport,
  VMwareProblemSeverity,
  VMwareProblemType,
  readVMwareProblemReport,
  readVMwareProblems,
} from "../../../Types/VMware/VMwareProblems";
import { describe, expect, test } from "@jest/globals";

/*
 * What a row of the VMware inventory tells of vCenter's own problems on its
 * object (#21623): every page and every list reads it here, whichever of a
 * probe, the VMware agent or an earlier one of either wrote the row.
 */

// As ingest writes an entry (rust/crates/ou-telemetry/src/inventory/vmware.rs).
function entry(fields: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    type: "alarm",
    severity: "critical",
    name: "Host hardware power status",
    startedAt: "2026-11-02T09:15:00.000Z",
    isAcknowledged: false,
    systemName: "alarm.HardwarePowerStatus",
    ...fields,
  };
}

function namesOf(problems: Array<VMwareProblem>): Array<string> {
  return problems.map((problem: VMwareProblem): string => {
    return problem.name;
  });
}

describe("the problems a row holds", () => {
  test("an alarm and a configuration issue, each as ingest wrote it", () => {
    expect(
      readVMwareProblems([
        entry(),
        entry({
          type: "configuration-issue",
          severity: "warning",
          name: "SSH for the host has been enabled",
          startedAt: null,
          systemName: null,
        }),
      ]),
    ).toEqual([
      {
        type: VMwareProblemType.Alarm,
        severity: VMwareProblemSeverity.Critical,
        name: "Host hardware power status",
        startedAt: new Date("2026-11-02T09:15:00.000Z"),
        isAcknowledged: false,
        systemName: "alarm.HardwarePowerStatus",
      },
      {
        type: VMwareProblemType.ConfigurationIssue,
        severity: VMwareProblemSeverity.Warning,
        name: "SSH for the host has been enabled",
        startedAt: null,
        isAcknowledged: false,
        systemName: null,
      },
    ]);
  });

  test("the worst first: critical, an alarm, one nobody acknowledged, the one that began last", () => {
    expect(
      namesOf(
        readVMwareProblems([
          entry({ name: "issue", type: "configuration-issue" }),
          entry({ name: "a warning", severity: "warning" }),
          entry({ name: "acknowledged", isAcknowledged: true }),
          entry({ name: "older", startedAt: "2026-11-01T09:15:00.000Z" }),
          entry({ name: "newest", startedAt: "2026-11-02T11:00:00.000Z" }),
          entry({ name: "no date", startedAt: null }),
        ]),
      ),
    ).toEqual([
      "newest",
      "older",
      "no date",
      "acknowledged",
      "issue",
      "a warning",
    ]);
  });

  test("a list that arrives as text is read; whatever is no problem is left out", () => {
    expect(namesOf(readVMwareProblems(JSON.stringify([entry()])))).toEqual([
      "Host hardware power status",
    ]);
    expect(
      readVMwareProblems([
        null,
        "alarm",
        [entry()],
        entry({ name: "  " }),
        entry({ severity: "red" }),
        entry({ type: "event" }),
      ]),
    ).toEqual([]);
    for (const nothing of [null, undefined, "", "not json", 3, {}]) {
      expect(readVMwareProblems(nothing)).toEqual([]);
    }
  });

  test("a date nobody can read is no date, and only true is acknowledged", () => {
    const problem: VMwareProblem = readVMwareProblems([
      entry({ startedAt: "yesterday", isAcknowledged: "yes" }),
    ])[0]!;
    expect(problem.startedAt).toBeNull();
    expect(problem.isAcknowledged).toBe(false);
  });
});

describe("what a row tells", () => {
  test("a probe's row: each problem by name, and how many", () => {
    const report: VMwareProblemReport = readVMwareProblemReport({
      criticalProblemCount: 1,
      warningProblemCount: 1,
      problems: [
        entry({ name: "SSH", severity: "warning" }),
        entry({ name: "Power" }),
      ],
    })!;
    expect(report.criticalCount).toBe(1);
    expect(report.warningCount).toBe(1);
    expect(namesOf(report.problems!)).toEqual(["Power", "SSH"]);
  });

  test("the row keeps the worst of very many: the counts are of all", () => {
    const report: VMwareProblemReport = readVMwareProblemReport({
      criticalProblemCount: 2,
      warningProblemCount: 70,
      problems: [entry(), entry({ name: "Second" })],
    })!;
    expect([report.criticalCount, report.warningCount]).toEqual([2, 70]);
    expect(report.problems).toHaveLength(2);
  });

  test("an agent's row: how many, never which", () => {
    expect(
      readVMwareProblemReport({
        criticalProblemCount: 1,
        warningProblemCount: 0,
        problems: null,
      }),
    ).toEqual({ criticalCount: 1, warningCount: 0, problems: null });
  });

  test("a row told that nothing is wrong has nothing to name", () => {
    for (const problems of [null, []]) {
      expect(
        readVMwareProblemReport({
          criticalProblemCount: 0,
          warningProblemCount: "0",
          problems: problems,
        }),
      ).toEqual({ criticalCount: 0, warningCount: 0, problems: [] });
    }
  });

  test("a row from an earlier agent or probe tells nothing: that is no 0", () => {
    expect(readVMwareProblemReport({})).toBeNull();
    expect(
      readVMwareProblemReport({
        criticalProblemCount: null,
        warningProblemCount: null,
        problems: null,
      }),
    ).toBeNull();
  });
});
