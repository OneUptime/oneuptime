import { InstallationHealthLevel } from "../../../Types/InstallationHealth/InstallationHealth";
import {
  readUpgradeReport,
  UpgradeReport,
  UpgradeReportDirection,
  UpgradeReportFinding,
  UpgradeReportStartedBy,
} from "../../../Types/InstallationHealth/UpgradeReport";
import { describe, expect, test } from "@jest/globals";

/*
 * AN UPGRADE'S REPORT, READ FROM ITS ENTRY IN ONEUPTIME HEALTH'S LOG
 * (#12894). What it says and when it is written is the server's:
 * rust/crates/ou-admin/src/upgrade_report.rs, and its tests.
 */

const BEHIND: UpgradeReportFinding = {
  key: "global-probe-behind",
  level: InstallationHealthLevel.Warn,
  title: "A global probe is behind",
};
const SHORT_OF_MEMORY: UpgradeReportFinding = {
  key: "valkey-memory-queue",
  level: InstallationHealthLevel.Fix,
  title: "Valkey is short of memory",
};

const REPORT: UpgradeReport = {
  versionChangeId: "version-change-1",
  fromVersion: "18.4.0",
  toVersion: "18.3.0",
  direction: UpgradeReportDirection.Down,
  startedAt: "2026-12-04T11:40:00.000Z",
  startedBy: UpgradeReportStartedBy.Migrations,
  finishedAt: "2026-12-04T12:00:00.000Z",
  durationMs: 20 * 60 * 1000,
  migrations: ["AddThing1809273000000"],
  migrationCount: 60,
  judgedAt: "2026-12-04T12:20:00.000Z",
  findingsBefore: [SHORT_OF_MEMORY],
  findingsAfter: [BEHIND],
  findingsAppeared: [BEHIND],
  findingsCleared: [SHORT_OF_MEMORY],
  findingsBeforeCount: 1,
  findingsAfterCount: 1,
  findingsAppearedCount: 1,
  findingsClearedCount: 1,
};

describe("an upgrade's report, read from its entry's metadata", () => {
  test("is what the server wrote, and what this page does not know is left out", () => {
    expect(readUpgradeReport(JSON.parse(JSON.stringify(REPORT)))).toEqual(
      REPORT,
    );
    expect(
      readUpgradeReport({
        ...REPORT,
        startedBy: UpgradeReportStartedBy.Backup,
        newerField: true,
      }),
    ).toEqual({ ...REPORT, startedBy: UpgradeReportStartedBy.Backup });
  });

  test("is read with as little as the release and when it started", () => {
    expect(
      readUpgradeReport({
        toVersion: "18.4.0",
        finishedAt: "2026-12-04T12:00:00.000Z",
        direction: "sideways",
        startedBy: "nobody",
        durationMs: -1,
        migrations: ["AddThing1809273000000", 3],
        migrationCount: "many",
        findingsAppeared: [BEHIND, { key: "no title" }, null, "text"],
        findingsAppearedCount: 7.9,
      }),
    ).toEqual({
      versionChangeId: "",
      fromVersion: null,
      toVersion: "18.4.0",
      direction: UpgradeReportDirection.Up,
      startedAt: null,
      startedBy: null,
      finishedAt: "2026-12-04T12:00:00.000Z",
      durationMs: null,
      migrations: ["AddThing1809273000000"],
      migrationCount: 1,
      judgedAt: "",
      findingsBefore: [],
      findingsAfter: [],
      findingsAppeared: [BEHIND],
      findingsCleared: [],
      findingsBeforeCount: 0,
      findingsAfterCount: 0,
      findingsAppearedCount: 7,
      findingsClearedCount: 0,
    });
  });

  test.each([
    [null],
    ["18.4.0"],
    [[REPORT]],
    [{}],
    [{ ...REPORT, toVersion: "" }],
    [{ ...REPORT, finishedAt: null }],
  ])("%j is no report", (metadata: unknown) => {
    expect(readUpgradeReport(metadata)).toBeNull();
  });
});
