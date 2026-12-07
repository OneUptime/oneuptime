import RunLockUnavailableError from "App/FeatureSet/Workers/Utils/RunLockUnavailableError";
import CronRunReport from "App/FeatureSet/Workers/Utils/CronRunReport";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * Four Enterprise jobs took a Valkey they could not reach for "another run
 * holds the lock", and ended every run as completed with nothing done: no
 * backup taken, no audit log entry sent, no marketplace usage reported, no
 * Vercel team invoiced (#13242). Their classes now tell the two apart
 * (BackupScheduler, AuditLogExporter, MarketplaceUsageReporter and
 * VercelMarketplaceBilling, each tested beside it). These tests run each
 * job's run as registered, with its class faked, and pin that what the
 * class could not do fails the run, saying how many and why - and that a
 * run with nothing failed still ends as one that went fine.
 */

type CronRunFunction = (
  deadline?: JobDeadline,
  report?: CronRunReport,
) => Promise<void>;

const mockRuns: Map<string, CronRunFunction> = new Map();

jest.mock("App/FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: (
      name: string,
      _options: Record<string, unknown>,
      runFunction: CronRunFunction,
    ): void => {
      mockRuns.set(name, runFunction);
    },
  };
});

jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    __esModule: true,
    IsBillingEnabled: true,
    IsDevelopment: false,
  };
});

const mockTick: jest.Mock = jest.fn();
const mockExportAll: jest.Mock = jest.fn();
const mockReportAll: jest.Mock = jest.fn();
const mockRunAll: jest.Mock = jest.fn();

jest.mock("../../../Server/Backup/BackupScheduler", () => {
  return {
    __esModule: true,
    backupScheduler: {
      tick: (...args: Array<unknown>): unknown => {
        return mockTick(...args);
      },
    },
  };
});

jest.mock("../../../Server/AuditLogExport/AuditLogExporter", () => {
  return {
    __esModule: true,
    AUDIT_LOG_EXPORT_RUN_BUDGET_IN_MS: 4 * 60 * 1000,
    default: class {
      public exportAll(...args: Array<unknown>): unknown {
        return mockExportAll(...args);
      }
    },
  };
});

jest.mock("../../../Server/CloudMarketplace/MarketplaceUsageReporter", () => {
  return {
    __esModule: true,
    default: {
      reportAll: (...args: Array<unknown>): unknown => {
        return mockReportAll(...args);
      },
    },
  };
});

jest.mock(
  "../../../Server/CloudMarketplace/Vercel/VercelMarketplaceBilling",
  () => {
    return {
      __esModule: true,
      default: {
        runAll: (...args: Array<unknown>): unknown => {
          return mockRunAll(...args);
        },
      },
    };
  },
);

jest.mock("../../../Server/CloudMarketplace/MarketplaceConfig", () => {
  return {
    __esModule: true,
    default: {
      isVercelConfigured: (): boolean => {
        return true;
      },
    },
  };
});

import "../../../Server/Backup/Jobs/RunBackups";
import "../../../Server/AuditLogExport/Jobs/ExportAuditLogs";
import "../../../Server/CloudMarketplace/Jobs/ReportMarketplaceUsage";
import "../../../Server/CloudMarketplace/Jobs/BillVercelMarketplace";
import logger from "Common/Server/Utils/Logger";

const VALKEY_DOWN: Error = new Error("Redis client is not connected");

// Runs the job as RunCron would, and answers the report it handed the run.
async function run(jobName: string): Promise<CronRunReport> {
  const runFunction: CronRunFunction | undefined = mockRuns.get(jobName);

  expect(runFunction).toBeDefined();

  const report: CronRunReport = new CronRunReport();
  await runFunction!(JobDeadline.none(), report);

  return report;
}

describe("an Enterprise job whose lock Valkey could not be asked for fails its run", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("Backup:RunBackups: the tick's error fails the run", async () => {
    const failure: RunLockUnavailableError = new RunLockUnavailableError({
      jobName: "Backup:RunBackups",
      lock: "the backup lock",
      error: VALKEY_DOWN,
    });

    mockTick.mockRejectedValue(failure);

    await expect(run("Backup:RunBackups")).rejects.toBe(failure);
  });

  test("AuditLogExport:ExportAuditLogs: the exports that could not be sent fail the run, saying how many and why", async () => {
    mockExportAll.mockResolvedValue({
      skipped: "",
      exports: [{}, {}],
      failed: 1,
      firstError: new RunLockUnavailableError({
        lock: "the lock of audit log export e1",
        left: "it was not sent this run",
        error: VALKEY_DOWN,
      }),
    });

    const report: CronRunReport = await run("AuditLogExport:ExportAuditLogs");

    expect(report.getFailure()?.message).toBe(
      "1 of 3 audit log exports failed, the first: could not take the lock of audit log export e1 in Valkey, so it was not sent this run: Redis client is not connected",
    );
  });

  test("Marketplace:ReportUsage: the purchases whose usage was not reported fail the run, saying how many and why", async () => {
    mockReportAll.mockResolvedValue({
      started: 3,
      failed: 3,
      firstError: new RunLockUnavailableError({
        lock: "the report lock of purchase p1",
        left: "its usage was not reported",
        error: VALKEY_DOWN,
      }),
    });

    const report: CronRunReport = await run("Marketplace:ReportUsage");

    expect(report.getFailure()?.message).toBe(
      "3 of 3 purchases failed, the first: could not take the report lock of purchase p1 in Valkey, so its usage was not reported: Redis client is not connected",
    );
  });

  test("Marketplace:VercelBilling: the teams that were not billed fail the run, saying how many and why", async () => {
    mockRunAll.mockResolvedValue({
      started: 2,
      failed: 1,
      firstError: new RunLockUnavailableError({
        lock: "the billing lock of Vercel installation icfg_1",
        left: "it was not billed this run",
        error: VALKEY_DOWN,
      }),
    });

    const report: CronRunReport = await run("Marketplace:VercelBilling");

    expect(report.getFailure()?.message).toBe(
      "1 of 2 Vercel installations failed, the first: could not take the billing lock of Vercel installation icfg_1 in Valkey, so it was not billed this run: Redis client is not connected",
    );
  });

  test("a run with nothing failed - a lock another run holds is skipped, not failed - ends as one that went fine", async () => {
    mockTick.mockResolvedValue(undefined);
    mockExportAll.mockResolvedValue({
      skipped: "",
      exports: [{ skipped: "locked" }],
      failed: 0,
      firstError: undefined,
    });
    mockReportAll.mockResolvedValue({
      started: 2,
      failed: 0,
      firstError: undefined,
    });
    mockRunAll.mockResolvedValue({
      started: 1,
      failed: 0,
      firstError: undefined,
    });

    for (const jobName of [
      "Backup:RunBackups",
      "AuditLogExport:ExportAuditLogs",
      "Marketplace:ReportUsage",
      "Marketplace:VercelBilling",
    ]) {
      expect((await run(jobName)).hasFailed()).toBe(false);
    }
  });
});
