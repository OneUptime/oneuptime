import JobDeadline from "Common/Server/Utils/JobDeadline";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * The scheduled run that adds custom channels to everyone's on-call rules
 * keeps its runs apart with a lock of its own. A run that finds it held by
 * another skips: that run does the work. A lock that cannot be taken for any
 * other reason - Valkey not reached - fails the run, naming the job and its
 * lock (#13050): it used to end as a run that went fine, with nothing done.
 */

type CronRunFunction = (deadline?: JobDeadline) => Promise<void>;

const mockCron: { name: string | null; run: CronRunFunction | null } = {
  name: null,
  run: null,
};

jest.mock("App/FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: (
      name: string,
      _options: Record<string, unknown>,
      runFunction: CronRunFunction,
    ): void => {
      mockCron.name = name;
      mockCron.run = runFunction;
    },
  };
});

const mockLocks: {
  lock: jest.Mock;
  release: jest.Mock;
} = {
  lock: jest.fn(),
  release: jest.fn(),
};

jest.mock("Common/Server/Infrastructure/Semaphore", () => {
  class MockSemaphoreLockTimeoutError extends Error {}

  return {
    __esModule: true,
    SemaphoreLockTimeoutError: MockSemaphoreLockTimeoutError,
    default: {
      lock: (...args: Array<unknown>): unknown => {
        return mockLocks.lock(...args);
      },
      release: (...args: Array<unknown>): unknown => {
        return mockLocks.release(...args);
      },
    },
  };
});

jest.mock("Common/Server/Services/CustomNotificationChannelService", () => {
  return {
    __esModule: true,
    ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB_NAME:
      "OnCallDutyPolicy:AddCustomChannelToEveryonesRules",
  };
});

const mockAddChannels: jest.Mock = jest.fn();

jest.mock(
  "../../../Server/CustomNotificationChannels/AddCustomChannelToEveryonesRules",
  () => {
    return {
      __esModule: true,
      default: {
        run: (...args: Array<unknown>): unknown => {
          return mockAddChannels(...args);
        },
      },
    };
  },
);

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import { SemaphoreLockTimeoutError } from "Common/Server/Infrastructure/Semaphore";
import "../../../Server/CustomNotificationChannels/Jobs/AddCustomChannelToEveryonesRules";

const MUTEX: { identifier: string } = { identifier: "the run's lock" };

function runJob(): Promise<void> {
  return mockCron.run!(new JobDeadline());
}

describe("OnCallDutyPolicy:AddCustomChannelToEveryonesRules, its own lock", () => {
  beforeEach(() => {
    mockLocks.lock.mockReset();
    mockLocks.release.mockReset();
    mockAddChannels.mockReset();

    mockLocks.lock.mockResolvedValue(MUTEX);
    mockLocks.release.mockResolvedValue(undefined);
    mockAddChannels.mockResolvedValue(0);
  });

  afterEach(() => {
    jest.clearAllMocks();
  });

  test("is registered under the name the channel service queues it by", () => {
    expect(mockCron.name).toBe(
      "OnCallDutyPolicy:AddCustomChannelToEveryonesRules",
    );
  });

  test("taken: the run adds the channels, then gives the lock back", async () => {
    await runJob();

    expect(mockLocks.lock).toHaveBeenCalledWith(
      expect.objectContaining({
        key: "OnCallDutyPolicy:AddCustomChannelToEveryonesRules",
        acquireAttemptsLimit: 1,
      }),
    );
    expect(mockAddChannels).toHaveBeenCalledTimes(1);
    expect(mockLocks.release).toHaveBeenCalledWith(MUTEX);
  });

  test("held by another run: this run adds nothing, and skips quietly", async () => {
    mockLocks.lock.mockRejectedValue(new SemaphoreLockTimeoutError("held"));

    await expect(runJob()).resolves.toBeUndefined();

    expect(mockAddChannels).not.toHaveBeenCalled();
    expect(mockLocks.release).not.toHaveBeenCalled();
  });

  test("that cannot be taken at all: the run adds nothing, and fails, saying why", async () => {
    mockLocks.lock.mockRejectedValue(
      new Error("Redis client is not connected"),
    );

    await expect(runJob()).rejects.toThrow(
      "OnCallDutyPolicy:AddCustomChannelToEveryonesRules: could not take the run's lock in Valkey, so this run did none of its work: Redis client is not connected",
    );

    expect(mockAddChannels).not.toHaveBeenCalled();
    expect(mockLocks.release).not.toHaveBeenCalled();
  });
});
