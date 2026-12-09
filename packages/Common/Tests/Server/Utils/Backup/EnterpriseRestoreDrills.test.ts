import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import EnterpriseFeature from "../../../../Server/Enterprise/EnterpriseFeature";
import BackupRunService from "../../../../Server/Services/BackupRunService";
import BackupSettingService from "../../../../Server/Services/BackupSettingService";
import EnterpriseRestoreDrills from "../../../../Server/Utils/Backup/EnterpriseRestoreDrills";
import { BackupRestoreChecks } from "../../../../Types/Backup/BackupRestoreChecks";
import {
  BackupRunKind,
  BackupRunStatus,
  BackupRunTrigger,
} from "../../../../Types/Backup/BackupRunTypes";
import ObjectID from "../../../../Types/ObjectID";
import {
  installFakeEnterpriseModuleWithFeatures,
  uninstallEnterpriseModule,
} from "../../Enterprise/FakeEnterpriseModule";
import {
  InMemoryTable,
  StoredRow,
  useInMemoryTable,
} from "../../TestingUtils/InMemoryRepository";

/*
 * A self-hosted server, whose license says which Enterprise features run:
 * not whatever config.env says of billing, which Common Test's
 * test-setup.sh turns on, and on OneUptime's cloud every feature is on
 * (EnterpriseEdition.isFeatureActive).
 */
jest.mock("../../../../Server/EnvironmentConfig", () => {
  return {
    __esModule: true,
    ...(jest.requireActual("../../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

/*
 * WHAT THE ENTERPRISE EDITION'S RESTORE DRILLS PROVED (#12907), as the
 * setup checklist reads it: whether drills run weekly, when the first one
 * finished, the newest that passed with how long its restores took, and a
 * drill since that failed. Cancelled drills prove nothing either way.
 */

const SETTING_ID: string = "4ba7b811-9dad-41d1-80b4-00c04fd43101";

function settingRow(overrides: StoredRow = {}): StoredRow {
  return {
    _id: SETTING_ID,
    isEnabled: true,
    isDrillEnabled: true,
    version: 1,
    ...overrides,
  };
}

function drillRow(data: {
  status: BackupRunStatus;
  finishedAt: string;
  restoreSeconds?: number | undefined;
  couldNotRun?: boolean | undefined;
}): StoredRow {
  return {
    _id: ObjectID.generate().toString(),
    kind: BackupRunKind.Drill,
    trigger: BackupRunTrigger.Scheduled,
    status: data.status,
    finishedAt: new Date(data.finishedAt),
    runnerState: {
      ...(data.restoreSeconds === undefined
        ? {}
        : { restoreSeconds: data.restoreSeconds }),
      ...(data.couldNotRun ? { couldNotRun: true } : {}),
    },
    version: 1,
  };
}

describe("what the restore drills proved", () => {
  let settings: InMemoryTable;
  let runs: InMemoryTable;

  beforeEach(() => {
    installFakeEnterpriseModuleWithFeatures([EnterpriseFeature.Backups]);
    settings = useInMemoryTable(BackupSettingService, [settingRow()]);
    runs = useInMemoryTable(BackupRunService, []);
  });

  afterEach(() => {
    jest.restoreAllMocks();
    uninstallEnterpriseModule();
  });

  test("the newest pass with how long its restores took, a failure since, and when the first drill finished", async () => {
    runs.rows.push(
      drillRow({
        status: BackupRunStatus.Succeeded,
        finishedAt: "2026-11-15T02:10:00.000Z",
        restoreSeconds: 300,
      }),
      drillRow({
        status: BackupRunStatus.Succeeded,
        finishedAt: "2026-11-22T02:12:00.000Z",
        restoreSeconds: 412,
      }),
      drillRow({
        status: BackupRunStatus.Failed,
        finishedAt: "2026-11-29T02:03:00.000Z",
      }),
      // A cancelled drill proved nothing either way.
      drillRow({
        status: BackupRunStatus.Cancelled,
        finishedAt: "2026-11-30T02:03:00.000Z",
      }),
      // A backup is not a drill.
      {
        _id: ObjectID.generate().toString(),
        kind: BackupRunKind.Backup,
        status: BackupRunStatus.Succeeded,
        finishedAt: new Date("2026-12-01T02:05:00.000Z"),
        version: 1,
      },
    );

    expect(await EnterpriseRestoreDrills.read()).toEqual({
      isScheduled: true,
      firstAt: "2026-11-15T02:10:00.000Z",
      passed: { at: "2026-11-22T02:12:00.000Z", restoreSeconds: 412 },
      notPassed: { at: "2026-11-29T02:03:00.000Z", couldNotRun: false },
    } as BackupRestoreChecks);
  });

  test("a drill since the pass that could not run - OneUptime restarted while it ran - is said as one that could not run, not as a backup that did not restore", async () => {
    runs.rows.push(
      drillRow({
        status: BackupRunStatus.Succeeded,
        finishedAt: "2026-11-22T02:12:00.000Z",
        restoreSeconds: 412,
      }),
      drillRow({
        status: BackupRunStatus.Failed,
        finishedAt: "2026-11-29T02:03:00.000Z",
        couldNotRun: true,
      }),
    );

    expect((await EnterpriseRestoreDrills.read())?.notPassed).toEqual({
      at: "2026-11-29T02:03:00.000Z",
      couldNotRun: true,
    });
  });

  test("a failure before the newest pass is history: not said", async () => {
    runs.rows.push(
      drillRow({
        status: BackupRunStatus.Failed,
        finishedAt: "2026-11-15T02:03:00.000Z",
      }),
      drillRow({
        status: BackupRunStatus.Succeeded,
        finishedAt: "2026-11-22T02:12:00.000Z",
      }),
    );

    expect(await EnterpriseRestoreDrills.read()).toEqual({
      isScheduled: true,
      firstAt: "2026-11-15T02:03:00.000Z",
      passed: { at: "2026-11-22T02:12:00.000Z", restoreSeconds: null },
      notPassed: null,
    } as BackupRestoreChecks);
  });

  test("drills on and none run yet: scheduled, with nothing proved", async () => {
    expect(await EnterpriseRestoreDrills.read()).toEqual({
      isScheduled: true,
      firstAt: null,
      passed: null,
      notPassed: null,
    } as BackupRestoreChecks);
  });

  test("not scheduled while drills or backups are off, or the license does not include backups; what ran is still said", async () => {
    runs.rows.push(
      drillRow({
        status: BackupRunStatus.Succeeded,
        finishedAt: "2026-11-22T02:12:00.000Z",
        restoreSeconds: 412,
      }),
    );

    for (const overrides of [
      { isDrillEnabled: false },
      { isDrillEnabled: null },
      { isEnabled: false },
    ]) {
      settings.rows[0] = settingRow(overrides);

      expect((await EnterpriseRestoreDrills.read())?.isScheduled).toBe(false);
    }

    settings.rows[0] = settingRow();
    installFakeEnterpriseModuleWithFeatures([]);

    expect(await EnterpriseRestoreDrills.read()).toEqual({
      isScheduled: false,
      firstAt: "2026-11-22T02:12:00.000Z",
      passed: { at: "2026-11-22T02:12:00.000Z", restoreSeconds: 412 },
      notPassed: null,
    } as BackupRestoreChecks);
  });

  test("none: drills off and none ran, backups not set up, or the Community Edition", async () => {
    settings.rows[0] = settingRow({ isDrillEnabled: false });
    expect(await EnterpriseRestoreDrills.read()).toBeNull();

    settings.rows.length = 0;
    expect(await EnterpriseRestoreDrills.read()).toBeNull();

    settings.rows.push(settingRow());
    uninstallEnterpriseModule();
    expect(await EnterpriseRestoreDrills.read()).toBeNull();
  });
});
