// Set required env vars before importing anything that pulls Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.com";
process.env["PROBE_KEY"] = "test-probe-key";
// A probe that keeps its CRLs in 1 MB: five Let's Encrypt-sized CRLs.
process.env["PROBE_CRL_CACHE_MAX_MB"] = "1";

import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      error: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
    },
  };
});

import CertificateRevocationChecker, {
  CRL_CACHE_FULL_WARNING_INTERVAL_IN_MS,
  CertificateRevocationCheckResult,
} from "../../../../Utils/Monitors/CertificateRevocation/CertificateRevocationChecker";
import CertificateInfoParser, {
  CertificateInfo,
} from "../../../../Utils/Monitors/CertificateRevocation/CertificateInfo";
import RevocationHttpClient, {
  RevocationDownload,
  RevocationFetchError,
  RevocationFetchOptions,
} from "../../../../Utils/Monitors/CertificateRevocation/RevocationHttpClient";
import {
  RevocationTestPki,
  cleanupRevocationTestPki,
  generateRevocationTestPki,
} from "./RevocationTestPki";
import { PROBE_CRL_CACHE_MAX_MB } from "../../../../Config";
import logger from "Common/Server/Utils/Logger";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import CertificateRevocationStatus from "Common/Types/Monitor/SSLMonitor/CertificateRevocationStatus";

/*
 * CRLs that do not all fit in PROBE_CRL_CACHE_MAX_MB (#12306): the memory
 * they take stays within it, the CRLs used most stay while the others go,
 * and the probe says so in its log - at most once an hour, naming the
 * setting to raise.
 */

const MINUTE_IN_MS: number = 60 * 1000;
const BUDGET_IN_BYTES: number = 1024 * 1024;

let pki: RevocationTestPki;
// About 180 KB kept: five fit in 1 MB, six do not.
let shardDer: Buffer;
// About 1.3 MB kept: more than the whole budget.
let hugeDer: Buffer;

beforeAll(() => {
  pki = generateRevocationTestPki();
  shardDer = pki.crlListing(5400);
  hugeDer = pki.crlListing(40000);
}, 120000);

afterAll(() => {
  cleanupRevocationTestPki(pki);
});

afterEach(() => {
  jest.restoreAllMocks();
  (logger.warn as jest.Mock).mockClear();
  CertificateRevocationChecker.clearCache();
});

/*
 * The CRL cache's gauges, as the probe registered them: once, at its first
 * check, reading the cache however often it is cleared.
 */
let crlCacheGauges: (() => { entries: number; bytes: number }) | undefined =
  undefined;

interface Probe {
  // A monitor's certificate for each CRL address, made on first use.
  certificateFor: (url: string) => Buffer;
  downloads: Array<string>;
  readGauges: () => { entries: number; bytes: number };
}

// The probe's network and metrics, replaced: each CRL address serves list(url).
function probeServing(list: (url: string) => Buffer): Probe {
  const parse: typeof CertificateInfoParser.parse = CertificateInfoParser.parse;
  const leaf: CertificateInfo = parse(pki.goodLeafDer);
  const certificates: Map<Buffer, CertificateInfo> = new Map<
    Buffer,
    CertificateInfo
  >();
  const byUrl: Map<string, Buffer> = new Map<string, Buffer>();
  const probe: Probe = {
    certificateFor: (url: string): Buffer => {
      let der: Buffer | undefined = byUrl.get(url);

      if (!der) {
        der = Buffer.from(pki.goodLeafDer);
        byUrl.set(url, der);
        certificates.set(der, { ...leaf, ocspUrls: [], crlUrls: [url] });
      }

      return der;
    },
    downloads: [],
    readGauges: (): { entries: number; bytes: number } => {
      return crlCacheGauges ? crlCacheGauges() : { entries: -1, bytes: -1 };
    },
  };

  jest
    .spyOn(CertificateInfoParser, "parse")
    .mockImplementation((der: Buffer): CertificateInfo => {
      return certificates.get(der) || parse(der);
    });

  jest
    .spyOn(RevocationHttpClient, "fetch")
    .mockRejectedValue(new RevocationFetchError("is not asked here"));

  jest
    .spyOn(RevocationHttpClient, "download")
    .mockImplementation(
      async (options: RevocationFetchOptions): Promise<RevocationDownload> => {
        probe.downloads.push(options.url);

        return {
          isUnchanged: false,
          body: list(options.url),
          validators: { etag: '"crl"' },
        };
      },
    );

  jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);

  jest
    .spyOn(AppMetrics, "registerProbeCrlCacheGauges")
    .mockImplementation(
      (read: () => { entries: number; bytes: number }): void => {
        crlCacheGauges = read;
      },
    );

  return probe;
}

async function checkAt(
  probe: Probe,
  url: string,
  time: number,
): Promise<CertificateRevocationCheckResult> {
  jest.spyOn(Date, "now").mockReturnValue(time);

  return await CertificateRevocationChecker.check({
    certificate: probe.certificateFor(url),
    issuer: pki.intermediateDer,
  });
}

function downloadsOf(probe: Probe, url: string): number {
  return probe.downloads.filter((downloaded: string): boolean => {
    return downloaded === url;
  }).length;
}

function warnings(): Array<string> {
  return (logger.warn as jest.Mock).mock.calls.map(
    (call: Array<unknown>): string => {
      return String(call[0]);
    },
  );
}

describe("CRLs that do not fit in PROBE_CRL_CACHE_MAX_MB", () => {
  test("the setting is read from the environment", () => {
    expect(PROBE_CRL_CACHE_MAX_MB).toBe(1);
  });

  test("stay within it, keep the CRLs checked most, and say so once an hour", async () => {
    const probe: Probe = probeServing((): Buffer => {
      return shardDer;
    });
    const startedAt: number = Date.now();
    const hot: Array<string> = [1, 2, 3].map((index: number): string => {
      return `http://crl.revocation-test.example/hot-${index}.crl`;
    });
    const warnedAt: Array<number> = [];
    let largestBytes: number = 0;

    // Three CRLs checked every minute, and a CRL checked once each minute.
    for (let minute: number = 0; minute < 66; minute++) {
      const now: number = startedAt + minute * MINUTE_IN_MS;

      for (const url of hot) {
        expect((await checkAt(probe, url, now)).status).toBe(
          CertificateRevocationStatus.NotRevoked,
        );
      }

      const warningsBefore: number = warnings().length;

      expect(
        (
          await checkAt(
            probe,
            `http://crl.revocation-test.example/once-${minute}.crl`,
            now,
          )
        ).status,
      ).toBe(CertificateRevocationStatus.NotRevoked);

      if (warnings().length > warningsBefore) {
        warnedAt.push(minute);
      }

      largestBytes = Math.max(largestBytes, probe.readGauges().bytes);
      expect(probe.readGauges().entries).toBeLessThanOrEqual(5);
    }

    // The memory never went past the budget, and was nearly all used.
    expect(largestBytes).toBeLessThanOrEqual(BUDGET_IN_BYTES);
    expect(largestBytes).toBeGreaterThan(BUDGET_IN_BYTES * 0.8);

    // The CRLs checked every minute were downloaded once an hour, as they are due.
    for (const url of hot) {
      expect(downloadsOf(probe, url)).toBe(2);
    }

    // The sixth CRL (minute 2) was the first that did not fit; then an hour on.
    expect(warnedAt).toEqual([2, 62]);
    expect(CRL_CACHE_FULL_WARNING_INTERVAL_IN_MS).toBe(60 * MINUTE_IN_MS);
    expect(warnings()[0]).toContain("do not fit in the 1 MB");
    expect(warnings()[0]).toContain("Set PROBE_CRL_CACHE_MAX_MB higher");
  }, 120000);

  test("a CRL larger than the whole budget is not kept, lets no other go, and is said so once", async () => {
    const huge: string = "http://crl.revocation-test.example/huge.crl";
    const small: string = "http://crl.revocation-test.example/small.crl";
    const probe: Probe = probeServing((url: string): Buffer => {
      return url === huge ? hugeDer : pki.crlDer;
    });
    const startedAt: number = Date.now();

    expect(hugeDer.length).toBeGreaterThan(BUDGET_IN_BYTES);

    await checkAt(probe, small, startedAt);

    for (let minute: number = 0; minute < 3; minute++) {
      const result: CertificateRevocationCheckResult = await checkAt(
        probe,
        huge,
        startedAt + minute * MINUTE_IN_MS,
      );

      // Read and answered each time, though not kept.
      expect(result.status).toBe(CertificateRevocationStatus.NotRevoked);
    }

    await checkAt(probe, small, startedAt + 3 * MINUTE_IN_MS);

    expect(downloadsOf(probe, huge)).toBe(3);
    expect(downloadsOf(probe, small)).toBe(1);
    expect(probe.readGauges().entries).toBe(1);
    expect(warnings().length).toBe(1);
  }, 60000);
});
