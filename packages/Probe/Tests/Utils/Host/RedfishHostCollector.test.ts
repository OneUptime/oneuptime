import RedfishHostCollector, {
  mapRedfishHealthCode,
  mapRedfishPowerState,
} from "../../../Utils/Host/RedfishHostCollector";
import {
  TestCertificate,
  makeSelfSignedCertificate,
} from "../VMware/Helpers/TestCertificates";
import HostCollectionErrorCode from "Common/Types/HostCollection/HostCollectionErrorCode";
import HostCollectionProtocol from "Common/Types/HostCollection/HostCollectionProtocol";
import HostCredentialAuthMethod from "Common/Types/HostCollection/HostCredentialAuthMethod";
import {
  HostCollectionJob,
  HostCollectionReport,
  HostConnectionTestJob,
  HostConnectionTestReport,
} from "Common/Types/HostCollection/HostProbeCollection";
import { JSONObject } from "Common/Types/JSON";
import { approveLoopbackHostTargets } from "./Helpers/LoopbackHostTargets";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  test,
} from "@jest/globals";
import https from "https";
import { IncomingMessage, ServerResponse } from "http";
import { AddressInfo } from "net";

const DELL_IDRAC_ROUTES: Record<string, Record<string, unknown>> = {
  "/redfish/v1/Systems": {
    Members: [{ "@odata.id": "/redfish/v1/Systems/System.Embedded.1" }],
  },
  "/redfish/v1/Systems/System.Embedded.1": {
    HostName: "baremetal-db-01.dc1",
    Manufacturer: "Dell Inc.",
    Model: "PowerEdge R750",
    SerialNumber: "7X9K2M3",
    BiosVersion: "2.1.5",
    PowerState: "On",
    Status: { State: "Enabled", Health: "Warning" },
    ProcessorSummary: { Count: 2, LogicalProcessorCount: 64 },
    MemorySummary: { TotalSystemMemoryGiB: 256 },
    Storage: { "@odata.id": "/redfish/v1/Systems/System.Embedded.1/Storage" },
  },
  "/redfish/v1/Systems/System.Embedded.1/Storage": {
    Members: [
      {
        "@odata.id":
          "/redfish/v1/Systems/System.Embedded.1/Storage/RAID.Integrated.1-1",
      },
    ],
  },
  "/redfish/v1/Systems/System.Embedded.1/Storage/RAID.Integrated.1-1": {
    Drives: [
      { "@odata.id": "/redfish/v1/Systems/System.Embedded.1/Drives/Disk.0" },
      { "@odata.id": "/redfish/v1/Systems/System.Embedded.1/Drives/Disk.1" },
    ],
  },
  "/redfish/v1/Systems/System.Embedded.1/Drives/Disk.0": {
    Id: "Disk.0",
    Name: "Solid State Disk 0:0:0",
    Model: "SAMSUNG MZQL21T9HCJR",
    SerialNumber: "S64GNE0R100001",
    CapacityBytes: 1920383410176,
    Status: { State: "Enabled", Health: "OK" },
  },
  "/redfish/v1/Systems/System.Embedded.1/Drives/Disk.1": {
    Id: "Disk.1",
    Name: "Solid State Disk 0:0:1",
    Model: "SAMSUNG MZQL21T9HCJR",
    SerialNumber: "S64GNE0R100002",
    CapacityBytes: 1920383410176,
    Status: { State: "Enabled", Health: "Critical" },
  },
  "/redfish/v1/Chassis": {
    Members: [{ "@odata.id": "/redfish/v1/Chassis/System.Embedded.1" }],
  },
  "/redfish/v1/Chassis/System.Embedded.1": {
    Name: "Computer System Chassis",
    Power: { "@odata.id": "/redfish/v1/Chassis/System.Embedded.1/Power" },
    Thermal: { "@odata.id": "/redfish/v1/Chassis/System.Embedded.1/Thermal" },
  },
  "/redfish/v1/Chassis/System.Embedded.1/Power": {
    PowerControl: [{ Name: "System Power Control", PowerConsumedWatts: 340 }],
    PowerSupplies: [
      {
        Name: "PSU.Slot.1",
        PowerOutputWatts: 180,
        Status: { State: "Enabled", Health: "OK" },
      },
      {
        Name: "PSU.Slot.2",
        PowerOutputWatts: 0,
        Status: { State: "Enabled", Health: "Critical" },
      },
    ],
  },
  "/redfish/v1/Chassis/System.Embedded.1/Thermal": {
    Temperatures: [
      {
        Name: "System Board Inlet Temp",
        ReadingCelsius: 24,
        Status: { State: "Enabled", Health: "OK" },
      },
      {
        Name: "CPU1 Temp",
        ReadingCelsius: 88,
        Status: { State: "Enabled", Health: "Warning" },
      },
    ],
    Fans: [
      {
        Name: "System Board Fan1",
        Reading: 6200,
        ReadingUnits: "RPM",
        Status: { State: "Enabled", Health: "OK" },
      },
    ],
  },
};

describe("RedfishHostCollector", () => {
  const activeServers: Array<https.Server> = [];

  /*
   * The fake servers listen on 127.0.0.1, a target production refuses
   * (Helpers/LoopbackHostTargets.ts).
   */
  let loopbackTargets: ReturnType<typeof approveLoopbackHostTargets>;

  beforeAll(() => {
    loopbackTargets = approveLoopbackHostTargets();
  });

  afterAll(() => {
    loopbackTargets.mockRestore();
  });

  afterEach(async () => {
    for (const srv of activeServers.splice(0, activeServers.length)) {
      await new Promise<void>((resolve: () => void) => {
        srv.close(() => {
          resolve();
        });
      });
    }
  });

  async function startMockRedfishServer(
    cert: TestCertificate,
    opts?: {
      expectedAuth?: string | undefined;
      onRequest?: (path: string) => void;
    },
  ): Promise<number> {
    const server: https.Server = https.createServer(
      { key: cert.key, cert: cert.cert },
      (req: IncomingMessage, res: ServerResponse) => {
        const reqPath: string = req.url || "/";
        opts?.onRequest?.(reqPath);

        if (
          opts?.expectedAuth &&
          req.headers["authorization"] !== opts.expectedAuth
        ) {
          res.writeHead(401, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ error: "Unauthorized" }));
          return;
        }

        const payload: Record<string, unknown> | undefined =
          DELL_IDRAC_ROUTES[reqPath];

        if (!payload) {
          res.writeHead(404, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ error: "Not Found" }));
          return;
        }

        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify(payload));
      },
    );

    activeServers.push(server);

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", () => {
        resolve();
      });
    });

    return (server.address() as AddressInfo).port;
  }

  test("maps Redfish health and power state enums", () => {
    expect(mapRedfishHealthCode({ State: "Enabled", Health: "OK" })).toBe(0);
    expect(mapRedfishHealthCode({ State: "Enabled", Health: "Warning" })).toBe(
      1,
    );
    expect(mapRedfishHealthCode({ State: "Enabled", Health: "Critical" })).toBe(
      2,
    );
    expect(
      mapRedfishHealthCode({ State: "Absent", Health: "OK" }),
    ).toBeUndefined();
    expect(mapRedfishPowerState("On")).toBe(1);
    expect(mapRedfishPowerState("Off")).toBe(0);
  });

  test("rejects untrusted self-signed BMC certificate BEFORE sending credentials and collects once pinned", async () => {
    const cert: TestCertificate = makeSelfSignedCertificate("idrac-01.local");
    const expectedAuth: string = `Basic ${Buffer.from("bmc-readonly:Secret123!", "utf8").toString("base64")}`;
    let requestCount: number = 0;

    const port: number = await startMockRedfishServer(cert, {
      expectedAuth,
      onRequest: () => {
        requestCount += 1;
      },
    });

    const baseJob: HostCollectionJob = {
      hostId: "bmc-1",
      hostIdentifier: "baremetal-db-01",
      hostName: "baremetal-db-01",
      protocol: HostCollectionProtocol.Redfish,
      address: "127.0.0.1",
      port,
      useTls: true,
      credentials: {
        protocol: HostCollectionProtocol.Redfish,
        authMethod: HostCredentialAuthMethod.RedfishBasic,
        username: "bmc-readonly",
        password: "Secret123!",
      },
      collectionIntervalInMinutes: 1,
      settingsVersion: 1,
    };

    // Unpinned self-signed cert -> rejected BEFORE any HTTP request or credentials sent!
    const untrusted: HostCollectionReport =
      await RedfishHostCollector.collect(baseJob);
    expect(untrusted.succeeded).toBe(false);
    expect(untrusted.errorCode).toBe(
      HostCollectionErrorCode.CertificateUntrusted,
    );
    expect(untrusted.presentedIdentity?.kind).toBe("tls-certificate");
    expect(untrusted.presentedIdentity?.fingerprint256).toBe(
      cert.fingerprint256,
    );
    expect(requestCount).toBe(0);

    // Pinned cert -> full Dell iDRAC Redfish collection succeeds!
    const collected: HostCollectionReport = await RedfishHostCollector.collect({
      ...baseJob,
      trustedIdentityFingerprint: cert.fingerprint256,
    });

    expect(collected.succeeded).toBe(true);
    expect(collected.summary?.hostname).toBe("baremetal-db-01.dc1");
    expect(collected.summary?.osType).toBe("hardware");
    expect(collected.summary?.manufacturer).toBe("Dell Inc.");
    expect(collected.summary?.model).toBe("PowerEdge R750");
    expect(collected.summary?.serialNumber).toBe("7X9K2M3");
    expect(collected.summary?.firmwareVersion).toBe("2.1.5");
    expect(collected.summary?.cpuCores).toBe(64);
    expect(collected.summary?.totalMemoryBytes).toBe(256 * 1024 * 1024 * 1024);

    const hostRes: JSONObject = collected.resourceMetrics![0] as JSONObject;
    const metrics: Array<JSONObject> = (
      hostRes["scopeMetrics"] as Array<JSONObject>
    )[0]!["metrics"] as Array<JSONObject>;
    const names: Array<string> = metrics.map((m: JSONObject) => {
      return m["name"] as string;
    });

    expect(names).toEqual(
      expect.arrayContaining([
        "system.cpu.logical.count",
        "system.memory.usage",
        "hw.host.power_state",
        "hw.host.health",
        "hw.power",
        "hw.power_supply.status",
        "hw.temperature",
        "hw.temperature.status",
        "hw.fan.speed",
        "hw.fan.status",
        "hw.disk.status",
        "hw.disk.capacity_bytes",
      ]),
    );
  });

  test("returns AuthenticationFailed on HTTP 401 with zero retries and runs test() cleanly", async () => {
    const cert: TestCertificate = makeSelfSignedCertificate("ilo-02.local");
    const expectedAuth: string = `Basic ${Buffer.from("readonly:GoodPass", "utf8").toString("base64")}`;
    let requestCount: number = 0;

    const port: number = await startMockRedfishServer(cert, {
      expectedAuth,
      onRequest: () => {
        requestCount += 1;
      },
    });

    const badTest: HostConnectionTestJob = {
      hostConnectionTestId: "bmc-test-bad",
      protocol: HostCollectionProtocol.Redfish,
      address: "127.0.0.1",
      port,
      useTls: true,
      credentials: {
        protocol: HostCollectionProtocol.Redfish,
        authMethod: HostCredentialAuthMethod.RedfishBasic,
        username: "readonly",
        password: "WrongPassword",
      },
      trustedIdentityFingerprint: cert.fingerprint256,
    };

    const failed: HostConnectionTestReport =
      await RedfishHostCollector.test(badTest);
    expect(failed.succeeded).toBe(false);
    expect(failed.errorCode).toBe(HostCollectionErrorCode.AuthenticationFailed);
    expect(requestCount).toBe(1);

    const good: HostConnectionTestReport = await RedfishHostCollector.test({
      ...badTest,
      credentials: {
        ...badTest.credentials,
        password: "GoodPass",
      },
    });
    expect(good.succeeded).toBe(true);
    expect(good.summary?.manufacturer).toBe("Dell Inc.");
    expect(good.summary?.model).toBe("PowerEdge R750");
  });
});
