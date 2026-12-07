/*
 * Regression tests for #13007: ACME/SSL certificate ordering timeouts and
 * cooperative JobDeadline propagation across certificate sweeps.
 *
 * Verifies:
 *   1. acme.axios is configured with bounded HTTP timeout & retry limits so a
 *      blackholed port-80 domain cannot hang a Worker job for 30+ minutes.
 *   2. acme.Client receives bounded backoffAttempts/backoffMin/backoffMax.
 *   3. A hung ACME client.auto() call aborts cleanly via per-domain timeout
 *      (or a shorter JobDeadline), throws TimeoutException, and records a
 *      failure in CertificateOrderFailures so backoff kicks in.
 *   4. Certificate sweeps (CustomDomainOrders.orderForVerifiedDomainsWithoutOne
 *      and GreenlockUtil.orderCert) stop cleanly when their JobDeadline passes
 *      instead of tripping QueueWorker's hard timeout.
 */

import GreenlockUtil from "../../../../Server/Utils/Greenlock/Greenlock";
import CustomDomainOrders from "../../../../Server/Utils/Greenlock/CustomDomainOrders";
import { CertificateOrderReason } from "../../../../Server/Utils/Greenlock/CertificateOrderBudget";
import CertificateOrderFailures, {
  CertificateOrderFailure,
} from "../../../../Server/Utils/Greenlock/CertificateOrderFailures";
import { CertificateOrderOutcome } from "../../../../Server/Utils/Greenlock/CertificateOrderOutcome";
import AcmeCertificateService from "../../../../Server/Services/AcmeCertificateService";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
import QueueJobContext from "../../../../Server/Utils/QueueJobContext";
import ObjectID from "../../../../Types/ObjectID";
import TimeoutException from "../../../../Types/Exception/TimeoutException";
import acme from "acme-client";
import { InMemoryRedis, useInMemoryRedis } from "./InMemoryRedis";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

const capturedClientOptions: Array<Record<string, unknown>> = [];
let mockAutoImpl: () => Promise<string> = async (): Promise<string> => {
  return "-----BEGIN CERTIFICATE-----\nissued\n-----END CERTIFICATE-----";
};

jest.mock("acme-client", () => {
  return {
    __esModule: true,
    default: {
      Client: class {
        public constructor(options: Record<string, unknown>) {
          capturedClientOptions.push(options);
        }

        public async auto(): Promise<string> {
          return mockAutoImpl();
        }
      },
      axios: {
        defaults: {
          timeout: 0,
          acmeSettings: {
            retryMaxAttempts: 5,
            retryDefaultDelay: 5,
          },
        },
        interceptors: {
          request: {
            use: (): number => {
              return 0;
            },
          },
        },
      },
      directory: {
        letsencrypt: {
          production: "https://acme.example.com/directory",
        },
      },
      crypto: {
        createCsr: async (): Promise<Array<string>> => {
          return ["-----BEGIN PRIVATE KEY-----", "csr"];
        },
        readCertificateInfo: (): { notBefore: Date; notAfter: Date } => {
          return {
            notBefore: new Date("2026-10-01T00:00:00.000Z"),
            notAfter: new Date("2026-12-30T00:00:00.000Z"),
          };
        },
      },
    },
  };
});

jest.mock("../../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    __esModule: true,
    IsBillingEnabled: false,
    LetsEncryptAccountKey: Buffer.from("account key").toString("base64"),
    LetsEncryptNotificationEmail: "certificates@example.com",
  };
});

// What afterEach needs of a spy: to put the method back.
interface RestorableSpy {
  mockRestore: () => void;
}

describe("GreenlockUtil ACME timeout bounds and JobDeadline cooperation (#13007)", () => {
  let redis: InMemoryRedis;
  let spies: Array<RestorableSpy> = [];

  beforeEach(() => {
    redis = useInMemoryRedis();
    capturedClientOptions.length = 0;
    mockAutoImpl = async (): Promise<string> => {
      return "-----BEGIN CERTIFICATE-----\nissued\n-----END CERTIFICATE-----";
    };

    const findOneSpy: SpyInstance<typeof AcmeCertificateService.findOneBy> =
      jest
        .spyOn(AcmeCertificateService, "findOneBy")
        .mockResolvedValue(null as never);

    const updateSpy: SpyInstance<typeof AcmeCertificateService.updateBy> = jest
      .spyOn(AcmeCertificateService, "updateBy")
      .mockResolvedValue(0 as never);

    const createSpy: SpyInstance<typeof AcmeCertificateService.create> = jest
      .spyOn(AcmeCertificateService, "create")
      .mockImplementation((async (createBy: { data: unknown }) => {
        return createBy.data;
      }) as never);

    spies = [findOneSpy, updateSpy, createSpy];
  });

  afterEach(() => {
    for (const spy of spies) {
      spy.mockRestore();
    }
    spies = [];
    jest.restoreAllMocks();
    jest.useRealTimers();
    redis.cache.clear();
  });

  test("bounds acme.axios HTTP timeout/retries and acme.Client backoff attempts", async () => {
    const outcome: CertificateOrderOutcome = await GreenlockUtil.orderCert({
      domain: "status.fast.example.com",
      reason: CertificateOrderReason.FirstCertificate,
      validateCname: async (): Promise<boolean> => {
        return true;
      },
    });

    expect(outcome).toBe(CertificateOrderOutcome.Ordered);

    const axiosAny: {
      defaults: {
        timeout: number;
        acmeSettings: {
          retryMaxAttempts: number;
          retryDefaultDelay: number;
        };
      };
    } = acme.axios as unknown as {
      defaults: {
        timeout: number;
        acmeSettings: {
          retryMaxAttempts: number;
          retryDefaultDelay: number;
        };
      };
    };

    expect(axiosAny.defaults.timeout).toBeGreaterThan(0);
    expect(axiosAny.defaults.timeout).toBeLessThanOrEqual(20_000);
    expect(axiosAny.defaults.acmeSettings.retryMaxAttempts).toBeLessThanOrEqual(
      2,
    );
    expect(
      axiosAny.defaults.acmeSettings.retryDefaultDelay,
    ).toBeLessThanOrEqual(2);

    expect(capturedClientOptions).toHaveLength(1);
    expect(capturedClientOptions[0]!["backoffAttempts"]).toBeLessThanOrEqual(4);
    expect(capturedClientOptions[0]!["backoffMax"]).toBeLessThanOrEqual(10_000);
  });

  test("aborts a hung ACME order when remaining deadline expires and records backoff failure", async () => {
    mockAutoImpl = (): Promise<string> => {
      return new Promise<string>(() => {
        // Simulates a blackholed HTTP-01 self-check that never resolves.
      });
    };

    const deadline: JobDeadline = new JobDeadline({
      endsAt: new Date(Date.now() + 150),
    });
    const loggedLines: Array<string> = [];

    let caughtError: unknown = null;

    await QueueJobContext.runWithJob(
      {
        queueName: "Worker",
        job: {
          id: "order-ssl-1",
          name: "StatusPageCerts:OrderSSL",
          log: async (line: string): Promise<number> => {
            loggedLines.push(line);
            return loggedLines.length;
          },
        },
      },
      async (): Promise<void> => {
        try {
          await GreenlockUtil.orderCert({
            domain: "blackhole.example.com",
            reason: CertificateOrderReason.FirstCertificate,
            validateCname: async (): Promise<boolean> => {
              return true;
            },
            deadline,
          });
        } catch (err: unknown) {
          caughtError = err;
        }
      },
    );

    expect(caughtError).toBeInstanceOf(TimeoutException);
    expect((caughtError as Error).message).toContain("blackhole.example.com");

    // Failure must be recorded so the domain enters exponential backoff.
    const recordedMap: Map<string, CertificateOrderFailure> =
      await CertificateOrderFailures.get(["blackhole.example.com"]);
    const recorded: CertificateOrderFailure | undefined = recordedMap.get(
      "blackhole.example.com",
    );
    expect(recorded).toBeDefined();
    expect(recorded!.failures).toBe(1);
    expect(recorded!.error).toContain("blackhole.example.com");

    // QueueJobContext should have captured domain progress breadcrumbs.
    expect(
      loggedLines.some((line: string): boolean => {
        return line.includes("blackhole.example.com");
      }),
    ).toBe(true);
  });

  test("orderCert skips immediately without calling ACME when deadline has already passed", async () => {
    const deadline: JobDeadline = new JobDeadline({
      endsAt: new Date(Date.now()),
    });
    deadline.end(new TimeoutException("time limit reached"));

    const outcome: CertificateOrderOutcome = await GreenlockUtil.orderCert({
      domain: "skipped.example.com",
      reason: CertificateOrderReason.FirstCertificate,
      validateCname: async (): Promise<boolean> => {
        return true;
      },
      deadline,
    });

    expect(outcome).toBe(CertificateOrderOutcome.NotOrderedNow);
    expect(capturedClientOptions).toHaveLength(0);
  });

  test("CustomDomainOrders stops cleanly mid-sweep when JobDeadline passes", async () => {
    const deadline: JobDeadline = new JobDeadline({
      endsAt: new Date(Date.now() + 60_000),
    });
    const orderedDomains: Array<string> = [];

    const findCertsSpy: SpyInstance<
      typeof GreenlockUtil.findCertificatesByDomain
    > = jest
      .spyOn(GreenlockUtil, "findCertificatesByDomain")
      .mockResolvedValue(new Map());
    spies.push(findCertsSpy);

    const domains: Array<{ id: ObjectID; fullDomain: string }> = [
      { id: ObjectID.generate(), fullDomain: "a.example.com" },
      { id: ObjectID.generate(), fullDomain: "b.example.com" },
      { id: ObjectID.generate(), fullDomain: "c.example.com" },
    ];

    await CustomDomainOrders.orderForVerifiedDomainsWithoutOne({
      domains,
      maxPerRun: 10,
      deadline,
      recordAsOrdered: async (): Promise<void> => {
        return undefined;
      },
      orderIfMissing: async (domain: {
        id: ObjectID;
        fullDomain: string;
      }): Promise<CertificateOrderOutcome> => {
        orderedDomains.push(domain.fullDomain);
        // Simulate time budget expiring after the first domain.
        deadline.end(new TimeoutException("time budget reached"));
        return CertificateOrderOutcome.Ordered;
      },
    });

    expect(orderedDomains).toEqual(["a.example.com"]);
  });
});
