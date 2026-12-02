import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import StorageArrayCollectionErrorCode from "Common/Types/StorageArray/Collection/StorageArrayCollectionErrorCode";
import {
  StorageArrayCollectionJob,
  StorageArrayCollectionReport,
  StorageArrayConnectionTestJob,
  StorageArrayConnectionTestReport,
} from "Common/Types/StorageArray/Collection/StorageArrayProbeCollection";
import StorageSystem from "Common/Types/StorageArray/StorageSystem";
import { HpeWsapiPoller } from "../../../../../Utils/StorageArray/HPE/Wsapi/HpeWsapiPoller";
import {
  DEFAULT_STORAGE_ARRAY_POLLER_DEPENDENCIES,
  StorageArrayPollerDependencies,
} from "../../../../../Utils/StorageArray/StorageArrayTransport";
import {
  TestCertificate,
  makeSelfSignedCertificate,
} from "../../../VMware/Helpers/TestCertificates";
import FakeHpeWsapi, {
  DEFAULT_PASSWORD,
  DEFAULT_USER,
  makeAlletra9040Options,
} from "./Helpers/FakeHpeWsapi";

/*
 * HpeWsapiPoller over the probe's real TLS transport against a loopback HTTPS
 * WSAPI server presenting a self-signed certificate (#11842). Credentials are
 * never transmitted until the certificate is publicly trusted or explicitly
 * pinned by SHA-256 fingerprint.
 */

const HOST: string = "alletra.test";

const arrayCertificate: TestCertificate = makeSelfSignedCertificate(
  HOST,
  `DNS:${HOST},IP:127.0.0.1`,
);
const otherCertificate: TestCertificate =
  makeSelfSignedCertificate("other-array.test");

let server: FakeHpeWsapi;
let port: number;

function dependencies(): StorageArrayPollerDependencies {
  return {
    ...DEFAULT_STORAGE_ARRAY_POLLER_DEPENDENCIES,
    resolve: async (): Promise<Array<string>> => {
      return ["127.0.0.1"];
    },
    now: (): Date => {
      return new Date("2026-12-01T10:00:00.000Z");
    },
  };
}

function testJob(
  overrides: Partial<StorageArrayConnectionTestJob> = {},
): StorageArrayConnectionTestJob {
  return {
    storageArrayConnectionTestId: "tls-test-1",
    storageSystem: StorageSystem.Hpe3par,
    address: `https://${HOST}:${port}`,
    username: DEFAULT_USER,
    password: DEFAULT_PASSWORD,
    ...overrides,
  };
}

function collectionJob(
  overrides: Partial<StorageArrayCollectionJob> = {},
): StorageArrayCollectionJob {
  return {
    storageArrayConnectionId: "tls-conn-1",
    connectionName: "Alletra TLS",
    storageSystem: StorageSystem.Hpe3par,
    address: `https://${HOST}:${port}`,
    username: DEFAULT_USER,
    password: DEFAULT_PASSWORD,
    collectionIntervalInMinutes: 5,
    settingsVersion: 1,
    ...overrides,
  };
}

beforeAll(async () => {
  server = new FakeHpeWsapi(makeAlletra9040Options());
  port = await server.listen(arrayCertificate);
});

afterAll(async () => {
  await server.close();
});

describe("HpeWsapiPoller over real HTTPS", () => {
  test("refuses an untrusted self-signed certificate before sending credentials and returns its fingerprint", async () => {
    const before: number = server.requests.length;
    const report: StorageArrayConnectionTestReport = await new HpeWsapiPoller({
      dependencies: dependencies(),
    }).test(testJob());

    expect(report.status).toBe("Failed");
    expect(report.errorCode).toBe(
      StorageArrayCollectionErrorCode.UntrustedCertificate,
    );
    expect(report.presentedCertificate).toMatchObject({
      fingerprint256: arrayCertificate.fingerprint256,
      isSelfSigned: true,
    });
    expect(report.errorMessage).toContain(arrayCertificate.fingerprint256);
    expect(report.errorMessage).not.toContain(DEFAULT_PASSWORD);
    // Zero HTTP requests reached the array before certificate pinning.
    expect(server.requests.length).toBe(before);
  });

  test("logs in, inspects, collects and logs out once the SHA-256 fingerprint is trusted", async () => {
    const poller: HpeWsapiPoller = new HpeWsapiPoller({
      dependencies: dependencies(),
    });

    const testReport: StorageArrayConnectionTestReport = await poller.test(
      testJob({
        trustedCertificateFingerprint: arrayCertificate.fingerprint256,
      }),
    );
    expect(testReport.status).toBe("Succeeded");
    expect(testReport.summary?.arrays[0]?.id).toBe("4UW0012345");

    // Also accepts unseparated lowercase hex fingerprint.
    const collectReport: StorageArrayCollectionReport = await poller.collect(
      collectionJob({
        trustedCertificateFingerprint: arrayCertificate.fingerprint256
          .replace(/:/g, "")
          .toLowerCase(),
      }),
    );
    expect(collectReport.status).toBe("Succeeded");
    expect(collectReport.resourceMetrics).toHaveLength(1);
    expect(server.activeSessions.size).toBe(0);
  });

  test("refuses a rotated certificate with CertificateChanged before sending credentials", async () => {
    const before: number = server.requests.length;
    const report: StorageArrayConnectionTestReport = await new HpeWsapiPoller({
      dependencies: dependencies(),
    }).test(
      testJob({
        trustedCertificateFingerprint: otherCertificate.fingerprint256,
      }),
    );

    expect(report.status).toBe("Failed");
    expect(report.errorCode).toBe(
      StorageArrayCollectionErrorCode.CertificateChanged,
    );
    expect(report.presentedCertificate?.fingerprint256).toBe(
      arrayCertificate.fingerprint256,
    );
    expect(server.requests.length).toBe(before);
  });
});
