import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "Common/Models/DatabaseModels/InstanceHealthLog";
import InstanceHealthFindingPeriodService from "Common/Server/Services/InstanceHealthFindingPeriodService";
import InstanceHealthLogService from "Common/Server/Services/InstanceHealthLogService";
import MailService from "Common/Server/Services/MailService";
import type { DatabaseSource } from "Common/Server/Infrastructure/PostgresDatabase";
import CreateBy from "Common/Server/Types/Database/CreateBy";
import * as InstanceChangeReader from "Common/Server/Utils/InstanceHealth/InstanceChangeReader";
import logger from "Common/Server/Utils/Logger";
import MasterAdminRecipients from "Common/Server/Utils/ServerAlerts/MasterAdminRecipients";
import { InstallationHealthLevel } from "Common/Types/InstallationHealth/InstallationHealth";
import {
  InstanceChange,
  InstanceChangeKind,
} from "Common/Types/InstallationHealth/InstanceChanges";
import {
  UpgradeReport,
  UpgradeReportStartedBy,
} from "Common/Types/InstallationHealth/UpgradeReport";
import ObjectID from "Common/Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
});

import {
  getUpgradeReportEmailHtml,
  readUpgradeStarts,
  recordUpgradeReports,
} from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/RecordUpgradeReports";

/*
 * THE UPGRADE REPORT (#12894): once a new release has run for 15 minutes,
 * the Workers write one Upgrade entry in the instance health log for its
 * version change - from what the server keeps anyway - and email master
 * admins. Never twice for one version change.
 */

const MINUTE: number = 60 * 1000;
const CHANGED_AT: Date = new Date("2026-12-04T12:00:00.000Z");
const NOW: Date = new Date(CHANGED_AT.getTime() + 20 * MINUTE);

const versionChange: InstanceChange = {
  id: "version-change-1",
  kind: InstanceChangeKind.VersionChanged,
  at: CHANGED_AT.toISOString(),
  appVersion: "18.4.0",
  role: null,
  hostname: null,
  fromVersion: "18.3.0",
  fields: [],
  actorUserId: null,
  actorName: null,
  credential: null,
  migrations: [],
  migrationCount: 0,
  summary: "Version changed from 18.3.0 to 18.4.0.",
};

const migrationsRan: InstanceChange = {
  ...versionChange,
  id: "migrations-1",
  kind: InstanceChangeKind.MigrationsRan,
  at: new Date(CHANGED_AT.getTime() - 2 * MINUTE).toISOString(),
  fromVersion: null,
  migrations: ["AddThing1809273000000"],
  migrationCount: 1,
};

// A data source that answers each query the job reads by what it reads.
const fakeDataSource: (rows: {
  runs?: Array<Record<string, unknown>>;
  backups?: Array<Record<string, unknown>>;
  reported?: Array<Record<string, unknown>>;
  fails?: boolean;
}) => DatabaseSource = (rows: {
  runs?: Array<Record<string, unknown>>;
  backups?: Array<Record<string, unknown>>;
  reported?: Array<Record<string, unknown>>;
  fails?: boolean;
}): DatabaseSource => {
  return {
    isInitialized: true,
    query: async (query: string): Promise<unknown> => {
      if (rows.fails) {
        throw new Error('relation "BackupRun" does not exist');
      }

      if (query.includes('FROM "MigrationRun"')) {
        return rows.runs || [];
      }

      if (query.includes('FROM "BackupRun"')) {
        return rows.backups || [];
      }

      if (query.includes('FROM "InstanceHealthLog"')) {
        return rows.reported || [];
      }

      return [];
    },
  } as unknown as DatabaseSource;
};

describe("recordUpgradeReports", () => {
  let createSpy: SpyInstance<typeof InstanceHealthLogService.create>;
  let mailSpy: SpyInstance<typeof MailService.sendMail>;

  beforeEach(() => {
    jest.spyOn(logger, "info").mockImplementation((): void => {});
    jest.spyOn(logger, "warn").mockImplementation((): void => {});
    jest.spyOn(logger, "error").mockImplementation((): void => {});
    jest
      .spyOn(InstanceChangeReader, "readInstanceChanges")
      .mockResolvedValue([versionChange, migrationsRan]);
    jest
      .spyOn(InstanceHealthFindingPeriodService, "readPeriods")
      .mockResolvedValue([]);
    createSpy = jest
      .spyOn(InstanceHealthLogService, "create")
      .mockImplementation(
        async (
          createBy: CreateBy<InstanceHealthLog>,
        ): Promise<InstanceHealthLog> => {
          createBy.data.id = new ObjectID("created-log");
          return createBy.data;
        },
      );
    jest
      .spyOn(MasterAdminRecipients, "readMasterAdmins")
      .mockResolvedValue([
        { id: new ObjectID("admin-1"), email: "admin@example.com" },
      ] as never);
    mailSpy = jest.spyOn(MailService, "sendMail").mockResolvedValue({
      isSuccess: (): boolean => {
        return true;
      },
    } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("writes one Upgrade entry for a version change that has settled, and emails master admins", async () => {
    const written: number = await recordUpgradeReports({
      now: NOW,
      dataSource: fakeDataSource({
        runs: [
          {
            appVersion: "18.4.0",
            startedAt: new Date(CHANGED_AT.getTime() - 6 * MINUTE),
          },
        ],
        backups: [
          {
            toVersion: "18.4.0",
            createdAt: new Date(CHANGED_AT.getTime() - 9 * MINUTE),
          },
        ],
      }),
    });

    expect(written).toBe(1);
    expect(createSpy).toHaveBeenCalledTimes(1);

    const log: InstanceHealthLog = createSpy.mock.calls[0]![0].data;
    const report: UpgradeReport = log.metadata as unknown as UpgradeReport;

    expect(log.eventType).toBe(InstanceHealthLogEventType.Upgrade);
    expect(log.status).toBe(InstanceHealthLogStatus.Succeeded);
    expect(log.message).toBe(
      "OneUptime upgraded from 18.3.0 to 18.4.0. It took 9 minutes, from the backup taken before it to 18.4.0 starting. It applied 1 schema migration. Nothing needed attention in OneUptime Health before it or after it.",
    );
    expect(report.versionChangeId).toBe("version-change-1");
    expect(report.startedBy).toBe(UpgradeReportStartedBy.Backup);
    expect(report.migrations).toEqual(["AddThing1809273000000"]);

    expect(mailSpy).toHaveBeenCalledTimes(1);
    expect(mailSpy.mock.calls[0]![0]).toMatchObject({
      toEmail: "admin@example.com",
      subject: "OneUptime upgraded from 18.3.0 to 18.4.0",
    });
  });

  test("writes none for a version change already reported", async () => {
    const written: number = await recordUpgradeReports({
      now: NOW,
      dataSource: fakeDataSource({
        reported: [{ versionChangeId: "version-change-1" }],
      }),
    });

    expect(written).toBe(0);
    expect(createSpy).not.toHaveBeenCalled();
    expect(mailSpy).not.toHaveBeenCalled();
  });

  test("writes none before the new release has run for 15 minutes", async () => {
    const written: number = await recordUpgradeReports({
      now: new Date(CHANGED_AT.getTime() + 10 * MINUTE),
      dataSource: fakeDataSource({}),
    });

    expect(written).toBe(0);
    expect(createSpy).not.toHaveBeenCalled();
  });

  test("is Partial when something to fix came with the upgrade", async () => {
    jest
      .spyOn(InstanceHealthFindingPeriodService, "readPeriods")
      .mockResolvedValue([
        {
          findingKey: "global-probe-behind-1",
          kind: "global-probe-behind",
          level: InstallationHealthLevel.Fix,
          lastLevel: InstallationHealthLevel.Fix,
          openedAt: new Date(CHANGED_AT.getTime() + 5 * MINUTE).toISOString(),
          lastSeenAt: NOW.toISOString(),
          clearedAt: null,
          closedAt: null,
          checkCount: 3,
          finding: {
            id: "global-probe-behind",
            level: InstallationHealthLevel.Fix,
            title: "A global probe is behind",
            words: "",
            fix: null,
            values: {},
            adminPath: null,
            guidePath: null,
            sentence: "",
            fixSentence: null,
          },
          worstFinding: {
            id: "global-probe-behind",
            level: InstallationHealthLevel.Fix,
            title: "A global probe is behind",
            words: "",
            fix: null,
            values: {},
            adminPath: null,
            guidePath: null,
            sentence: "",
            fixSentence: null,
          },
        },
      ]);

    await recordUpgradeReports({ now: NOW, dataSource: fakeDataSource({}) });

    const log: InstanceHealthLog = createSpy.mock.calls[0]![0].data;

    expect(log.status).toBe(InstanceHealthLogStatus.Partial);
    expect(log.message).toContain(
      "New in OneUptime Health since the upgrade: A global probe is behind.",
    );
  });

  test("still writes the entry when the email cannot be sent", async () => {
    mailSpy.mockRejectedValue(new Error("SMTP is down"));

    const written: number = await recordUpgradeReports({
      now: NOW,
      dataSource: fakeDataSource({}),
    });

    expect(written).toBe(1);
    expect(createSpy).toHaveBeenCalledTimes(1);
  });
});

describe("readUpgradeStarts", () => {
  test("reads the runs of migrations and the backups taken before upgrades", async () => {
    expect(
      await readUpgradeStarts({
        dataSource: fakeDataSource({
          runs: [{ appVersion: "18.4.0", startedAt: CHANGED_AT }],
          backups: [{ toVersion: "18.4.0", createdAt: CHANGED_AT }],
        }),
        from: new Date(0),
        to: NOW,
      }),
    ).toEqual([
      {
        toVersion: "18.4.0",
        at: CHANGED_AT.toISOString(),
        startedBy: UpgradeReportStartedBy.Migrations,
      },
      {
        toVersion: "18.4.0",
        at: CHANGED_AT.toISOString(),
        startedBy: UpgradeReportStartedBy.Backup,
      },
    ]);
  });

  test("reads none where a table is not there, and says so", async () => {
    const warn: SpyInstance<typeof logger.warn> = jest
      .spyOn(logger, "warn")
      .mockImplementation((): void => {});

    expect(
      await readUpgradeStarts({
        dataSource: fakeDataSource({ fails: true }),
        from: new Date(0),
        to: NOW,
      }),
    ).toEqual([]);
    expect(warn).toHaveBeenCalled();
    jest.restoreAllMocks();
  });
});

describe("the email", () => {
  test("says the report, then links to the log", () => {
    expect(
      getUpgradeReportEmailHtml({
        report: {
          versionChangeId: "v",
          fromVersion: "18.3.0",
          toVersion: "18.4.0",
          direction: "up",
          startedAt: null,
          startedBy: null,
          finishedAt: CHANGED_AT.toISOString(),
          durationMs: null,
          migrations: [],
          migrationCount: 0,
          judgedAt: NOW.toISOString(),
          findingsBefore: [],
          findingsAfter: [],
          findingsAppeared: [],
          findingsCleared: [],
          findingsBeforeCount: 0,
          findingsAfterCount: 0,
          findingsAppearedCount: 0,
          findingsClearedCount: 0,
        } as UpgradeReport,
        link: "https://oneuptime.example.com/admin/health/instance-logs",
      }),
    ).toBe(
      'OneUptime upgraded from 18.3.0 to 18.4.0. It applied no schema migration. Nothing needed attention in OneUptime Health before it or after it. <br/> <br/> <a href="https://oneuptime.example.com/admin/health/instance-logs">https://oneuptime.example.com/admin/health/instance-logs</a>',
    );
  });
});
