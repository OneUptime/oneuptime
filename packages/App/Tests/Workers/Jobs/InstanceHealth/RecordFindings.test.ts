import OneUptimeDate from "Common/Types/Date";
import {
  InstallationHealthAnswer,
  InstallationHealthFacts,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { InstallationHealthRecordedCheck } from "Common/Types/InstallationHealth/InstallationHealthHistory";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import logger from "Common/Server/Utils/Logger";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import fs from "fs";
import nodePath from "path";

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
});

jest.mock("../../../../API/AdminHealth", () => {
  return {
    __esModule: true,
    getInstallationHealthFacts: jest.fn(),
  };
});

jest.mock(
  "Common/Server/Utils/InstanceHealth/InstallationHealthHistory",
  () => {
    return {
      __esModule: true,
      recordInstallationHealthCheck: jest.fn(),
      pruneInstallationHealthHistory: jest.fn(),
    };
  },
);

jest.mock(
  "Common/Server/Utils/InstanceHealth/StoredInstallationHealthAnswer",
  () => {
    return {
      __esModule: true,
      storeInstallationHealthAnswer: jest.fn(),
    };
  },
);

// The upgrade reports have their own suite (RecordUpgradeReports.test.ts).
jest.mock(
  "../../../../FeatureSet/Workers/Jobs/InstanceHealth/RecordUpgradeReports",
  () => {
    return {
      __esModule: true,
      recordUpgradeReports: jest.fn(),
    };
  },
);

import RunCron from "../../../../FeatureSet/Workers/Utils/Cron";
import { getInstallationHealthFacts } from "../../../../API/AdminHealth";
import {
  pruneInstallationHealthHistory,
  recordInstallationHealthCheck,
} from "Common/Server/Utils/InstanceHealth/InstallationHealthHistory";
import { storeInstallationHealthAnswer } from "Common/Server/Utils/InstanceHealth/StoredInstallationHealthAnswer";
import { recordUpgradeReports } from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/RecordUpgradeReports";
import {
  RECORD_FINDINGS_JOB_NAME,
  recordFindings,
  runRecordFindingsWithLock,
} from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/RecordFindings";
import * as InstanceHealthLock from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/InstanceHealthLock";
import { ENTERPRISE_OWNED_JOB_NAMES } from "../../../../Utils/EnterpriseLoader";

/*
 * KEEPING WHAT NEEDED ATTENTION (Workers' InstanceHealth:RecordFindings,
 * #12786).
 *
 * Every five minutes, on every edition, under the instance-health lease:
 * the doctor's answer, as `npm run doctor` and OneUptime Health give it,
 * kept for the Admin Dashboard to serve, then recorded - the periods of its
 * findings and the check itself - and the record's oldest rows dropped.
 */

const now: Date = new Date("2026-12-04T03:00:00.000Z");

const factsMock: jest.MockedFunction<typeof getInstallationHealthFacts> =
  getInstallationHealthFacts as jest.MockedFunction<
    typeof getInstallationHealthFacts
  >;
const recordMock: jest.MockedFunction<typeof recordInstallationHealthCheck> =
  recordInstallationHealthCheck as jest.MockedFunction<
    typeof recordInstallationHealthCheck
  >;
const pruneMock: jest.MockedFunction<typeof pruneInstallationHealthHistory> =
  pruneInstallationHealthHistory as jest.MockedFunction<
    typeof pruneInstallationHealthHistory
  >;
const storeMock: jest.MockedFunction<typeof storeInstallationHealthAnswer> =
  storeInstallationHealthAnswer as jest.MockedFunction<
    typeof storeInstallationHealthAnswer
  >;
const upgradeReportsMock: jest.MockedFunction<typeof recordUpgradeReports> =
  recordUpgradeReports as jest.MockedFunction<typeof recordUpgradeReports>;

const facts: InstallationHealthFacts = {
  isPostgresConnected: true,
  isClickhouseConnected: false,
  isValkeyConnected: true,
  migrations: { pending: 0, failure: null },
  clickhouseDisks: [],
  queues: [],
  globalProbesBehind: [],
  version: {
    current: "18.1.0",
    latest: null,
    isUpdateAvailable: false,
    isUpdateCheckDisabled: false,
  },
  serverSetup: null,
};

const recorded: InstallationHealthRecordedCheck = {
  checkedAt: now,
  isComplete: false,
  opened: [],
  closed: [],
  open: [],
};

beforeEach(() => {
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(now);
  factsMock.mockReset().mockResolvedValue(facts);
  storeMock.mockReset().mockResolvedValue(undefined);
  recordMock.mockReset().mockResolvedValue(recorded);
  pruneMock
    .mockReset()
    .mockResolvedValue({ periods: 0, checks: 0, changes: 0 });
  upgradeReportsMock.mockReset().mockResolvedValue(0);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("recordFindings", () => {
  test("keeps the doctor's answer, then records it, then drops the oldest rows", async () => {
    const order: Array<string> = [];
    storeMock.mockImplementation(async (): Promise<void> => {
      order.push("store");
    });
    recordMock.mockImplementation(
      async (): Promise<InstallationHealthRecordedCheck> => {
        order.push("record");
        return recorded;
      },
    );
    pruneMock.mockImplementation(
      async (): Promise<{
        periods: number;
        checks: number;
        changes: number;
      }> => {
        order.push("prune");
        return { periods: 1, checks: 2, changes: 3 };
      },
    );

    expect(await recordFindings()).toBe(recorded);
    expect(order).toEqual(["store", "record", "prune"]);

    const answer: InstallationHealthAnswer = storeMock.mock
      .calls[0]![0] as InstallationHealthAnswer;

    // The answer the doctor gives, checked now, with no address proof.
    expect(answer.checkedAt).toBe(now.toISOString());
    expect(answer.addressProof).toBeNull();
    expect(
      answer.findings.map((finding: { id: string }) => {
        return finding.id;
      }),
    ).toContain("clickhouse");
    expect(recordMock).toHaveBeenCalledWith(answer);
  });

  test("a record that could not drop its oldest rows still kept the check", async () => {
    const errorSpy: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((): void => {});
    pruneMock.mockRejectedValue(new Error("PostgreSQL went away"));

    expect(await recordFindings()).toBe(recorded);
    expect(errorSpy).toHaveBeenCalledWith(
      expect.stringContaining("PostgreSQL went away"),
    );
  });

  test("the answer is kept for the page even when the record cannot be written", async () => {
    recordMock.mockRejectedValue(new Error("PostgreSQL went away"));

    await expect(recordFindings()).rejects.toThrow("PostgreSQL went away");
    expect(storeMock).toHaveBeenCalledTimes(1);
  });

  test("then writes the report of each upgrade that has settled, from the record it just wrote (#12894)", async () => {
    expect(await recordFindings()).toBe(recorded);
    expect(upgradeReportsMock).toHaveBeenCalledTimes(1);
    expect(recordMock.mock.invocationCallOrder[0]).toBeLessThan(
      upgradeReportsMock.mock.invocationCallOrder[0]!,
    );
  });

  test("an upgrade report that cannot be written is logged, and the check is still kept", async () => {
    const errorSpy: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((): void => {});
    upgradeReportsMock.mockRejectedValue(new Error("PostgreSQL went away"));

    expect(await recordFindings()).toBe(recorded);
    expect(errorSpy).toHaveBeenCalledWith(
      expect.stringContaining(
        "could not write an upgrade report: PostgreSQL went away",
      ),
    );
  });
});

describe("the job's schedule", () => {
  test("runs every five minutes, under the instance-health lease", async () => {
    expect(RunCron).toHaveBeenCalledWith(
      RECORD_FINDINGS_JOB_NAME,
      {
        schedule: EVERY_FIVE_MINUTE,
        runOnStartup: false,
        timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(
          InstanceHealthLock.INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
        ),
      },
      expect.any(Function),
    );

    const leaseSpy: jest.SpyInstance = jest
      .spyOn(InstanceHealthLock, "runWithInstanceHealthLease")
      .mockResolvedValue(undefined as never);

    await runRecordFindingsWithLock();

    expect(leaseSpy).toHaveBeenCalledWith({
      jobName: RECORD_FINDINGS_JOB_NAME,
      lockLabel: "oneuptime:instance-health:record-findings",
      leaseTtlInSeconds:
        InstanceHealthLock.INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
      run: expect.any(Function),
    });

    // What runs under the lease is the record.
    const run: () => Promise<void> = (
      leaseSpy.mock.calls[0]![0] as { run: () => Promise<void> }
    ).run;
    await run();
    expect(recordMock).toHaveBeenCalledTimes(1);
  });

  /*
   * A tick that fails ends its run as failed, as every scheduled job's does
   * (#12930), so the queue and the run counter see it. The schedule runs
   * the next tick all the same: a failed run is not retried.
   */
  test("a tick that fails is logged, and fails its job (#12930)", async () => {
    const errorSpy: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((): void => {});
    jest
      .spyOn(InstanceHealthLock, "runWithInstanceHealthLease")
      .mockRejectedValue(new Error("Valkey went away") as never);

    const tick: () => Promise<void> = (RunCron as jest.Mock).mock.calls.find(
      (call: Array<unknown>): boolean => {
        return call[0] === RECORD_FINDINGS_JOB_NAME;
      },
    )![2] as () => Promise<void>;

    await expect(tick()).rejects.toThrow("Valkey went away");
    expect(errorSpy).toHaveBeenCalledWith(
      expect.stringContaining("Valkey went away"),
    );
  });

  test("is a core job on every edition, with nothing to turn on", () => {
    expect(ENTERPRISE_OWNED_JOB_NAMES).not.toContain(RECORD_FINDINGS_JOB_NAME);

    const source: string = fs
      .readFileSync(
        nodePath.join(
          __dirname,
          "../../../../FeatureSet/Workers/Jobs/InstanceHealth/RecordFindings.ts",
        ),
        "utf8",
      )
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/(^|[^:])\/\/[^\n]*/g, "$1");

    expect(source).not.toContain("EnterpriseEdition");
    expect(source).not.toContain("IsBillingEnabled");
    expect(source).not.toContain("GlobalConfig");
  });

  test("is registered with the other worker jobs", () => {
    expect(
      fs.readFileSync(
        nodePath.join(__dirname, "../../../../FeatureSet/Workers/Index.ts"),
        "utf8",
      ),
    ).toContain('import "./Jobs/InstanceHealth/RecordFindings";');
  });
});
