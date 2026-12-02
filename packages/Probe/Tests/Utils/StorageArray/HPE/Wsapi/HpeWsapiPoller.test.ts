import { describe, expect, test } from "@jest/globals";
import StorageArrayCollectionErrorCode from "Common/Types/StorageArray/Collection/StorageArrayCollectionErrorCode";
import {
  StorageArrayCollectionJob,
  StorageArrayCollectionReport,
  StorageArrayConnectionTestJob,
  StorageArrayConnectionTestReport,
} from "Common/Types/StorageArray/Collection/StorageArrayProbeCollection";
import { HpeWsapiKind } from "Common/Types/StorageArray/Platforms/HPE/Wsapi/HpeWsapiSeries";
import StorageArrayResourceKind from "Common/Types/StorageArray/StorageArrayResourceKind";
import StorageSystem from "Common/Types/StorageArray/StorageSystem";
import { HpeWsapiPoller } from "../../../../../Utils/StorageArray/HPE/Wsapi/HpeWsapiPoller";
import StorageArrayPollers from "../../../../../Utils/StorageArray/StorageArrayPollers";
import {
  StorageArrayPollerDependencies,
  StorageArrayTransportHandle,
} from "../../../../../Utils/StorageArray/StorageArrayTransport";
import FakeHpeWsapi, {
  DEFAULT_PASSWORD,
  DEFAULT_USER,
  makeAlletra9040Options,
} from "./Helpers/FakeHpeWsapi";

function makeDependencies(
  server: FakeHpeWsapi,
): Partial<StorageArrayPollerDependencies> {
  return {
    resolve: async (): Promise<Array<string>> => {
      return ["10.20.30.40"];
    },
    createTransport: (): StorageArrayTransportHandle => {
      return {
        transport: server.transport(),
        close: (): void => {},
      };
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
    storageArrayConnectionTestId: "test-hpe-1",
    storageSystem: StorageSystem.Hpe3par,
    address: "https://alletra.example.com",
    username: DEFAULT_USER,
    password: DEFAULT_PASSWORD,
    ...overrides,
  };
}

function collectionJob(
  overrides: Partial<StorageArrayCollectionJob> = {},
): StorageArrayCollectionJob {
  return {
    storageArrayConnectionId: "conn-hpe-1",
    connectionName: "Alletra Prod",
    storageSystem: StorageSystem.Hpe3par,
    address: "https://alletra.example.com",
    username: DEFAULT_USER,
    password: DEFAULT_PASSWORD,
    collectionIntervalInMinutes: 5,
    settingsVersion: 1,
    ...overrides,
  };
}

describe("HpeWsapiPoller registration and collection", () => {
  test("is registered in StorageArrayPollers for hpe.3par", () => {
    expect(
      StorageArrayPollers.getPoller(StorageSystem.Hpe3par)?.storageSystem,
    ).toBe(StorageSystem.Hpe3par);
  });

  test("test() logs in, inspects array summary and System Reporter, and always logs out", async () => {
    const server: FakeHpeWsapi = new FakeHpeWsapi(makeAlletra9040Options());
    const poller: HpeWsapiPoller = new HpeWsapiPoller({
      dependencies: makeDependencies(server),
    });

    const report: StorageArrayConnectionTestReport =
      await poller.test(testJob());

    expect(report.status).toBe("Succeeded");
    expect(report.summary?.serverProductName).toBe("HPE WSAPI");
    expect(report.summary?.serverVersion).toBe("1.9.5");
    expect(report.summary?.arrays).toHaveLength(1);
    expect(report.summary?.arrays[0]).toMatchObject({
      id: "4UW0012345",
      model: "HPE Alletra 9040",
      osVersion: "9.5.12.5",
      isLocal: true,
      isPerformanceCollected: true,
      counts: {
        [HpeWsapiKind.Cpg]: 2,
        [StorageArrayResourceKind.Volume]: 2,
      },
    });
    // Session cleanly terminated via DELETE /api/v1/credentials/<key>.
    expect(server.logoutCount).toBe(1);
    expect(server.activeSessions.size).toBe(0);
    const deleteReq: { sessionKey: string | undefined } | undefined =
      server.requests.find((r: { method: string }) => {
        return r.method === "DELETE";
      });
    expect(deleteReq?.sessionKey).toBeTruthy();
  });

  test("collect() reads full inventory + performance and falls back when vlunstatistics groupby is rejected", async () => {
    const server: FakeHpeWsapi = new FakeHpeWsapi(
      makeAlletra9040Options({ rejectVlunGroupBy: true }),
    );
    const poller: HpeWsapiPoller = new HpeWsapiPoller({
      dependencies: makeDependencies(server),
    });

    const report: StorageArrayCollectionReport =
      await poller.collect(collectionJob());

    expect(report.status).toBe("Succeeded");
    expect(report.resourceMetrics).toHaveLength(1);
    expect(report.summary?.arrays[0]?.isPerformanceCollected).toBe(true);
    expect(server.logoutCount).toBe(1);
    expect(server.activeSessions.size).toBe(0);
    // Tried groupby first, then fell back to plain vlunstatistics/hires.
    expect(
      server.requests.some((r: { path: string }) => {
        return r.path.includes("vlunstatistics/hires;groupby:VV_NAME");
      }),
    ).toBe(true);
    expect(
      server.requests.some((r: { path: string }) => {
        return r.path === "/api/v1/systemreporter/attime/vlunstatistics/hires";
      }),
    ).toBe(true);
  });

  test("degrades gracefully with warnings on older 3PAR OS without /nodes, /physicaldisks or System Reporter", async () => {
    const server: FakeHpeWsapi = new FakeHpeWsapi(
      makeAlletra9040Options({
        apiVersion: { major: 1, minor: 5, revision: 0 },
        system: {
          name: "3par-8400-legacy",
          serialNumber: "CZ36420123",
          model: "HPE_3PAR 8400",
          systemVersion: "3.2.2.742",
          totalNodes: 2,
          masterNode: 0,
          onlineNodes: [0, 1],
          totalCapacityMiB: 50_000_000,
          allocatedCapacityMiB: 20_000_000,
          freeCapacityMiB: 30_000_000,
          failedCapacityMiB: 0,
        },
        statusOverrides: {
          "/api/v1/nodes": 404,
          "/api/v1/physicaldisks": 404,
          "/api/v1/remotecopygroups": 404,
          "/api/v1/systemreporter/attime/vlunstatistics/hires;groupby:VV_NAME": 404,
          "/api/v1/systemreporter/attime/vlunstatistics/hires": 404,
          "/api/v1/systemreporter/attime/portstatistics/hires": 404,
          "/api/v1/systemreporter/attime/cpustatistics/hires": 404,
        },
      }),
    );
    const poller: HpeWsapiPoller = new HpeWsapiPoller({
      dependencies: makeDependencies(server),
    });

    const report: StorageArrayCollectionReport = await poller.collect(
      collectionJob({ address: "https://3par.example.com:8080" }),
    );

    expect(report.status).toBe("Succeeded");
    expect(report.summary?.arrays[0]).toMatchObject({
      id: "CZ36420123",
      model: "HPE_3PAR 8400",
      isPerformanceCollected: false,
    });
    expect(report.summary?.arrays[0]?.warnings.length).toBeGreaterThan(0);
    expect(server.logoutCount).toBe(1);
  });

  test("classifies invalid credentials as InvalidLogin and never leaks password", async () => {
    const server: FakeHpeWsapi = new FakeHpeWsapi(makeAlletra9040Options());
    const poller: HpeWsapiPoller = new HpeWsapiPoller({
      dependencies: makeDependencies(server),
    });

    const report: StorageArrayConnectionTestReport = await poller.test(
      testJob({ password: "WrongSecretPassword!99" }),
    );

    expect(report.status).toBe("Failed");
    expect(report.errorCode).toBe(StorageArrayCollectionErrorCode.InvalidLogin);
    expect(report.errorMessage).not.toContain("WrongSecretPassword!99");
  });

  test("classifies HTTP 403 on /system as MissingRole and still logs out", async () => {
    const server: FakeHpeWsapi = new FakeHpeWsapi(
      makeAlletra9040Options({
        statusOverrides: { "/api/v1/system": 403 },
      }),
    );
    const poller: HpeWsapiPoller = new HpeWsapiPoller({
      dependencies: makeDependencies(server),
    });

    const report: StorageArrayConnectionTestReport =
      await poller.test(testJob());

    expect(report.status).toBe("Failed");
    expect(report.errorCode).toBe(StorageArrayCollectionErrorCode.MissingRole);
    expect(server.logoutCount).toBe(1);
    expect(server.activeSessions.size).toBe(0);
  });

  test("classifies non-WSAPI HTML endpoint as NotManagementServer", async () => {
    const server: FakeHpeWsapi = new FakeHpeWsapi(
      makeAlletra9040Options({ serveHtmlInstead: true }),
    );
    const poller: HpeWsapiPoller = new HpeWsapiPoller({
      dependencies: makeDependencies(server),
    });

    const report: StorageArrayConnectionTestReport =
      await poller.test(testJob());

    expect(report.status).toBe("Failed");
    expect(report.errorCode).toBe(
      StorageArrayCollectionErrorCode.NotManagementServer,
    );
  });

  test("classifies missing system identity as NoArrays and still logs out", async () => {
    const server: FakeHpeWsapi = new FakeHpeWsapi(
      makeAlletra9040Options({ system: {} }),
    );
    const poller: HpeWsapiPoller = new HpeWsapiPoller({
      dependencies: makeDependencies(server),
    });

    const report: StorageArrayConnectionTestReport =
      await poller.test(testJob());

    expect(report.status).toBe("Failed");
    expect(report.errorCode).toBe(StorageArrayCollectionErrorCode.NoArrays);
    expect(server.logoutCount).toBe(1);
  });
});
