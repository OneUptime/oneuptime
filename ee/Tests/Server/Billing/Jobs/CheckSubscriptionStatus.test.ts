import SubscriptionStatusReconciliation, {
  SUBSCRIPTION_STATUS_JOB_TIMEOUT_MS,
  SubscriptionStatusPassRunOptions,
  SubscriptionStatusPassRunSummary,
  ValkeySubscriptionStatusPassStore,
} from "../../../../Server/Billing/SubscriptionStatusReconciliation";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import CronRunReport from "App/FeatureSet/Workers/Utils/CronRunReport";
import logger from "Common/Server/Utils/Logger";
import { EVERY_HOUR } from "Common/Utils/CronTime";
import { beforeEach, describe, expect, test } from "@jest/globals";

/*
 * PaymentProvider:CheckSubscriptionStatus (ee/Server/Billing/Jobs) runs the
 * daily reconciliation of every project's subscription statuses
 * (SubscriptionStatusReconciliation, #12352). Its runs used to retrieve each
 * project's two subscriptions one at a time until a five-minute limit
 * stopped them, every day at the same projects. Pinned here: how it is
 * registered - hourly, with a time limit the pass's budget fits in - and
 * what each run hands the pass: the process's Stripe provider, the pass kept
 * in Valkey, and its deadline.
 */

type CronRunFunction = (
  deadline?: JobDeadline,
  report?: CronRunReport,
) => Promise<void>;

const mockCron: {
  name: string | null;
  options: Record<string, unknown> | null;
  run: CronRunFunction | null;
} = { name: null, options: null, run: null };

jest.mock("App/FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: (
      name: string,
      options: Record<string, unknown>,
      runFunction: CronRunFunction,
    ): void => {
      mockCron.name = name;
      mockCron.options = options;
      mockCron.run = runFunction;
    },
  };
});

const mockBilling: { enabled: boolean } = { enabled: true };

jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    __esModule: true,
    get IsBillingEnabled(): boolean {
      return mockBilling.enabled;
    },
    IsDevelopment: false,
  };
});

const mockProvider: { current: unknown } = { current: null };

jest.mock("../../../../Server/Billing/Index", () => {
  return {
    __esModule: true,
    getStripeBillingProvider: (): unknown => {
      return mockProvider.current;
    },
  };
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return { __esModule: true, default: {} };
});

/*
 * The pass's status writes resume the probe work of a project served again
 * (SubscriptionStatusSync, #12697), through Postgres, which this suite does
 * not configure. What the job hands the pass is pinned here; what resuming
 * reads and writes is ProjectsServedAgain's own suite.
 */
jest.mock("Common/Server/Utils/Probe/ProjectsServedAgain", () => {
  return { __esModule: true, default: { resume: jest.fn() } };
});

jest.mock("Common/Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: { getString: jest.fn(), setString: jest.fn() },
  };
});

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

// The job import comes last: registering the cron is its side effect.
import "../../../../Server/Billing/Jobs/CheckSubscriptionStatus";

const SUMMARY: SubscriptionStatusPassRunSummary = {
  outcome: "stopped",
  passStartedAt: new Date("2026-12-03T08:00:00Z"),
  startedNewPass: false,
  pagesRead: 3,
  subscriptionsRead: 300,
  statusesWritten: 1,
  failed: 0,
};

describe("PaymentProvider:CheckSubscriptionStatus", () => {
  let run: jest.SpyInstance;

  beforeEach(() => {
    jest.clearAllMocks();
    mockBilling.enabled = true;
    mockProvider.current = { name: "the process's Stripe provider" };
    run = jest
      .spyOn(SubscriptionStatusReconciliation, "run")
      .mockResolvedValue(SUMMARY);
  });

  test("is registered hourly, not on startup, with a time limit the pass's budget fits in", () => {
    expect(mockCron.name).toBe("PaymentProvider:CheckSubscriptionStatus");
    expect(mockCron.options).toEqual({
      schedule: EVERY_HOUR,
      runOnStartup: false,
      timeoutInMS: SUBSCRIPTION_STATUS_JOB_TIMEOUT_MS,
    });
  });

  test("hands the pass the Stripe provider, the pass kept in Valkey, and the run's deadline", async () => {
    let deadlinePassed: boolean = false;
    const deadline: JobDeadline = {
      hasPassed: (): boolean => {
        return deadlinePassed;
      },
    } as unknown as JobDeadline;

    await mockCron.run!(deadline);

    expect(run).toHaveBeenCalledTimes(1);

    const options: SubscriptionStatusPassRunOptions = run.mock
      .calls[0]![0] as SubscriptionStatusPassRunOptions;

    expect(options.source).toBe(mockProvider.current);
    expect(options.store).toBe(ValkeySubscriptionStatusPassStore);
    expect(options.startPassWhenDone).toBe(false);
    expect(options.mustStop()).toBe(false);

    deadlinePassed = true;
    expect(options.mustStop()).toBe(true);
  });

  test("does nothing with billing off", async () => {
    mockBilling.enabled = false;

    await mockCron.run!(JobDeadline.none());

    expect(run).not.toHaveBeenCalled();
  });

  test("does nothing without a Stripe provider", async () => {
    mockProvider.current = null;

    await mockCron.run!(JobDeadline.none());

    expect(run).not.toHaveBeenCalled();
  });

  test("logs a run that failed, fails its job, and leaves the pass to the next run", async () => {
    run.mockRejectedValue(new Error("Stripe is unreachable"));

    await expect(mockCron.run!(JobDeadline.none())).rejects.toThrow(
      "Stripe is unreachable",
    );

    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("the next run carries the pass on"),
    );
  });

  /*
   * A subscription whose status could not be read or written is left for
   * the next pass, and the run used to end as one that went fine, with the
   * failure only in the log (#13052).
   */
  test("a subscription whose status could not be brought up to date fails the run, once the others were", async () => {
    run.mockResolvedValue({ ...SUMMARY, failed: 2 });
    const report: CronRunReport = new CronRunReport();

    await mockCron.run!(JobDeadline.none(), report);

    expect(report.getFailure()?.message).toBe("2 of 300 subscriptions failed");
  });

  test("a run in which every subscription was read has nothing to report", async () => {
    const report: CronRunReport = new CronRunReport();

    await mockCron.run!(JobDeadline.none(), report);

    expect(report.hasFailed()).toBe(false);
  });
});
