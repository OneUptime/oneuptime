// Set required env vars before importing anything that pulls Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.com";
process.env["PROBE_KEY"] = "test-probe-key";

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
  MAX_ANSWER_CACHE_TIME_IN_MS,
} from "../../../../Utils/Monitors/CertificateRevocation/CertificateRevocationChecker";
import CertificateInfoParser, {
  CertificateInfo,
} from "../../../../Utils/Monitors/CertificateRevocation/CertificateInfo";
import Crl, {
  CrlVerification,
} from "../../../../Utils/Monitors/CertificateRevocation/Crl";
import RevocationHttpClient, {
  RevocationDownload,
  RevocationFetchError,
  RevocationFetchOptions,
  RevocationValidators,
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
import { X509Certificate } from "crypto";

/*
 * THE ACCEPTANCE TEST OF #12306: 500 monitors of sites whose certificates
 * name a CRL and no OCSP responder - Let's Encrypt's, since 2025 - spread
 * over 300 CRL addresses, as Let's Encrypt shards its CRLs, each checked
 * every minute for an hour and a minute.
 *
 * The probe kept 64 CRLs, the first kept first let go, so with 300 in turn
 * it downloaded, verified and read a CRL on nearly every check: about
 * 30,000 an hour, of 150 to 310 KB each. Now it keeps each until it is due
 * again (an hour at most), within PROBE_CRL_CACHE_MAX_MB, and then asks
 * whether it has changed.
 *
 * Each CRL is a real one, signed by the test CA and listing 5,400
 * certificates, as a Let's Encrypt CRL lists 3,000 to 7,500. The network is
 * replaced at RevocationHttpClient.download, by a server that answers 304
 * to the ETag it sent, and each monitor's certificate is read as naming its
 * CRL alone.
 */

const MONITORS: number = 500;
const CRL_ADDRESSES: number = 300;
const LISTED_CERTIFICATES: number = 5400;
const MINUTE_IN_MS: number = 60 * 1000;
const ETAG: string = '"crl-of-the-hour"';

let pki: RevocationTestPki;
let listDer: Buffer;

beforeAll(() => {
  pki = generateRevocationTestPki();
  listDer = pki.crlListing(LISTED_CERTIFICATES);
}, 60000);

afterAll(() => {
  cleanupRevocationTestPki(pki);
});

afterEach(() => {
  jest.restoreAllMocks();
  CertificateRevocationChecker.clearCache();
});

function addressOf(index: number): string {
  return `http://crl.revocation-test.example/shard-${index}.crl`;
}

interface Download {
  minute: number;
  url: string;
  isConditional: boolean;
}

interface Simulation {
  // Each monitor's certificate: its own copy of the test leaf, told apart by identity.
  monitors: Array<Buffer>;
  downloads: Array<Download>;
  // Lookups counted, by "cache result".
  lookups: Map<string, number>;
  // The CRL cache's gauges, as the probe registered them.
  readGauges: () => { entries: number; bytes: number };
  minute: number;
}

function simulate(): Simulation {
  const parse: typeof CertificateInfoParser.parse = CertificateInfoParser.parse;
  const leaf: CertificateInfo = parse(pki.goodLeafDer);
  const certificates: Map<Buffer, CertificateInfo> = new Map<
    Buffer,
    CertificateInfo
  >();
  const simulation: Simulation = {
    monitors: [],
    downloads: [],
    lookups: new Map<string, number>(),
    readGauges: (): { entries: number; bytes: number } => {
      return { entries: -1, bytes: -1 };
    },
    minute: 0,
  };

  for (let index: number = 0; index < MONITORS; index++) {
    const der: Buffer = Buffer.from(pki.goodLeafDer);

    certificates.set(der, {
      ...leaf,
      ocspUrls: [],
      crlUrls: [addressOf(index % CRL_ADDRESSES)],
    });
    simulation.monitors.push(der);
  }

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
      async (
        options: RevocationFetchOptions,
        validators?: RevocationValidators,
      ): Promise<RevocationDownload> => {
        simulation.downloads.push({
          minute: simulation.minute,
          url: options.url,
          isConditional: validators !== undefined,
        });

        if (validators?.etag === ETAG) {
          return { isUnchanged: true };
        }

        return {
          isUnchanged: false,
          body: listDer,
          validators: { etag: ETAG },
        };
      },
    );

  jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);

  jest
    .spyOn(AppMetrics, "getProbeCertificateRevocationCacheCounter")
    .mockReturnValue({
      add: (value: number, attributes?: Record<string, unknown>): void => {
        const key: string = `${String(attributes?.["cache"])} ${String(attributes?.["result"])}`;

        simulation.lookups.set(key, (simulation.lookups.get(key) || 0) + value);
      },
    } as unknown as ReturnType<
      typeof AppMetrics.getProbeCertificateRevocationCacheCounter
    >);

  jest
    .spyOn(AppMetrics, "registerProbeCrlCacheGauges")
    .mockImplementation(
      (read: () => { entries: number; bytes: number }): void => {
        simulation.readGauges = read;
      },
    );

  return simulation;
}

async function checkEveryMonitor(
  simulation: Simulation,
  startedAt: number,
): Promise<Map<CertificateRevocationStatus, number>> {
  const statuses: Map<CertificateRevocationStatus, number> = new Map<
    CertificateRevocationStatus,
    number
  >();

  jest
    .spyOn(Date, "now")
    .mockReturnValue(startedAt + simulation.minute * MINUTE_IN_MS);

  for (const certificate of simulation.monitors) {
    const status: CertificateRevocationStatus = (
      await CertificateRevocationChecker.check({
        certificate: certificate,
        issuer: pki.intermediateDer,
      })
    ).status;

    statuses.set(status, (statuses.get(status) || 0) + 1);
  }

  return statuses;
}

function downloadsIn(
  simulation: Simulation,
  fromMinute: number,
  toMinute: number,
): Array<Download> {
  return simulation.downloads.filter((download: Download): boolean => {
    return download.minute >= fromMinute && download.minute < toMinute;
  });
}

describe("500 monitors over 300 CRLs, checked every minute", () => {
  test("the list each CRL is checked against is a Let's Encrypt-sized one", () => {
    const verification: CrlVerification = Crl.verify({
      der: listDer,
      certificate: CertificateInfoParser.parse(pki.goodLeafDer),
      issuerCertificate: new X509Certificate(pki.intermediateDer),
    });

    expect(verification.isVerified).toBe(true);

    if (verification.isVerified) {
      // The revoked leaf, and the certificates listed beside it.
      expect(Crl.countEntries(verification.crl)).toBe(LISTED_CERTIFICATES + 1);
      expect(listDer.length).toBeGreaterThan(150 * 1024);
      // About 34 bytes kept a certificate: 300 of them fit in 64 MB.
      expect(Crl.retainedBytes(verification.crl) * CRL_ADDRESSES).toBeLessThan(
        64 * 1024 * 1024,
      );
    }
  });

  test("download each CRL once in the hour, ask once in the next whether it changed, and keep them all within the budget", async () => {
    const simulation: Simulation = simulate();
    const startedAt: number = Date.now();
    const hour: number = MAX_ANSWER_CACHE_TIME_IN_MS / MINUTE_IN_MS;

    // The first hour, and the first minute of the next.
    for (
      simulation.minute = 0;
      simulation.minute <= hour;
      simulation.minute++
    ) {
      const statuses: Map<CertificateRevocationStatus, number> =
        await checkEveryMonitor(simulation, startedAt);

      // Every check had its answer from the CRL: the leaf is not listed.
      expect(statuses.get(CertificateRevocationStatus.NotRevoked)).toBe(
        MONITORS,
      );
    }

    const checks: number = MONITORS * (hour + 1);

    // The first hour: each CRL downloaded once, by the first check that needed it.
    const firstHour: Array<Download> = downloadsIn(simulation, 0, hour);

    expect(firstHour.length).toBe(CRL_ADDRESSES);
    expect(
      new Set(
        firstHour.map((download: Download): string => {
          return download.url;
        }),
      ).size,
    ).toBe(CRL_ADDRESSES);
    expect(
      firstHour.filter((download: Download): boolean => {
        return download.isConditional;
      }).length,
    ).toBe(0);
    // All in the first minute: none was let go of and downloaded again.
    expect(downloadsIn(simulation, 1, hour).length).toBe(0);

    // An hour on, each is asked once whether it changed, and none is sent again.
    const nextHour: Array<Download> = downloadsIn(simulation, hour, hour + 1);

    expect(nextHour.length).toBe(CRL_ADDRESSES);
    expect(
      nextHour.every((download: Download): boolean => {
        return download.isConditional;
      }),
    ).toBe(true);

    // The lookups the probe counts say the same.
    expect(Object.fromEntries(simulation.lookups)).toEqual({
      "crl miss": CRL_ADDRESSES,
      "crl not_modified": CRL_ADDRESSES,
      "crl hit": checks - 2 * CRL_ADDRESSES,
    });

    // All 300 kept, within the budget, and none let go of early.
    const gauges: { entries: number; bytes: number } = simulation.readGauges();

    expect(gauges.entries).toBe(CRL_ADDRESSES);
    expect(gauges.bytes).toBeGreaterThan(0);
    expect(gauges.bytes).toBeLessThanOrEqual(
      PROBE_CRL_CACHE_MAX_MB * 1024 * 1024,
    );
    expect(logger.warn).not.toHaveBeenCalled();
  }, 180000);
});
