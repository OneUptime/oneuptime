import SnmpHostCollector, {
  SnmpHostClient,
  SnmpHostCollectorDependencies,
  resetSnmpHostCollectorState,
} from "../../../Utils/Host/SnmpHostCollector";
import HostCollectionErrorCode from "Common/Types/HostCollection/HostCollectionErrorCode";
import HostCollectionProtocol from "Common/Types/HostCollection/HostCollectionProtocol";
import HostCredentialAuthMethod from "Common/Types/HostCollection/HostCredentialAuthMethod";
import {
  HostCollectionJob,
  HostCollectionReport,
  HostConnectionTestReport,
} from "Common/Types/HostCollection/HostProbeCollection";
import { JSONObject } from "Common/Types/JSON";
import { afterEach, describe, expect, test } from "@jest/globals";
import snmp from "net-snmp";

function vb(oid: string, value: string | number | Buffer): snmp.Varbind {
  return {
    oid,
    type:
      typeof value === "number"
        ? snmp.ObjectType.Integer
        : snmp.ObjectType.OctetString,
    value,
  };
}

function makeCounter64(val: bigint): Buffer {
  const buf: Buffer = Buffer.alloc(8);
  buf.writeBigUInt64BE(val, 0);
  return buf;
}

function createFakeSnmpDeps(
  allVarbinds: Array<snmp.Varbind>,
): SnmpHostCollectorDependencies {
  const byOid: Map<string, snmp.Varbind> = new Map();

  for (const item of allVarbinds) {
    byOid.set(item.oid, item);
  }

  return {
    createClient: (): SnmpHostClient => {
      return {
        getScalars: async (
          oids: Array<string>,
        ): Promise<Map<string, snmp.Varbind>> => {
          const out: Map<string, snmp.Varbind> = new Map();

          for (const oid of oids) {
            const found: snmp.Varbind | undefined = byOid.get(oid);

            if (found) {
              out.set(oid, found);
            }
          }

          return out;
        },
        walkSubtree: async (rootOid: string): Promise<Array<snmp.Varbind>> => {
          const prefix: string = `${rootOid}.`;
          return allVarbinds.filter((item: snmp.Varbind): boolean => {
            return item.oid.startsWith(prefix);
          });
        },
        close: (): void => {},
      };
    },
  };
}

describe("SnmpHostCollector", () => {
  afterEach(() => {
    resetSnmpHostCollectorState();
  });

  test("collects full Linux UCD-SNMP + HOST-RESOURCES + IF-MIB OTLP metrics", async () => {
    const linuxFixture: Array<snmp.Varbind> = [
      vb(
        "1.3.6.1.2.1.1.1.0",
        "Linux db-replica-01 6.1.0-18-amd64 #1 SMP x86_64",
      ),
      vb("1.3.6.1.2.1.1.3.0", 500000),
      vb("1.3.6.1.2.1.1.5.0", "db-replica-01.prod"),
      vb("1.3.6.1.2.1.25.1.1.0", 8640000), // 86400s
      vb("1.3.6.1.2.1.25.1.6.0", 165),
      // 4 cores
      vb("1.3.6.1.2.1.25.3.3.1.2.1", 25),
      vb("1.3.6.1.2.1.25.3.3.1.2.2", 30),
      vb("1.3.6.1.2.1.25.3.3.1.2.3", 20),
      vb("1.3.6.1.2.1.25.3.3.1.2.4", 45),
      // UCD memory (KB)
      vb("1.3.6.1.4.1.2021.4.3.0", 2097152), // swap total
      vb("1.3.6.1.4.1.2021.4.4.0", 1572864), // swap avail
      vb("1.3.6.1.4.1.2021.4.5.0", 16777216), // real total (16 GiB)
      vb("1.3.6.1.4.1.2021.4.6.0", 4194304), // real avail
      vb("1.3.6.1.4.1.2021.4.14.0", 1048576), // buffers
      vb("1.3.6.1.4.1.2021.4.15.0", 3145728), // cached
      // UCD load average
      vb("1.3.6.1.4.1.2021.10.1.3.1", "1.42"),
      vb("1.3.6.1.4.1.2021.10.1.3.2", "1.18"),
      vb("1.3.6.1.4.1.2021.10.1.3.3", "0.95"),
      // UCD raw CPU counters
      vb("1.3.6.1.4.1.2021.11.50.0", 2500),
      vb("1.3.6.1.4.1.2021.11.51.0", 100),
      vb("1.3.6.1.4.1.2021.11.52.0", 900),
      vb("1.3.6.1.4.1.2021.11.53.0", 6000),
      vb("1.3.6.1.4.1.2021.11.54.0", 400),
      vb("1.3.6.1.4.1.2021.11.64.0", 100),
      // hrStorageTable: root mount + /run pseudo mount
      vb("1.3.6.1.2.1.25.2.3.1.2.31", "1.3.6.1.2.1.25.2.1.4"),
      vb("1.3.6.1.2.1.25.2.3.1.3.31", "/"),
      vb("1.3.6.1.2.1.25.2.3.1.4.31", 4096),
      vb("1.3.6.1.2.1.25.2.3.1.5.31", 25000000),
      vb("1.3.6.1.2.1.25.2.3.1.6.31", 10000000),
      vb("1.3.6.1.2.1.25.2.3.1.2.32", "1.3.6.1.2.1.25.2.1.4"),
      vb("1.3.6.1.2.1.25.2.3.1.3.32", "/run/user/0"),
      vb("1.3.6.1.2.1.25.2.3.1.4.32", 4096),
      vb("1.3.6.1.2.1.25.2.3.1.5.32", 1000),
      vb("1.3.6.1.2.1.25.2.3.1.6.32", 10),
      // IF-MIB: lo (skipped) + ens3 (64-bit HC counters)
      vb("1.3.6.1.2.1.2.2.1.2.1", "lo"),
      vb("1.3.6.1.2.1.2.2.1.3.1", 24),
      vb("1.3.6.1.2.1.2.2.1.2.2", "ens3"),
      vb("1.3.6.1.2.1.2.2.1.3.2", 6),
      vb("1.3.6.1.2.1.31.1.1.1.1.2", "ens3"),
      vb("1.3.6.1.2.1.31.1.1.1.6.2", makeCounter64(BigInt("50000000000"))),
      vb("1.3.6.1.2.1.31.1.1.1.10.2", makeCounter64(BigInt("12000000000"))),
    ];

    const job: HostCollectionJob = {
      hostId: "snmp-1",
      hostIdentifier: "db-replica-01",
      hostName: "db-replica-01",
      protocol: HostCollectionProtocol.SNMP,
      address: "10.0.2.10",
      port: 161,
      useTls: false,
      credentials: {
        protocol: HostCollectionProtocol.SNMP,
        authMethod: HostCredentialAuthMethod.SnmpV2c,
        snmpCommunity: "readonly",
      },
      collectionIntervalInMinutes: 1,
      settingsVersion: 1,
    };

    const report: HostCollectionReport = await SnmpHostCollector.collect(
      job,
      createFakeSnmpDeps(linuxFixture),
    );

    expect(report.succeeded).toBe(true);
    expect(report.summary?.hostname).toBe("db-replica-01.prod");
    expect(report.summary?.osType).toBe("linux");
    expect(report.summary?.arch).toBe("x86_64");
    expect(report.summary?.cpuCores).toBe(4);
    expect(report.summary?.filesystemCount).toBe(1);
    expect(report.summary?.totalMemoryBytes).toBe(16777216 * 1024);

    const hostRes: JSONObject = report.resourceMetrics![0] as JSONObject;
    const metrics: Array<JSONObject> = (
      hostRes["scopeMetrics"] as Array<JSONObject>
    )[0]!["metrics"] as Array<JSONObject>;
    const names: Array<string> = metrics.map((m: JSONObject) => {
      return m["name"] as string;
    });

    expect(names).toEqual(
      expect.arrayContaining([
        "system.cpu.logical.count",
        "system.cpu.utilization",
        "system.memory.usage",
        "system.memory.utilization",
        "system.paging.usage",
        "system.cpu.load_average.1m",
        "system.uptime",
        "system.filesystem.utilization",
        "system.network.io",
        "system.processes.count",
      ]),
    );
  });

  test("falls back cleanly to HOST-RESOURCES-MIB for Windows SNMP agents without UCD-SNMP", async () => {
    const windowsFixture: Array<snmp.Varbind> = [
      vb(
        "1.3.6.1.2.1.1.1.0",
        "Hardware: Intel64 Family 6 - Software: Windows Version 6.3 (Build 9600)",
      ),
      vb("1.3.6.1.2.1.1.5.0", "LEGACY-WIN-01"),
      vb("1.3.6.1.2.1.25.1.1.0", 4320000),
      vb("1.3.6.1.2.1.25.3.3.1.2.1", 60),
      vb("1.3.6.1.2.1.25.3.3.1.2.2", 40),
      // hrStorageRam
      vb("1.3.6.1.2.1.25.2.3.1.2.1", "1.3.6.1.2.1.25.2.1.2"),
      vb("1.3.6.1.2.1.25.2.3.1.3.1", "Physical Memory"),
      vb("1.3.6.1.2.1.25.2.3.1.4.1", 65536),
      vb("1.3.6.1.2.1.25.2.3.1.5.1", 131072),
      vb("1.3.6.1.2.1.25.2.3.1.6.1", 65536),
      // Fixed disk C:\
      vb("1.3.6.1.2.1.25.2.3.1.2.2", "1.3.6.1.2.1.25.2.1.4"),
      vb("1.3.6.1.2.1.25.2.3.1.3.2", "C:\\"),
      vb("1.3.6.1.2.1.25.2.3.1.4.2", 4096),
      vb("1.3.6.1.2.1.25.2.3.1.5.2", 10000000),
      vb("1.3.6.1.2.1.25.2.3.1.6.2", 5000000),
    ];

    const report: HostConnectionTestReport = await SnmpHostCollector.test(
      {
        hostConnectionTestId: "snmp-test-1",
        protocol: HostCollectionProtocol.SNMP,
        address: "10.0.2.20",
        port: 161,
        useTls: false,
        credentials: {
          protocol: HostCollectionProtocol.SNMP,
          authMethod: HostCredentialAuthMethod.SnmpV2c,
          snmpCommunity: "public",
        },
      },
      createFakeSnmpDeps(windowsFixture),
    );

    expect(report.succeeded).toBe(true);
    expect(report.summary?.osType).toBe("windows");
    expect(report.summary?.hostname).toBe("LEGACY-WIN-01");
    expect(report.summary?.cpuCores).toBe(2);
    expect(report.summary?.cpuPercent).toBe(50);
    expect(report.summary?.memoryPercent).toBe(50);
    expect(report.summary?.filesystemCount).toBe(1);
  });

  test("maps SNMPv3 USM auth failures to AuthenticationFailed", async () => {
    const failingDeps: SnmpHostCollectorDependencies = {
      createClient: (): SnmpHostClient => {
        return {
          getScalars: async (): Promise<Map<string, snmp.Varbind>> => {
            throw new Error("USM authentication failure: wrong digest");
          },
          walkSubtree: async (): Promise<Array<snmp.Varbind>> => {
            return [];
          },
          close: (): void => {},
        };
      },
    };

    const report: HostCollectionReport = await SnmpHostCollector.collect(
      {
        hostId: "snmp-auth-fail",
        hostIdentifier: "nas-01",
        hostName: "nas-01",
        protocol: HostCollectionProtocol.SNMP,
        address: "10.0.2.30",
        port: 161,
        useTls: false,
        credentials: {
          protocol: HostCollectionProtocol.SNMP,
          authMethod: HostCredentialAuthMethod.SnmpV3,
          username: "snmpuser",
        },
        collectionIntervalInMinutes: 1,
        settingsVersion: 1,
      },
      failingDeps,
    );

    expect(report.succeeded).toBe(false);
    expect(report.errorCode).toBe(HostCollectionErrorCode.AuthenticationFailed);
  });
});
