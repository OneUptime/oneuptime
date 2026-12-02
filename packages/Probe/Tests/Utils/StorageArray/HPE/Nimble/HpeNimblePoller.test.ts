import { describe, expect, test } from "@jest/globals";
import StorageArrayCollectionErrorCode from "Common/Types/StorageArray/Collection/StorageArrayCollectionErrorCode";
import {
  StorageArrayCollectionJob,
  StorageArrayCollectionReport,
  StorageArrayConnectionTestJob,
  StorageArrayConnectionTestReport,
} from "Common/Types/StorageArray/Collection/StorageArrayProbeCollection";
import { HpeNimbleKind } from "Common/Types/StorageArray/Platforms/HPE/Nimble/HpeNimbleSeries";
import StorageArrayResourceKind from "Common/Types/StorageArray/StorageArrayResourceKind";
import StorageSystem from "Common/Types/StorageArray/StorageSystem";
import { HpeNimblePoller } from "../../../../../Utils/StorageArray/HPE/Nimble/HpeNimblePoller";
import StorageArrayPollers from "../../../../../Utils/StorageArray/StorageArrayPollers";
import { StorageArrayPollerDependencies } from "../../../../../Utils/StorageArray/StorageArrayTransport";
import {
  FakeHpeNimbleServer,
  createFakeHpeNimble,
} from "./Helpers/FakeHpeNimble";

function makePoller(fake: FakeHpeNimbleServer): HpeNimblePoller {
  const deps: Partial<StorageArrayPollerDependencies> = {
    resolve: async (): Promise<Array<string>> => {
      return ["198.51.100.10"];
    },
    createTransport: () => {
      return {
        transport: fake.transport,
        close: (): void => {
          // no-op
        },
      };
    },
    now: (): Date => {
      return new Date("2026-12-01T11:00:00.000Z");
    },
    scopeVersion: "1.0.0",
  };
  return new HpeNimblePoller({ dependencies: deps });
}

function testJob(
  overrides: Partial<StorageArrayConnectionTestJob> = {},
): StorageArrayConnectionTestJob {
  return {
    storageArrayConnectionTestId: "test-1",
    storageSystem: StorageSystem.HpeNimble,
    address: "alletra6030.example.com",
    username: "oneuptime",
    password: "secret-password",
    ...overrides,
  };
}

function collectJob(
  overrides: Partial<StorageArrayCollectionJob> = {},
): StorageArrayCollectionJob {
  return {
    storageArrayConnectionId: "conn-1",
    connectionName: "Alletra 6030 Prod",
    storageSystem: StorageSystem.HpeNimble,
    address: "https://alletra6030.example.com:5392",
    username: "oneuptime",
    password: "secret-password",
    collectionIntervalInMinutes: 5,
    settingsVersion: 1,
    ...overrides,
  };
}

describe("HpeNimblePoller registration and collection", () => {
  test("is registered in StorageArrayPollers for hpe.nimble", () => {
    expect(
      StorageArrayPollers.getPoller(StorageSystem.HpeNimble),
    ).not.toBeNull();
    expect(StorageArrayPollers.getStorageSystems()).toContain(
      StorageSystem.HpeNimble,
    );
  });

  test("test() logs in, inspects group/array/pools/volumes and always deletes session token", async () => {
    const fake: FakeHpeNimbleServer = createFakeHpeNimble();
    const poller: HpeNimblePoller = makePoller(fake);

    const report: StorageArrayConnectionTestReport =
      await poller.test(testJob());

    expect(report.status).toBe("Succeeded");
    expect(report.summary?.serverVersion).toBe("6.1.2.100");
    expect(report.summary?.arrays).toHaveLength(1);
    expect(report.summary?.arrays[0]).toMatchObject({
      id: "AF-209999",
      model: "Alletra 6030-2F-46T",
      osVersion: "6.1.2.100",
      isLocal: true,
      isCollected: true,
      isPerformanceCollected: true,
      counts: {
        [HpeNimbleKind.Pool]: 1,
        [StorageArrayResourceKind.Volume]: 2,
      },
    });
    expect(fake.loginCount()).toBe(1);
    expect(fake.logoutCount()).toBe(1);
    expect(fake.activeSessions()).toBe(0);
  });

  test("collect() paginates volumes, collects full inventory + performance and cleans up session", async () => {
    const fake: FakeHpeNimbleServer = createFakeHpeNimble({
      pageSizeOverride: 1, // Forces pagination across the 2 volumes and 4 alarms
    });
    const poller: HpeNimblePoller = makePoller(fake);

    const report: StorageArrayCollectionReport =
      await poller.collect(collectJob());

    expect(report.status).toBe("Succeeded");
    expect(report.resourceMetrics).toHaveLength(1);
    expect(report.summary?.arrays[0]?.counts).toEqual({
      [HpeNimbleKind.Pool]: 1,
      [StorageArrayResourceKind.Volume]: 2,
      [StorageArrayResourceKind.Host]: 1,
      [StorageArrayResourceKind.Controller]: 2,
      [StorageArrayResourceKind.Drive]: 2,
      [StorageArrayResourceKind.Hardware]: 1,
      [StorageArrayResourceKind.NetworkInterface]: 4,
      [HpeNimbleKind.ReplicationPartner]: 1,
    });
    expect(
      fake.calls.filter((c: { method: string; path: string }) => {
        return c.path.startsWith("/v1/volumes/detail");
      }).length,
    ).toBeGreaterThanOrEqual(2);
    expect(fake.logoutCount()).toBe(1);
    expect(fake.activeSessions()).toBe(0);
  });

  test("degrades gracefully when fibre_channel_ports returns 404 (iSCSI-only array) without noise", async () => {
    const fake: FakeHpeNimbleServer = createFakeHpeNimble({
      fibreChannelPorts: null,
    });
    const poller: HpeNimblePoller = makePoller(fake);

    const report: StorageArrayCollectionReport =
      await poller.collect(collectJob());

    expect(report.status).toBe("Succeeded");
    expect(report.summary?.arrays[0]?.warnings).toEqual([]);
    expect(
      report.summary?.arrays[0]?.counts[
        StorageArrayResourceKind.NetworkInterface
      ],
    ).toBe(3);
    expect(fake.activeSessions()).toBe(0);
  });

  test("classifies invalid credentials as InvalidLogin and never leaks password", async () => {
    const fake: FakeHpeNimbleServer = createFakeHpeNimble();
    const poller: HpeNimblePoller = makePoller(fake);

    const report: StorageArrayConnectionTestReport = await poller.test(
      testJob({ password: "wrong-super-secret-password" }),
    );

    expect(report.status).toBe("Failed");
    expect(report.errorCode).toBe(StorageArrayCollectionErrorCode.InvalidLogin);
    expect(JSON.stringify(report)).not.toContain("wrong-super-secret-password");
    expect(fake.activeSessions()).toBe(0);
  });

  test("classifies HTTP 403 on /v1/groups/detail as MissingRole and still logs out", async () => {
    const fake: FakeHpeNimbleServer = createFakeHpeNimble({
      statusOverrides: {
        "/v1/groups/detail": { status: 403 },
      },
    });
    const poller: HpeNimblePoller = makePoller(fake);

    const report: StorageArrayConnectionTestReport =
      await poller.test(testJob());

    expect(report.status).toBe("Failed");
    expect(report.errorCode).toBe(StorageArrayCollectionErrorCode.MissingRole);
    expect(fake.loginCount()).toBe(1);
    expect(fake.logoutCount()).toBe(1);
    expect(fake.activeSessions()).toBe(0);
  });

  test("classifies non-Nimble HTML endpoint as NotManagementServer", async () => {
    const fake: FakeHpeNimbleServer = createFakeHpeNimble({ notRestApi: true });
    const poller: HpeNimblePoller = makePoller(fake);

    const report: StorageArrayConnectionTestReport =
      await poller.test(testJob());

    expect(report.status).toBe("Failed");
    expect(report.errorCode).toBe(
      StorageArrayCollectionErrorCode.NotManagementServer,
    );
  });

  test("classifies empty group and array list as NoArrays and still logs out", async () => {
    const fake: FakeHpeNimbleServer = createFakeHpeNimble({
      groups: [],
      arrays: [],
    });
    const poller: HpeNimblePoller = makePoller(fake);

    const report: StorageArrayConnectionTestReport =
      await poller.test(testJob());

    expect(report.status).toBe("Failed");
    expect(report.errorCode).toBe(StorageArrayCollectionErrorCode.NoArrays);
    expect(fake.logoutCount()).toBe(1);
    expect(fake.activeSessions()).toBe(0);
  });
});
