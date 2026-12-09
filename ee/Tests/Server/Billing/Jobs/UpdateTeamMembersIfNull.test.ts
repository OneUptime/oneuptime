import * as EnvironmentConfig from "Common/Server/EnvironmentConfig";
import Queue from "Common/Server/Infrastructure/Queue";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import { EVERY_FIFTEEN_MINUTE } from "Common/Utils/CronTime";
import { beforeEach, describe, expect, test } from "@jest/globals";
import JobDictionary, {
  WorkerJobFunction,
} from "App/FeatureSet/Workers/Utils/JobDictionary";
import SeatReconciliation, {
  SeatReconciliationResult,
} from "../../../../Server/Billing/SeatReconciliation";
import "../../../../Server/Billing/Jobs/UpdateTeamMembersIfNull";

/*
 * Run the real cron registration and its registered handler. The queue and
 * the reconciliation itself are replaced: which projects a run syncs is
 * SeatReconciliation's, tested in SeatReconciliation.test.ts and, against
 * Postgres, SeatReconciliationPostgres.test.ts (#12371).
 */
jest.mock("Common/Server/EnvironmentConfig", () => {
  return { __esModule: true, IsBillingEnabled: true, IsDevelopment: false };
});

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    QueueName: { Worker: "Worker" },
    default: { addJob: jest.fn().mockResolvedValue(undefined) },
  };
});

jest.mock("../../../../Server/Billing/SeatReconciliation", () => {
  return {
    __esModule: true,
    default: { reconcile: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: { debug: jest.fn(), info: jest.fn(), error: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/Telemetry", () => {
  return {
    __esModule: true,
    SpanStatusCode: { ERROR: 2 },
    default: {
      startActiveSpan: (data: { fn: (span: unknown) => void }): void => {
        data.fn({
          recordException: jest.fn(),
          setStatus: jest.fn(),
          end: jest.fn(),
        });
      },
    },
  };
});

jest.mock("Common/Server/Utils/Telemetry/CaptureSpan", () => {
  return {
    __esModule: true,
    default: () => {
      return (
        _target: unknown,
        _key: string,
        descriptor: PropertyDescriptor,
      ): PropertyDescriptor => {
        return descriptor;
      };
    },
  };
});

jest.mock("Common/Utils/UUID", () => {
  return {
    __esModule: true,
    default: {
      generate: jest.fn(() => {
        return "33333333-3333-4333-8333-333333333333";
      }),
    },
  };
});

const JOB_NAME: string = "PaymentProvider:UpdateTeamMembersIfNull";

const reconcile: jest.Mock = SeatReconciliation.reconcile as jest.Mock;
const billingEnvironment: { IsBillingEnabled: boolean } = EnvironmentConfig;
const runJob: WorkerJobFunction = JobDictionary.getJobFunction(JOB_NAME);
const registrationCalls: Array<Array<unknown>> = (
  Queue.addJob as jest.Mock
).mock.calls.map((call: Array<unknown>): Array<unknown> => {
  return [...call];
});

beforeEach(() => {
  billingEnvironment.IsBillingEnabled = true;
  reconcile.mockReset().mockResolvedValue({
    pagesRead: 1,
    drifted: 0,
    synced: 0,
    failed: 0,
    stoppedAtDeadline: false,
  });
});

describe("subscription seat reconciliation registration", () => {
  test("keeps the existing job name and schedules a sweep every fifteen minutes", () => {
    expect(typeof runJob).toBe("function");
    expect(registrationCalls).toEqual([
      ["Worker", JOB_NAME, JOB_NAME, {}, { scheduleAt: EVERY_FIFTEEN_MINUTE }],
    ]);
  });
});

describe("subscription seat reconciliation sweep", () => {
  test("reconciles the drifted projects (SeatReconciliation), once a run", async () => {
    await runJob();

    expect(reconcile).toHaveBeenCalledTimes(1);
    expect(
      Object.keys(reconcile.mock.calls[0]![0] as Record<string, unknown>),
    ).toEqual(["deadline"]);
  });

  test("hands the reconciliation the run's deadline: the queue's time limit passing while it runs stops it", async () => {
    const queueDeadline: JobDeadline = new JobDeadline();
    const seen: Array<boolean> = [];

    reconcile.mockImplementationOnce(
      async (data: {
        deadline: JobDeadline;
      }): Promise<SeatReconciliationResult> => {
        seen.push(data.deadline.hasPassed());
        queueDeadline.end();
        seen.push(data.deadline.hasPassed());

        return {
          pagesRead: 1,
          drifted: 0,
          synced: 0,
          failed: 0,
          stoppedAtDeadline: true,
        };
      },
    );

    await runJob(undefined, queueDeadline);

    expect(seen).toEqual([false, true]);
  });

  test("does no work when billing is disabled", async () => {
    billingEnvironment.IsBillingEnabled = false;

    await runJob();

    expect(reconcile).not.toHaveBeenCalled();
  });

  /*
   * It goes on past a project it could not sync, and used to end the run as
   * one that went fine, with the failure only in the log (#13052).
   */
  test("a project whose seats could not be synced fails the run, once the others were; the next sweep finds it again", async () => {
    reconcile.mockResolvedValueOnce({
      pagesRead: 1,
      drifted: 3,
      synced: 2,
      failed: 1,
      stoppedAtDeadline: false,
    });

    await expect(runJob()).rejects.toThrow(
      "1 of 3 projects whose seats had drifted failed",
    );
    await expect(runJob()).resolves.toBeUndefined();

    expect(reconcile).toHaveBeenCalledTimes(2);
  });

  test("reports a reconciliation that could not read its projects as a failed job", async () => {
    const failure: Error = new Error("Database unavailable");
    reconcile.mockRejectedValue(failure);

    await expect(runJob()).rejects.toThrow(failure);
  });
});
