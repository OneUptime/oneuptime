import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import { IncomingMessage, ServerResponse } from "http";
import https from "https";
import { AddressInfo } from "net";
import StorageArrayCollectionErrorCode from "Common/Types/StorageArray/Collection/StorageArrayCollectionErrorCode";
import {
  StorageArrayCollectionJob,
  StorageArrayCollectionReport,
  StorageArrayConnectionTestJob,
  StorageArrayConnectionTestReport,
} from "Common/Types/StorageArray/Collection/StorageArrayProbeCollection";
import StorageSystem from "Common/Types/StorageArray/StorageSystem";
import { HpeNimblePoller } from "../../../../../Utils/StorageArray/HPE/Nimble/HpeNimblePoller";
import {
  DEFAULT_STORAGE_ARRAY_POLLER_DEPENDENCIES,
  StorageArrayHttpResponse,
  StorageArrayPollerDependencies,
} from "../../../../../Utils/StorageArray/StorageArrayTransport";
import {
  TestCertificate,
  makeSelfSignedCertificate,
} from "../../../VMware/Helpers/TestCertificates";
import {
  FakeHpeNimbleServer,
  createFakeHpeNimble,
} from "./Helpers/FakeHpeNimble";

/*
 * HpeNimblePoller over the probe's real TLS transport against a loopback HTTPS
 * Nimble OS REST API server presenting a self-signed certificate (#11856).
 * Credentials are never transmitted until the certificate is publicly trusted
 * or explicitly pinned by SHA-256 fingerprint.
 */

const HOST: string = "alletra6030.test";

const arrayCertificate: TestCertificate = makeSelfSignedCertificate(
  HOST,
  `DNS:${HOST},IP:127.0.0.1`,
);
const otherCertificate: TestCertificate =
  makeSelfSignedCertificate("other-nimble.test");

let fake: FakeHpeNimbleServer;
let server: https.Server;
let port: number;

function dependencies(): StorageArrayPollerDependencies {
  return {
    ...DEFAULT_STORAGE_ARRAY_POLLER_DEPENDENCIES,
    resolve: async (): Promise<Array<string>> => {
      return ["127.0.0.1"];
    },
    now: (): Date => {
      return new Date("2026-12-01T11:00:00.000Z");
    },
  };
}

function testJob(
  overrides: Partial<StorageArrayConnectionTestJob> = {},
): StorageArrayConnectionTestJob {
  return {
    storageArrayConnectionTestId: "nimble-tls-test-1",
    storageSystem: StorageSystem.HpeNimble,
    address: `https://${HOST}:${port}`,
    username: "oneuptime",
    password: "secret-password",
    ...overrides,
  };
}

function collectJob(
  overrides: Partial<StorageArrayCollectionJob> = {},
): StorageArrayCollectionJob {
  return {
    storageArrayConnectionId: "nimble-tls-conn-1",
    connectionName: "Alletra 6030 TLS",
    storageSystem: StorageSystem.HpeNimble,
    address: `https://${HOST}:${port}`,
    username: "oneuptime",
    password: "secret-password",
    collectionIntervalInMinutes: 5,
    settingsVersion: 1,
    ...overrides,
  };
}

beforeAll(async () => {
  fake = createFakeHpeNimble();
  server = https.createServer(
    {
      key: arrayCertificate.key,
      cert: arrayCertificate.cert,
    },
    (req: IncomingMessage, res: ServerResponse) => {
      const chunks: Array<Buffer> = [];
      req.on("data", (chunk: Buffer) => {
        chunks.push(chunk);
      });
      req.on("end", () => {
        const headers: Record<string, string> = {};
        for (const [k, v] of Object.entries(req.headers)) {
          if (typeof v === "string") {
            headers[k] = v;
            if (k.toLowerCase() === "x-auth-token") {
              headers["X-Auth-Token"] = v;
            }
          }
        }
        fake
          .transport({
            method: (req.method || "GET") as "GET" | "POST" | "DELETE",
            path: req.url || "/",
            headers,
            body:
              chunks.length > 0
                ? Buffer.concat(chunks).toString("utf8")
                : undefined,
          })
          .then((resp: StorageArrayHttpResponse) => {
            res.writeHead(resp.status, resp.headers);
            res.end(resp.body);
          })
          .catch((err: unknown) => {
            res.writeHead(500);
            res.end(String(err));
          });
      });
    },
  );

  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", () => {
      port = (server.address() as AddressInfo).port;
      resolve();
    });
  });
});

afterAll(async () => {
  await new Promise<void>((resolve: () => void) => {
    server.close(() => {
      resolve();
    });
  });
});

describe("HpeNimblePoller over real HTTPS", () => {
  test("refuses an untrusted self-signed certificate before sending credentials and returns its fingerprint", async () => {
    const poller: HpeNimblePoller = new HpeNimblePoller({
      dependencies: dependencies(),
    });
    const callsBefore: number = fake.calls.length;

    const report: StorageArrayConnectionTestReport =
      await poller.test(testJob());

    expect(report.status).toBe("Failed");
    expect(report.errorCode).toBe(
      StorageArrayCollectionErrorCode.UntrustedCertificate,
    );
    expect(report.presentedCertificate).toMatchObject({
      fingerprint256: arrayCertificate.fingerprint256,
      isSelfSigned: true,
    });
    expect(report.errorMessage).toContain(arrayCertificate.fingerprint256);
    expect(report.errorMessage).not.toContain("secret-password");
    expect(fake.calls.length).toBe(callsBefore);
  });

  test("logs in, inspects, collects and logs out once the SHA-256 fingerprint is trusted", async () => {
    const poller: HpeNimblePoller = new HpeNimblePoller({
      dependencies: dependencies(),
    });

    const testReport: StorageArrayConnectionTestReport = await poller.test(
      testJob({
        trustedCertificateFingerprint: arrayCertificate.fingerprint256,
      }),
    );
    expect(testReport.status).toBe("Succeeded");
    expect(testReport.summary?.arrays[0]?.id).toBe("AF-209999");

    // Also accepts unseparated lowercase hex fingerprint.
    const collectReport: StorageArrayCollectionReport = await poller.collect(
      collectJob({
        trustedCertificateFingerprint: arrayCertificate.fingerprint256
          .replace(/:/g, "")
          .toLowerCase(),
      }),
    );
    expect(collectReport.status).toBe("Succeeded");
    expect(collectReport.resourceMetrics).toHaveLength(1);
    expect(fake.activeSessions()).toBe(0);
  });

  test("refuses a rotated certificate with CertificateChanged before sending credentials", async () => {
    const poller: HpeNimblePoller = new HpeNimblePoller({
      dependencies: dependencies(),
    });
    const callsBefore: number = fake.calls.length;

    const report: StorageArrayConnectionTestReport = await poller.test(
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
    expect(fake.calls.length).toBe(callsBefore);
  });
});
