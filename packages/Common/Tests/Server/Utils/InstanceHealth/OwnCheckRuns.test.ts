jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
  };
});

import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import Redis from "../../../../Server/Infrastructure/Redis";
import OwnCheckRuns, {
  OwnCheck,
} from "../../../../Server/Utils/InstanceHealth/OwnCheckRuns";
import {
  getCriticalWorkerDeploymentName,
  getWorkerDeploymentName,
  readQueueWorkersContext,
} from "../../../../Server/Utils/InstanceHealth/QueueWorkersContext";
import QueueWorker from "../../../../Server/Infrastructure/QueueWorker";
import { QueueName } from "../../../../Server/Infrastructure/Queue";
import logger from "../../../../Server/Utils/Logger";
import { ServerInstallKind } from "../../../../Types/ServerSetup/ServerSetupChecklist";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { SpyInstance } from "jest-mock";

/*
 * #12927: OneUptime's own checks - master admins' alerts and the capacity
 * emails - record each run in Valkey, so OneUptime Health can say when one
 * has not run for 15 minutes; and who works the queues on this install,
 * for the fixes.
 */

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const minutesAgo: (minutes: number) => Date = (minutes: number): Date => {
  return new Date(NOW.getTime() - minutes * 60 * 1000);
};

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("a check's run", () => {
  test("is recorded in Valkey, for a week", async () => {
    const setString: SpyInstance<typeof GlobalCache.setString> = jest
      .spyOn(GlobalCache, "setString")
      .mockResolvedValue(undefined);

    await OwnCheckRuns.record(OwnCheck.ServerAlerts, NOW);

    expect(setString).toHaveBeenCalledWith(
      "own-check-last-run",
      "server-alerts",
      NOW.toISOString(),
      { expiresInSeconds: 7 * 24 * 60 * 60 },
    );
  });

  test("never fails the run when Valkey does not take it", async () => {
    jest
      .spyOn(GlobalCache, "setString")
      .mockRejectedValue(new Error("Cache is not connected"));

    await expect(
      OwnCheckRuns.record(OwnCheck.InstanceCapacity, NOW),
    ).resolves.toBeUndefined();
    expect(logger.warn).toHaveBeenCalled();
  });
});

describe("which checks are late", () => {
  test("from each check's last run", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(GlobalCache, "getString")
      .mockImplementation(
        async (_namespace: string, key: string): Promise<string | null> => {
          return key === OwnCheck.ServerAlerts
            ? minutesAgo(20).toISOString()
            : minutesAgo(3).toISOString();
        },
      );

    await expect(
      OwnCheckRuns.getOwnChecks({ now: NOW, watchingSince: minutesAgo(600) }),
    ).resolves.toEqual({
      alertsLateSince: minutesAgo(20).toISOString(),
      capacityLateSince: null,
    });
  });

  test("with none recorded, from when the server started watching", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(GlobalCache, "getString").mockResolvedValue(null);

    await expect(
      OwnCheckRuns.getOwnChecks({ now: NOW, watchingSince: minutesAgo(5) }),
    ).resolves.toEqual({ alertsLateSince: null, capacityLateSince: null });

    await expect(
      OwnCheckRuns.getOwnChecks({ now: NOW, watchingSince: minutesAgo(30) }),
    ).resolves.toEqual({
      alertsLateSince: minutesAgo(30).toISOString(),
      capacityLateSince: minutesAgo(30).toISOString(),
    });
  });

  test("cannot be told when Valkey does not answer: null, never on time", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    await expect(OwnCheckRuns.getOwnChecks({ now: NOW })).resolves.toBeNull();
  });

  // #12759: OneUptime Health names the check as one that could not run, with why.
  test("a read that fails throws, never on time", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(GlobalCache, "getString")
      .mockRejectedValue(new Error("ETIMEDOUT"));

    await expect(OwnCheckRuns.getOwnChecks({ now: NOW })).rejects.toThrow(
      "ETIMEDOUT",
    );
  });
});

describe("who works the queues here", () => {
  test("the worker deployment is told from this pod's own", () => {
    expect(
      getWorkerDeploymentName({ K8S_DEPLOYMENT_NAME: "oneuptime-app" }),
    ).toBe("oneuptime-worker");
    expect(
      getWorkerDeploymentName({ K8S_DEPLOYMENT_NAME: "prod-worker" }),
    ).toBe("prod-worker");
    expect(getWorkerDeploymentName({ K8S_DEPLOYMENT_NAME: "app" })).toBeNull();
    expect(getWorkerDeploymentName({})).toBeNull();
  });

  // Its name also ends in "-worker" (#12914).
  test("from a critical worker pod, the worker deployment and its own", () => {
    expect(
      getWorkerDeploymentName({
        K8S_DEPLOYMENT_NAME: "oneuptime-critical-worker",
      }),
    ).toBe("oneuptime-worker");
    expect(
      getCriticalWorkerDeploymentName({
        K8S_DEPLOYMENT_NAME: "oneuptime-critical-worker",
      }),
    ).toBe("oneuptime-critical-worker");
    expect(
      getCriticalWorkerDeploymentName({ K8S_DEPLOYMENT_NAME: "prod-app" }),
    ).toBe("prod-critical-worker");
    expect(getCriticalWorkerDeploymentName({})).toBeNull();
  });

  test("reads the install, the queues this server built a worker for, and the telemetry writers", () => {
    jest
      .spyOn(QueueWorker, "getQueuesWorkedHere")
      .mockReturnValue([QueueName.Worker, QueueName.WorkerCritical]);

    expect(
      readQueueWorkersContext({
        INSTALLED_WITH: "docker-compose",
        TELEMETRY_WRITER_URL: " http://telemetry-writer:3002 ",
      }),
    ).toEqual({
      installKind: ServerInstallKind.DockerCompose,
      queuesWorkedHere: [QueueName.Worker, QueueName.WorkerCritical],
      workerDeployment: null,
      criticalWorkerQueues: [],
      criticalWorkerDeployment: null,
      hasTelemetryWriters: true,
    });

    jest.spyOn(QueueWorker, "getQueuesWorkedHere").mockReturnValue([]);

    expect(
      readQueueWorkersContext({
        KUBERNETES_SERVICE_HOST: "10.0.0.1",
        K8S_DEPLOYMENT_NAME: "oneuptime-app",
      }),
    ).toMatchObject({
      installKind: ServerInstallKind.Kubernetes,
      queuesWorkedHere: [],
      workerDeployment: "oneuptime-worker",
      hasTelemetryWriters: false,
    });
  });

  test("reads the critical queues this server leaves to critical workers, and their deployment (#12914)", () => {
    jest
      .spyOn(QueueWorker, "getQueuesWorkedHere")
      .mockReturnValue([QueueName.Worker, QueueName.Telemetry]);

    // The chart's app and worker pods while criticalWorker runs.
    expect(
      readQueueWorkersContext({
        KUBERNETES_SERVICE_HOST: "10.0.0.1",
        K8S_DEPLOYMENT_NAME: "oneuptime-app",
        WORKER_QUEUES: "-critical",
      }),
    ).toMatchObject({
      installKind: ServerInstallKind.Kubernetes,
      workerDeployment: "oneuptime-worker",
      criticalWorkerQueues: [
        QueueName.WorkerCritical,
        QueueName.MonitorIngest,
        QueueName.TelemetryMonitorEvaluation,
        QueueName.RecordCreatedFollowUp,
      ],
      criticalWorkerDeployment: "oneuptime-critical-worker",
    });

    // Leaving one out: that one alone.
    expect(
      readQueueWorkersContext({
        INSTALLED_WITH: "docker-compose",
        WORKER_QUEUES: "-WorkerCritical",
      }).criticalWorkerQueues,
    ).toEqual([QueueName.WorkerCritical]);

    // Naming the queues it takes leaves none to critical workers it can tell of.
    expect(
      readQueueWorkersContext({
        INSTALLED_WITH: "docker-compose",
        WORKER_QUEUES: "Worker,Telemetry",
      }).criticalWorkerQueues,
    ).toEqual([]);
  });
});
