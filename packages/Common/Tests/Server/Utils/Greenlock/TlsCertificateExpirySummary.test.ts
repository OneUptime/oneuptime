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
      expiringSoon: [],
      expired: [],
      repeatedFailures: [],
    });
  });
});
