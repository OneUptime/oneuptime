import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

type CronHandler = () => Promise<void>;

interface CapturedJob {
  options: Record<string, unknown>;
  handler: CronHandler;
}

type AsyncMockFunction = (...args: Array<unknown>) => Promise<unknown>;

const mockCapturedJobs: Record<string, CapturedJob> = {};
const mockRun: ReturnType<typeof jest.fn<AsyncMockFunction>> =
  jest.fn<AsyncMockFunction>();

jest.mock("App/FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (
        jobName: string,
        options: Record<string, unknown>,
        runFunction: CronHandler,
      ): void => {
        mockCapturedJobs[jobName] = { options, handler: runFunction };
      },
    ),
  };
});

jest.mock("Common/Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("Common/Tests/Server/Enterprise/TestBillingFlag") =
    jest.requireActual(
      "Common/Tests/Server/Enterprise/TestBillingFlag",
    ) as typeof import("Common/Tests/Server/Enterprise/TestBillingFlag");

  return billingFlag.withLiveBillingFlag(
    jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

jest.mock(
  "../../../../Server/LicenseServer/CustomerAccess/CustomerLicenseEmailRun",
  () => {
    return {
      __esModule: true,
      default: { run: mockRun },
    };
  },
);

import "../../../../Server/LicenseServer/Jobs/SendCustomerLicenseEmails";
import OneUptimeDate from "Common/Types/Date";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import { setTestBillingEnabled } from "Common/Tests/Server/Enterprise/TestBillingFlag";

/*
 * The job that emails a customer their new or renewed license (#13779):
 * every minute, so the license email follows the license within a minute,
 * and only on OneUptime Cloud, where licenses are issued.
 */

const JOB_NAME: string = "EnterpriseLicense:SendCustomerLicenseEmails";
const NOW: Date = new Date("2026-09-02T12:00:00.000Z");

const job: () => CapturedJob = (): CapturedJob => {
  const captured: CapturedJob | undefined = mockCapturedJobs[JOB_NAME];

  if (!captured) {
    throw new Error(`${JOB_NAME} did not register a cron handler.`);
  }

  return captured;
};

beforeEach(() => {
  mockRun.mockReset();
  mockRun.mockResolvedValue(undefined);
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
});

afterEach(() => {
  setTestBillingEnabled(false);
  jest.restoreAllMocks();
});

describe("EnterpriseLicense:SendCustomerLicenseEmails", () => {
  test("runs every minute, and not as the worker starts", () => {
    expect(job().options).toEqual({
      schedule: EVERY_MINUTE,
      runOnStartup: false,
    });
  });

  test("on OneUptime Cloud, emails the customers whose license has news", async () => {
    setTestBillingEnabled(true);

    await job().handler();

    expect(mockRun).toHaveBeenCalledTimes(1);
    expect(mockRun).toHaveBeenCalledWith(NOW);
  });

  test("a self-hosted installation issues no licenses, and emails nobody", async () => {
    setTestBillingEnabled(false);

    await job().handler();

    expect(mockRun).not.toHaveBeenCalled();
  });
});
