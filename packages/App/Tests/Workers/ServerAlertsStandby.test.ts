import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import { Mock } from "jest-mock";

/*
 * MASTER ADMINS' ALERTS, RUN BY A SERVER ITSELF WHEN NO WORKER RUNS THEM
 * (#12784).
 *
 * ServerAlerts:TellMasterAdmins is a queue job: when no server takes jobs
 * from the queues, it never runs, and nothing tells master admins that
 * background work stopped. So every server with the workers' jobs - the
 * app's too - keeps a timer outside the queues: once a minute, when the
 * job has not run for seven minutes, it runs the same look itself, under
 * the job's own lease and from the same state, so each change is told
 * once however many servers keep the timer. It gives the queue job its
 * chance first after it starts, and stands by while the time the job
 * last ran cannot be read.
 */

jest.mock("../../FeatureSet/Workers/Jobs/ServerAlerts/TellMasterAdmins", () => {
  return {
    __esModule: true,
    runTellMasterAdminsWithLock: jest.fn(async () => {}),
  };
});

jest.mock("Common/Server/Utils/InstanceHealth/OwnCheckRuns", () => {
  return {
    __esModule: true,
    OwnCheck: { ServerAlerts: "server-alerts" },
    default: { getLastRun: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/BasicCron", () => {
  return { __esModule: true, default: jest.fn() };
});

import {
  SERVER_ALERTS_STANDBY_AFTER_MS,
  SERVER_ALERTS_STANDBY_JOB_NAME,
  runServerAlertsStandby,
  startServerAlertsStandby,
} from "../../FeatureSet/Workers/Jobs/ServerAlerts/ServerAlertsStandby";
import { runTellMasterAdminsWithLock } from "../../FeatureSet/Workers/Jobs/ServerAlerts/TellMasterAdmins";
import BasicCron from "Common/Server/Utils/BasicCron";
import OwnCheckRuns, {
  OwnCheck,
} from "Common/Server/Utils/InstanceHealth/OwnCheckRuns";
import logger from "Common/Server/Utils/Logger";
import { EVERY_MINUTE } from "Common/Utils/CronTime";

const NOW: Date = new Date("2026-12-04T10:00:00.000Z");
const MINUTE: number = 60 * 1000;
const RUNNING_FOR_AN_HOUR: number = 60 * MINUTE;

const lastRun: Mock<(check: OwnCheck) => Promise<Date | null>> =
  OwnCheckRuns.getLastRun as unknown as Mock<
    (check: OwnCheck) => Promise<Date | null>
  >;
const runLook: Mock<() => Promise<void>> =
  runTellMasterAdminsWithLock as unknown as Mock<() => Promise<void>>;

const minutesAgo: (minutes: number) => Date = (minutes: number): Date => {
  return new Date(NOW.getTime() - minutes * MINUTE);
};

describe("master admins' alerts, while no worker runs them", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined as never;
    });
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined as never;
    });
    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined as never;
    });
  });

  test("are left to the queue job while it runs", async () => {
    lastRun.mockResolvedValue(minutesAgo(4));

    expect(
      await runServerAlertsStandby({
        now: NOW,
        uptimeInMs: RUNNING_FOR_AN_HOUR,
      }),
    ).toBe(false);
    expect(lastRun).toHaveBeenCalledWith(OwnCheck.ServerAlerts);
    expect(runLook).not.toHaveBeenCalled();
  });

  test("run here, under the job's own lease, once the job has missed a run", async () => {
    expect(SERVER_ALERTS_STANDBY_AFTER_MS).toBe(7 * MINUTE);
    lastRun.mockResolvedValue(minutesAgo(7));

    expect(
      await runServerAlertsStandby({
        now: NOW,
        uptimeInMs: RUNNING_FOR_AN_HOUR,
      }),
    ).toBe(true);
    expect(runLook).toHaveBeenCalledTimes(1);
  });

  test("run here when no run of the job is recorded at all", async () => {
    lastRun.mockResolvedValue(null);

    expect(
      await runServerAlertsStandby({
        now: NOW,
        uptimeInMs: RUNNING_FOR_AN_HOUR,
      }),
    ).toBe(true);
    expect(runLook).toHaveBeenCalledTimes(1);
  });

  test("give the queue job its chance first, after this server starts", async () => {
    lastRun.mockResolvedValue(null);

    expect(
      await runServerAlertsStandby({
        now: NOW,
        uptimeInMs: SERVER_ALERTS_STANDBY_AFTER_MS - 1,
      }),
    ).toBe(false);
    expect(lastRun).not.toHaveBeenCalled();
    expect(runLook).not.toHaveBeenCalled();
  });

  test("stand by while the time the job last ran cannot be read: Valkey, where the lease is too, does not answer", async () => {
    lastRun.mockRejectedValue(new Error("Cache is not connected"));

    expect(
      await runServerAlertsStandby({
        now: NOW,
        uptimeInMs: RUNNING_FOR_AN_HOUR,
      }),
    ).toBe(false);
    expect(runLook).not.toHaveBeenCalled();
  });

  test("never reject: a look that failed is tried again a minute later", async () => {
    lastRun.mockResolvedValue(minutesAgo(30));
    runLook.mockRejectedValueOnce(new Error("PostgreSQL does not answer"));

    expect(
      await runServerAlertsStandby({
        now: NOW,
        uptimeInMs: RUNNING_FOR_AN_HOUR,
      }),
    ).toBe(true);
    expect(logger.error).toHaveBeenCalled();
  });

  test("are looked for every minute, by a timer outside the queues", async () => {
    startServerAlertsStandby();

    expect(BasicCron).toHaveBeenCalledWith({
      jobName: SERVER_ALERTS_STANDBY_JOB_NAME,
      options: { schedule: EVERY_MINUTE, runOnStartup: false },
      runFunction: expect.any(Function),
    });
  });
});
