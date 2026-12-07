import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import { EVERY_HOUR } from "Common/Utils/CronTime";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import { CertificateOrderReason } from "Common/Server/Utils/Greenlock/CertificateOrderBudget";
import { CertificateOrderOutcome } from "Common/Server/Utils/Greenlock/CertificateOrderOutcome";
import logger from "Common/Server/Utils/Logger";
/*
 * `jest` deliberately NOT imported from @jest/globals: the `jest.Mock`
 * type annotations below must resolve to the same @types/jest global
 * namespace as the jest.fn()/jest.mock() calls (the StatusPageCertsJobs
 * pattern).
 */
import { beforeEach, describe, expect, test } from "@jest/globals";

/*
 * CoreSSL:EnsurePrimaryHostCertificate - the installation's own host's
 * certificate - orders the way every other certificate is ordered now:
 * through GreenlockUtil.orderCert, which takes the name's lock and one unit
 * of the installation's Let's Encrypt budget, with the primary host's
 * priority (a renewal's: before new custom domains). There is no CNAME to
 * check for it. Another order of the host running, or the budget being
 * used up for the moment, is not a failure: the next run orders it.
 */

const mockAddJob: jest.Mock = jest.fn(() => {
  return Promise.resolve(undefined);
});

const mockOrderCert: jest.Mock = jest.fn();
const mockFindOneBy: jest.Mock = jest.fn();

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    QueueName: {
      Workflow: "Workflow",
      Worker: "Worker",
      Telemetry: "Telemetry",
      Runbook: "Runbook",
      MarketingEvent: "MarketingEvent",
    },
    default: {
      addJob: mockAddJob,
    },
  };
});

const PRIMARY_HOST: string = "OneUptime.Example.com:443";

// HOST as the job reads it when it runs: PRIMARY_HOST unless a test sets it.
let mockHost: string = PRIMARY_HOST;

// SSL_CERTIFICATE_FILE set (#12971): off unless a test sets it.
let mockServesOwnHostCertificate: boolean = false;

jest.mock("Common/Server/EnvironmentConfig", () => {
  const mocked: Record<string, unknown> = {
    ...(jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    __esModule: true,
    ProvisionSsl: true,
    IsDevelopment: false,
  };

  Object.defineProperty(mocked, "Host", {
    get: (): string => {
      return mockHost;
    },
  });

  Object.defineProperty(mocked, "ServesOwnHostCertificate", {
    get: (): boolean => {
      return mockServesOwnHostCertificate;
    },
  });

  return mocked;
});

jest.mock("Common/Server/Utils/Greenlock/Greenlock", () => {
  return {
    __esModule: true,
    default: {
      orderCert: mockOrderCert,
    },
  };
});

jest.mock("Common/Server/Services/AcmeCertificateService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: mockFindOneBy,
    },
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

// The job import comes last: its side effects are what this file is about.
import JobDictionary from "../../FeatureSet/Workers/Utils/JobDictionary";
import { startupRunOptions } from "../../FeatureSet/Workers/Utils/Cron";
import "../../FeatureSet/Workers/Jobs/CoreSsl/ProvisionPrimaryDomain";

const JOB_NAME: string = "CoreSSL:EnsurePrimaryHostCertificate";

// Snapshotted at import time; registration happens exactly once.
const registrationAddJobCalls: Array<Array<unknown>> =
  mockAddJob.mock.calls.map((call: Array<unknown>) => {
    return [...call];
  });

function inDays(days: number): Date {
  return new Date(Date.now() + days * 24 * 60 * 60 * 1000);
}

beforeEach(() => {
  mockHost = PRIMARY_HOST;
  mockServesOwnHostCertificate = false;
  (logger.warn as jest.Mock).mockClear();
  mockOrderCert.mockReset();
  mockFindOneBy.mockReset();
  mockOrderCert.mockResolvedValue(CertificateOrderOutcome.Ordered as never);
  mockFindOneBy.mockResolvedValue(null as never);
});

describe("CoreSSL:EnsurePrimaryHostCertificate", () => {
  /*
   * Hourly, not daily (review): an order refused for a moment - another
   * order of the host running, the window's orders used up, Redis away - is
   * placed by the next run an hour later, not the next day. A run reads the
   * certificate and returns while it has more than 30 days left.
   */
  test("is scheduled every hour, and once on startup", () => {
    expect(registrationAddJobCalls).toEqual(
      expect.arrayContaining([
        ["Worker", JOB_NAME, JOB_NAME, {}, { scheduleAt: EVERY_HOUR }],
        // Once per rollout: within an hour, the schedule runs it anyway.
        [
          "Worker",
          JOB_NAME,
          JOB_NAME,
          {},
          startupRunOptions(JOB_NAME, EVERY_HOUR),
        ],
      ]),
    );
    expect(startupRunOptions(JOB_NAME, EVERY_HOUR).onceWithin?.ms).toBe(
      60 * 60 * 1000,
    );
  });

  test("orders the host's certificate as the primary host, with no CNAME to check", async () => {
    const job: PromiseVoidFunction = JobDictionary.getJobFunction(JOB_NAME);

    await job();

    expect(mockOrderCert).toHaveBeenCalledTimes(1);
    expect(mockOrderCert.mock.calls[0]![0]).toEqual({
      domain: "oneuptime.example.com",
      reason: CertificateOrderReason.PrimaryHost,
      validateCname: null,
      deadline: expect.any(JobDeadline),
    });
  });

  test("a certificate valid for more than 30 days more is left alone", async () => {
    mockFindOneBy.mockResolvedValue({ expiresAt: inDays(60) } as never);

    await JobDictionary.getJobFunction(JOB_NAME)();

    expect(mockOrderCert).not.toHaveBeenCalled();
  });

  test("a certificate within 30 days of expiring is renewed", async () => {
    mockFindOneBy.mockResolvedValue({ expiresAt: inDays(10) } as never);

    await JobDictionary.getJobFunction(JOB_NAME)();

    expect(mockOrderCert).toHaveBeenCalledTimes(1);
  });

  /*
   * An ACME server of your own may issue HOST's for a day (step-ca's
   * default, #12984): it is renewed with a third of its life left, not on
   * every run.
   */
  test("a certificate that lives a day is renewed with a third of its life left, not every hour", async () => {
    const inHours: (hours: number) => Date = (hours: number): Date => {
      return new Date(Date.now() + hours * 60 * 60 * 1000);
    };

    mockFindOneBy.mockResolvedValue({
      issuedAt: inHours(-12),
      expiresAt: inHours(12),
    } as never);

    await JobDictionary.getJobFunction(JOB_NAME)();

    expect(mockOrderCert).not.toHaveBeenCalled();

    mockFindOneBy.mockResolvedValue({
      issuedAt: inHours(-17),
      expiresAt: inHours(7),
    } as never);

    await JobDictionary.getJobFunction(JOB_NAME)();

    expect(mockOrderCert).toHaveBeenCalledTimes(1);
  });

  test.each([
    [CertificateOrderOutcome.NotOrderedNow],
    [CertificateOrderOutcome.LimitReached],
  ])(
    "nothing ordered now (%s) is not a failure: the next run orders it",
    async (outcome: CertificateOrderOutcome) => {
      mockOrderCert.mockResolvedValue(outcome as never);

      await expect(
        JobDictionary.getJobFunction(JOB_NAME)(),
      ).resolves.toBeUndefined();
    },
  );

  test("an order that fails fails the run", async () => {
    mockOrderCert.mockRejectedValue(new Error("CA refused the order") as never);

    await expect(JobDictionary.getJobFunction(JOB_NAME)()).rejects.toThrow(
      "CA refused the order",
    );
  });

  /*
   * #12971: the ingress serves your own certificate for HOST
   * (SSL_CERTIFICATE_FILE), so none is ordered from Let's Encrypt, even
   * beside PROVISION_SSL=true.
   */
  test("with your own certificate for HOST, nothing is read or ordered", async () => {
    mockServesOwnHostCertificate = true;

    await JobDictionary.getJobFunction(JOB_NAME)();

    expect(mockFindOneBy).not.toHaveBeenCalled();
    expect(mockOrderCert).not.toHaveBeenCalled();
  });

  /*
   * #7889: an IPv6 HOST's port comes off after its closing bracket, not at
   * its first colon. Let's Encrypt issues no certificate for an IP address,
   * so nothing is ordered, and the warning names the whole address.
   */
  test("an IPv6 HOST orders nothing, and the warning names the address", async () => {
    mockHost = "[2001:DB8::1]:8443";

    await JobDictionary.getJobFunction(JOB_NAME)();

    expect(mockFindOneBy).not.toHaveBeenCalled();
    expect(mockOrderCert).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledWith(
      `${JOB_NAME}: HOST "[2001:db8::1]" is not a valid domain. Skipping SSL provisioning.`,
    );
  });
});
