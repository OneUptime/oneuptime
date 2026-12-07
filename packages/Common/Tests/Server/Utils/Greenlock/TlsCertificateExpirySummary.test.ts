import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AcmeCertificate from "../../../../Models/DatabaseModels/AcmeCertificate";
import AcmeCertificateService from "../../../../Server/Services/AcmeCertificateService";
import CertificateOrderFailures from "../../../../Server/Utils/Greenlock/CertificateOrderFailures";
import GreenlockUtil, {
  TlsCertificateDiagnosticItem,
  TlsCertificateExpirySummary,
} from "../../../../Server/Utils/Greenlock/Greenlock";
import { useInMemoryRedis } from "./InMemoryRedis";
import { CertificateOrderFailureCause } from "../../../../Types/CustomDomain/CertificateOrderFailureCause";

jest.mock("../../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    __esModule: true,
    Host: "oneuptime.acme.com:8443",
  };
});

const NOW: Date = new Date("2026-12-02T12:00:00.000Z");

function daysFromNow(days: number): Date {
  return new Date(NOW.getTime() + days * 24 * 60 * 60 * 1000);
}

describe("GreenlockUtil.getTlsCertificateExpirySummary", () => {
  beforeEach(() => {
    useInMemoryRedis();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("summarizes healthy, expiring-soon (<=14d), expired, primary host, and repeated renewal failures while excluding internal sentinel rows", async () => {
    const findAllSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(AcmeCertificateService, "findAllBy")
      .mockResolvedValue([
        {
          domain: AcmeCertificate.ACME_ACCOUNT_KEY_RECORD_DOMAIN,
          expiresAt: new Date("9999-12-31T23:59:59.000Z"),
        },
        {
          domain: "expired.acme.com",
          expiresAt: daysFromNow(-2),
        },
        {
          domain: "OneUptime.Acme.Com",
          expiresAt: daysFromNow(5),
        },
        // Duplicate domain row with older expiry must be deduplicated in favor of latest.
        {
          domain: "status.acme.com",
          expiresAt: daysFromNow(3),
        },
        {
          domain: "status.acme.com",
          expiresAt: daysFromNow(60),
        },
        // Exactly at the 14-day threshold counts as expiring_soon.
        {
          domain: "boundary.acme.com",
          expiresAt: daysFromNow(14),
        },
        {
          domain: "healthy.acme.com",
          expiresAt: daysFromNow(45),
        },
      ] as never);

    for (let i: number = 0; i < 3; i++) {
      await CertificateOrderFailures.record({
        domain: "oneuptime.acme.com",
        error: "CAA record forbids Let's Encrypt",
        now: NOW,
      });
    }
    await CertificateOrderFailures.record({
      domain: "healthy.acme.com",
      error: "transient DNS timeout",
      now: NOW,
    });

    const summary: TlsCertificateExpirySummary =
      await GreenlockUtil.getTlsCertificateExpirySummary({ now: NOW });

    // Must never select certificateKey or certificate PEMs.
    expect(findAllSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        select: {
          domain: true,
          expiresAt: true,
          issuedAt: true,
        },
      }),
    );

    expect(summary.checkedAt).toEqual(NOW);
    expect(summary.warningThresholdDays).toBe(14);
    expect(summary.repeatedFailureThreshold).toBe(3);
    expect(summary.primaryHostDomain).toBe("oneuptime.acme.com");
    expect(summary.totalCertificates).toBe(5);
    expect(summary.expiredCount).toBe(1);
    expect(summary.expiringSoonCount).toBe(2);
    expect(summary.healthyCount).toBe(2);
    expect(summary.repeatedFailureCount).toBe(1);

    expect(
      summary.expired.map((item: TlsCertificateDiagnosticItem) => {
        return item.domain;
      }),
    ).toEqual(["expired.acme.com"]);
    expect(
      summary.expiringSoon.map((item: TlsCertificateDiagnosticItem) => {
        return item.domain;
      }),
    ).toEqual(["oneuptime.acme.com", "boundary.acme.com"]);

    expect(summary.primaryHostCertificate).toMatchObject({
      domain: "oneuptime.acme.com",
      isPrimaryHost: true,
      status: "expiring_soon",
      daysUntilExpiry: 5,
      recentOrderFailures: 3,
      lastOrderError: "CAA record forbids Let's Encrypt",
    });

    expect(
      summary.repeatedFailures.map((item: TlsCertificateDiagnosticItem) => {
        return item.domain;
      }),
    ).toEqual(["oneuptime.acme.com"]);
  });

  test("supports custom thresholds and degrades cleanly on empty table", async () => {
    jest
      .spyOn(AcmeCertificateService, "findAllBy")
      .mockResolvedValue([] as never);

    const summary: TlsCertificateExpirySummary =
      await GreenlockUtil.getTlsCertificateExpirySummary({
        now: NOW,
        warningThresholdDays: 30,
        repeatedFailureThreshold: 2,
        primaryHost: "custom.example.org",
      });

    expect(summary).toEqual({
      checkedAt: NOW,
      warningThresholdDays: 30,
      repeatedFailureThreshold: 2,
      totalCertificates: 0,
      healthyCount: 0,
      expiringSoonCount: 0,
      expiredCount: 0,
      repeatedFailureCount: 0,
      primaryHostDomain: "custom.example.org",
      primaryHostCertificate: null,
      primaryHostNotIssued: null,
      expiringSoon: [],
      expired: [],
      repeatedFailures: [],
    });
  });

  /*
   * #12984: an ACME server of your own may issue for a day (step-ca's
   * default). Such a certificate expires soon in the same share of its life
   * as a 90-day one does in 14 days, not all its life.
   */
  test("a certificate that lives a day expires soon only in the last share of its life", async () => {
    const hoursFromNow: (hours: number) => Date = (hours: number): Date => {
      return new Date(NOW.getTime() + hours * 60 * 60 * 1000);
    };

    jest.spyOn(AcmeCertificateService, "findAllBy").mockResolvedValue([
      {
        domain: "oneuptime.acme.com",
        issuedAt: hoursFromNow(-12),
        expiresAt: hoursFromNow(12),
      },
      {
        domain: "status.acme.com",
        issuedAt: hoursFromNow(-21),
        expiresAt: hoursFromNow(3),
      },
    ] as never);

    const summary: TlsCertificateExpirySummary =
      await GreenlockUtil.getTlsCertificateExpirySummary({ now: NOW });

    expect(summary.healthyCount).toBe(1);
    expect(
      summary.expiringSoon.map((item: TlsCertificateDiagnosticItem) => {
        return item.domain;
      }),
    ).toEqual(["status.acme.com"]);
  });

  /*
   * #12970: with PROVISION_SSL=true, HOST's first order failed - it has no
   * certificate yet, and people get the ingress's temporary one - so Admin
   * Health can say so, with Let's Encrypt's reason.
   */
  test("HOST's failed first order, with no certificate yet, is in the summary with its reason", async () => {
    jest
      .spyOn(AcmeCertificateService, "findAllBy")
      .mockResolvedValue([] as never);

    await CertificateOrderFailures.record({
      domain: "oneuptime.acme.com",
      error: "CAA record forbids Let's Encrypt",
      cause: CertificateOrderFailureCause.Caa,
      now: NOW,
    });

    const summary: TlsCertificateExpirySummary =
      await GreenlockUtil.getTlsCertificateExpirySummary({
        now: NOW,
        provisionSsl: true,
      });

    expect(summary.primaryHostCertificate).toBeNull();
    expect(summary.primaryHostNotIssued).toEqual({
      domain: "oneuptime.acme.com",
      recentOrderFailures: 1,
      lastOrderError: "CAA record forbids Let's Encrypt",
      lastOrderCause: CertificateOrderFailureCause.Caa,
      lastOrderFailedAt: NOW,
    });

    // Without PROVISION_SSL, HOST's certificate is not OneUptime's to order.
    expect(
      (
        await GreenlockUtil.getTlsCertificateExpirySummary({
          now: NOW,
          provisionSsl: false,
        })
      ).primaryHostNotIssued,
    ).toBeNull();
  });
});

describe("GreenlockUtil.getPrimaryHostTlsCertificateDiagnostic", () => {
  beforeEach(() => {
    useInMemoryRedis();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("queries only the primary HOST certificate, never scans all certificates, and ignores tenant custom domains (#13012)", async () => {
    const findAllSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      AcmeCertificateService,
      "findAllBy",
    );
    const findBySpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(AcmeCertificateService, "findBy")
      .mockResolvedValue([
        // Older row for the primary host must lose to the newer expiry.
        {
          domain: "OneUptime.Acme.Com",
          expiresAt: daysFromNow(2),
        },
        {
          domain: "oneuptime.acme.com",
          expiresAt: daysFromNow(6),
        },
        // Any stray tenant custom domain row returned must be ignored.
        {
          domain: "status.company.com",
          expiresAt: daysFromNow(-5),
        },
      ] as never);

    for (let i: number = 0; i < 3; i++) {
      await CertificateOrderFailures.record({
        domain: "oneuptime.acme.com",
        error: "HTTP-01 challenge timed out",
        now: NOW,
      });
    }
    await CertificateOrderFailures.record({
      domain: "status.company.com",
      error: "DNS does not point to OneUptime",
      now: NOW,
    });

    const item: TlsCertificateDiagnosticItem | null =
      await GreenlockUtil.getPrimaryHostTlsCertificateDiagnostic({ now: NOW });

    expect(findAllSpy).not.toHaveBeenCalled();
    expect(findBySpy).toHaveBeenCalledWith(
      expect.objectContaining({
        select: {
          domain: true,
          expiresAt: true,
          issuedAt: true,
        },
      }),
    );

    expect(item).toMatchObject({
      domain: "oneuptime.acme.com",
      isPrimaryHost: true,
      status: "expiring_soon",
      daysUntilExpiry: 6,
      recentOrderFailures: 3,
      lastOrderError: "HTTP-01 challenge timed out",
    });
  });

  test("returns null when the primary host has no ACME certificate (e.g. external TLS) even if custom domains expired", async () => {
    jest.spyOn(AcmeCertificateService, "findBy").mockResolvedValue([
      {
        domain: "status.company.com",
        expiresAt: daysFromNow(-10),
      },
    ] as never);

    const item: TlsCertificateDiagnosticItem | null =
      await GreenlockUtil.getPrimaryHostTlsCertificateDiagnostic({ now: NOW });

    expect(item).toBeNull();
  });

  test("reports expired and healthy primary host certificates accurately and returns null on empty host", async () => {
    jest.spyOn(AcmeCertificateService, "findBy").mockResolvedValueOnce([
      {
        domain: "app.example.org",
        expiresAt: daysFromNow(-3),
      },
    ] as never);

    const expired: TlsCertificateDiagnosticItem | null =
      await GreenlockUtil.getPrimaryHostTlsCertificateDiagnostic({
        now: NOW,
        primaryHost: "app.example.org:443",
      });

    expect(expired).toMatchObject({
      domain: "app.example.org",
      isPrimaryHost: true,
      status: "expired",
      daysUntilExpiry: -3,
      recentOrderFailures: 0,
    });

    jest.spyOn(AcmeCertificateService, "findBy").mockResolvedValueOnce([
      {
        domain: "app.example.org",
        expiresAt: daysFromNow(60),
      },
    ] as never);

    const healthy: TlsCertificateDiagnosticItem | null =
      await GreenlockUtil.getPrimaryHostTlsCertificateDiagnostic({
        now: NOW,
        primaryHost: "app.example.org",
      });

    expect(healthy).toMatchObject({
      domain: "app.example.org",
      isPrimaryHost: true,
      status: "healthy",
      daysUntilExpiry: 60,
      recentOrderFailures: 0,
    });

    const emptyHost: TlsCertificateDiagnosticItem | null =
      await GreenlockUtil.getPrimaryHostTlsCertificateDiagnostic({
        now: NOW,
        primaryHost: "   ",
      });

    expect(emptyHost).toBeNull();
  });

  test("a certificate of a shorter life expires soon at the same share of it (#12984), and comes with the cause of its last failed order (#12969)", async () => {
    // A 30-day certificate (HashiCorp Vault's default): 14 days of 90 are 4.7 of 30.
    jest.spyOn(AcmeCertificateService, "findBy").mockResolvedValueOnce([
      {
        domain: "oneuptime.acme.com",
        issuedAt: daysFromNow(-25),
        expiresAt: daysFromNow(5),
      },
    ] as never);

    expect(
      await GreenlockUtil.getPrimaryHostTlsCertificateDiagnostic({ now: NOW }),
    ).toMatchObject({ status: "healthy", daysUntilExpiry: 5 });

    jest.spyOn(AcmeCertificateService, "findBy").mockResolvedValueOnce([
      {
        domain: "oneuptime.acme.com",
        issuedAt: daysFromNow(-27),
        expiresAt: daysFromNow(3),
      },
    ] as never);

    await CertificateOrderFailures.record({
      domain: "oneuptime.acme.com",
      error: "CAA record forbids the ACME server",
      cause: CertificateOrderFailureCause.Caa,
      now: NOW,
    });

    expect(
      await GreenlockUtil.getPrimaryHostTlsCertificateDiagnostic({ now: NOW }),
    ).toMatchObject({
      status: "expiring_soon",
      daysUntilExpiry: 3,
      recentOrderFailures: 1,
      lastOrderCause: CertificateOrderFailureCause.Caa,
    });
  });
});

/*
 * #12970: with PROVISION_SSL=true, HOST's first order failed - it has no
 * certificate yet, and people get the ingress's temporary one - so Admin
 * Health says so, with Let's Encrypt's reason, reading only HOST's failures.
 */
describe("GreenlockUtil.getPrimaryHostTlsCertificateNotIssued", () => {
  beforeEach(() => {
    useInMemoryRedis();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("HOST's failed first order is said with its reason and its cause", async () => {
    await CertificateOrderFailures.record({
      domain: "oneuptime.acme.com",
      error: "CAA record forbids Let's Encrypt",
      cause: CertificateOrderFailureCause.Caa,
      now: NOW,
    });

    expect(
      await GreenlockUtil.getPrimaryHostTlsCertificateNotIssued({
        provisionSsl: true,
      }),
    ).toEqual({
      domain: "oneuptime.acme.com",
      recentOrderFailures: 1,
      lastOrderError: "CAA record forbids Let's Encrypt",
      lastOrderCause: CertificateOrderFailureCause.Caa,
      lastOrderFailedAt: NOW,
    });

    // Without PROVISION_SSL, HOST's certificate is not OneUptime's to order.
    expect(
      await GreenlockUtil.getPrimaryHostTlsCertificateNotIssued({
        provisionSsl: false,
      }),
    ).toBeNull();
  });

  test("no failed order of HOST's, or no HOST, is nothing to say", async () => {
    await CertificateOrderFailures.record({
      domain: "status.company.com",
      error: "DNS does not point to OneUptime",
      now: NOW,
    });

    expect(
      await GreenlockUtil.getPrimaryHostTlsCertificateNotIssued({
        provisionSsl: true,
      }),
    ).toBeNull();
    expect(
      await GreenlockUtil.getPrimaryHostTlsCertificateNotIssued({
        provisionSsl: true,
        primaryHost: "   ",
      }),
    ).toBeNull();
  });
});
