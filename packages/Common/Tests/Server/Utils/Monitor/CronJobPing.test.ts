import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import CronJobPing from "../../../../Server/Utils/Monitor/CronJobPing";
import MonitorService from "../../../../Server/Services/MonitorService";
import {
  CronJobPingEvent,
  CronJobRunResult,
} from "../../../../Types/Monitor/CronJobMonitor/CronJobRunState";
import ObjectID from "../../../../Types/ObjectID";

/*
 * CronJobPing.record folds a ping into the monitor's stored run state and
 * saves it - and saves nothing for a ping no later than the last one heard:
 * the same ping tried again after its evaluation lost the monitor's lock, or
 * one taken out of order with incoming request coalescing off.
 */
jest.mock("../../../../Server/Services/MonitorService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: jest.fn(),
      updateColumnsByIdWithoutHooks: jest.fn(),
    },
  };
});

const findOneById: jest.Mock =
  MonitorService.findOneById as unknown as jest.Mock;
const updateColumns: jest.Mock =
  MonitorService.updateColumnsByIdWithoutHooks as unknown as jest.Mock;

const monitorId: ObjectID = ObjectID.generate();

describe("CronJobPing.record", () => {
  beforeEach(() => {
    findOneById.mockReset();
    updateColumns.mockReset();
    (updateColumns as any).mockResolvedValue(undefined);
  });

  test("ends the running run and saves its result and duration", async () => {
    (findOneById as any).mockResolvedValue({
      cronJobRunState: {
        lastStartedAt: "2026-01-01T03:00:00.000Z",
        isRunning: true,
      },
    });

    const state: Awaited<ReturnType<typeof CronJobPing.record>> =
      await CronJobPing.record({
        monitorId: monitorId,
        event: CronJobPingEvent.Success,
        receivedAt: new Date("2026-01-01T03:05:00Z"),
        exitCode: 0,
      });

    expect(state.isRunning).toBe(false);
    expect(state.lastResult).toBe(CronJobRunResult.Success);
    expect(state.lastDurationInSeconds).toBe(300);
    expect(updateColumns).toHaveBeenCalledTimes(1);
    expect(updateColumns).toHaveBeenCalledWith({
      id: monitorId,
      data: {
        cronJobRunState: {
          isRunning: false,
          lastStartedAt: "2026-01-01T03:00:00.000Z",
          lastFinishedAt: "2026-01-01T03:05:00.000Z",
          lastResult: CronJobRunResult.Success,
          lastExitCode: 0,
          lastDurationInSeconds: 300,
        },
      },
    });
  });

  test("starts from an empty state on a monitor with none", async () => {
    (findOneById as any).mockResolvedValue({ cronJobRunState: undefined });

    const state: Awaited<ReturnType<typeof CronJobPing.record>> =
      await CronJobPing.record({
        monitorId: monitorId,
        event: CronJobPingEvent.Start,
        receivedAt: new Date("2026-01-01T03:00:00Z"),
      });

    expect(state).toEqual({
      lastStartedAt: "2026-01-01T03:00:00.000Z",
      isRunning: true,
    });
    expect(updateColumns).toHaveBeenCalledTimes(1);
  });

  test("a success tried again keeps the stored duration and writes nothing", async () => {
    (findOneById as any).mockResolvedValue({
      cronJobRunState: {
        lastStartedAt: "2026-01-01T03:00:00.000Z",
        lastFinishedAt: "2026-01-01T03:05:00.000Z",
        lastResult: CronJobRunResult.Success,
        lastDurationInSeconds: 300,
        isRunning: false,
      },
    });

    const state: Awaited<ReturnType<typeof CronJobPing.record>> =
      await CronJobPing.record({
        monitorId: monitorId,
        event: CronJobPingEvent.Success,
        receivedAt: new Date("2026-01-01T03:05:00Z"),
      });

    expect(state.lastDurationInSeconds).toBe(300);
    expect(updateColumns).not.toHaveBeenCalled();
  });

  test("a start taken after its run's success writes nothing", async () => {
    (findOneById as any).mockResolvedValue({
      cronJobRunState: {
        lastFinishedAt: "2026-01-01T03:05:00.000Z",
        lastResult: CronJobRunResult.Success,
        isRunning: false,
      },
    });

    const state: Awaited<ReturnType<typeof CronJobPing.record>> =
      await CronJobPing.record({
        monitorId: monitorId,
        event: CronJobPingEvent.Start,
        receivedAt: new Date("2026-01-01T03:00:00Z"),
      });

    expect(state.isRunning).toBe(false);
    expect(updateColumns).not.toHaveBeenCalled();
  });
});
