import HostCollectorRouter from "../../../Utils/Host/HostCollectorRouter";
import {
  extractSshHostKeyIdentity,
  resetSshHostCollectorState,
} from "../../../Utils/Host/SshHostCollector";
import SnmpHostCollector, {
  SnmpHostClient,
  SnmpHostCollectorDependencies,
  resetSnmpHostCollectorState,
} from "../../../Utils/Host/SnmpHostCollector";
import {
  TestCertificate,
  makeSelfSignedCertificate,
} from "../VMware/Helpers/TestCertificates";
import HostProbeMetrics, {
  HostProbeMetricsPayload,
} from "Common/Server/Utils/HostCollection/HostProbeMetrics";
import HostCollectionProtocol from "Common/Types/HostCollection/HostCollectionProtocol";
import HostCredentialAuthMethod from "Common/Types/HostCollection/HostCredentialAuthMethod";
import {
  HostCollectionJob,
  HostCollectionReport,
} from "Common/Types/HostCollection/HostProbeCollection";
import { JSONArray, JSONObject, JSONValue } from "Common/Types/JSON";
import {
  HostAlertTemplate,
  getBareMetalHostAlertTemplates,
  getHostAlertTemplateById,
} from "Common/Types/Monitor/HostAlertTemplates";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import ObjectID from "Common/Types/ObjectID";
import { approveLoopbackHostTargets } from "./Helpers/LoopbackHostTargets";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  test,
} from "@jest/globals";
import crypto from "crypto";
import { IncomingMessage, ServerResponse } from "http";
import https from "https";
import { AddressInfo } from "net";
import snmp from "net-snmp";
import {
  AuthContext,
  Connection,
  Server as SshServer,
  ServerChannel,
  Session,
  utils as sshUtils,
} from "ssh2";

/*
 * End-to-end verification across all four agentless host monitoring protocols
 * (#13577):
 *
 *   Protocol Collector (via HostCollectorRouter)
 *     -> HostProbeMetrics.prepare() (spoof stripping + canonical host.name)
 *     -> HostAlertTemplates contract check (metricName, attributes, groupBy)
 *
 * Proves that Linux (SSH), Windows (WinRM/WMI), SNMP, and Bare-Metal BMC
 * (Redfish) all emit OTLP resourceMetrics that survive server-side
 * sanitization and directly satisfy OneUptime's existing Host Alert Templates
 * and Bare-Metal BMC Alert Templates.
 */

interface FlattenedDatapoint {
  metricName: string;
  resourceAttributes: Record<string, string>;
  datapointAttributes: Record<string, string>;
  numericValue: number | null;
}

function readAttrValue(raw: JSONValue | undefined): string | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return null;
  }

  const obj: JSONObject = raw as JSONObject;

  if (typeof obj["stringValue"] === "string") {
    return obj["stringValue"];
  }

  if (
    typeof obj["intValue"] === "number" ||
    typeof obj["intValue"] === "string"
  ) {
    return String(obj["intValue"]);
  }

  if (typeof obj["doubleValue"] === "number") {
    return String(obj["doubleValue"]);
  }

  if (typeof obj["boolValue"] === "boolean") {
    return String(obj["boolValue"]);
  }

  return null;
}

function parseAttributes(
  rawList: JSONValue | undefined,
): Record<string, string> {
  const out: Record<string, string> = {};

  if (!Array.isArray(rawList)) {
    return out;
  }

  for (const item of rawList as JSONArray) {
    if (!item || typeof item !== "object" || Array.isArray(item)) {
      continue;
    }

    const attr: JSONObject = item as JSONObject;
    const key: JSONValue | undefined = attr["key"];
    const val: string | null = readAttrValue(attr["value"]);

    if (typeof key === "string" && val !== null) {
      out[key] = val;
    }
  }

  return out;
}

function flattenOtlpDatapoints(
  resourceMetrics: JSONArray,
): Array<FlattenedDatapoint> {
  const rows: Array<FlattenedDatapoint> = [];

  for (const rm of resourceMetrics) {
    if (!rm || typeof rm !== "object" || Array.isArray(rm)) {
      continue;
    }

    const rmObj: JSONObject = rm as JSONObject;
    const resource: JSONObject | undefined =
      rmObj["resource"] &&
      typeof rmObj["resource"] === "object" &&
      !Array.isArray(rmObj["resource"])
        ? (rmObj["resource"] as JSONObject)
        : undefined;
    const resourceAttributes: Record<string, string> = parseAttributes(
      resource?.["attributes"],
    );

    const scopeMetrics: JSONArray = Array.isArray(rmObj["scopeMetrics"])
      ? (rmObj["scopeMetrics"] as JSONArray)
      : [];

    for (const sm of scopeMetrics) {
      if (!sm || typeof sm !== "object" || Array.isArray(sm)) {
        continue;
      }

      const metrics: JSONArray = Array.isArray((sm as JSONObject)["metrics"])
        ? ((sm as JSONObject)["metrics"] as JSONArray)
        : [];

      for (const m of metrics) {
        if (!m || typeof m !== "object" || Array.isArray(m)) {
          continue;
        }

        const metricObj: JSONObject = m as JSONObject;
        const metricName: string = String(metricObj["name"] || "");

        for (const kind of ["gauge", "sum"]) {
          const body: JSONValue | undefined = metricObj[kind];

          if (!body || typeof body !== "object" || Array.isArray(body)) {
            continue;
          }

          const dps: JSONArray = Array.isArray(
            (body as JSONObject)["dataPoints"],
          )
            ? ((body as JSONObject)["dataPoints"] as JSONArray)
            : [];

          for (const dp of dps) {
            if (!dp || typeof dp !== "object" || Array.isArray(dp)) {
              continue;
            }

            const dpObj: JSONObject = dp as JSONObject;
            const rawNum: JSONValue | undefined =
              dpObj["asDouble"] !== undefined
                ? dpObj["asDouble"]
                : dpObj["asInt"];

            rows.push({
              metricName,
              resourceAttributes,
              datapointAttributes: parseAttributes(dpObj["attributes"]),
              numericValue:
                rawNum !== undefined && rawNum !== null ? Number(rawNum) : null,
            });
          }
        }
      }
    }
  }

  return rows;
}

function assertTemplateSatisfied(data: {
  template: HostAlertTemplate;
  hostIdentifier: string;
  datapoints: Array<FlattenedDatapoint>;
}): void {
  const step: MonitorStep = data.template.getMonitorStep({
    hostIdentifier: data.hostIdentifier,
    onlineMonitorStatusId: ObjectID.generate(),
    offlineMonitorStatusId: ObjectID.generate(),
    defaultIncidentSeverityId: ObjectID.generate(),
    defaultAlertSeverityId: ObjectID.generate(),
    monitorName: `Test ${data.template.name}`,
  });

  const queryConfigs: Array<{
    metricQueryData?: {
      filterData?: {
        metricName?: string | undefined;
        attributes?: Record<string, string> | undefined;
      };
      groupByAttributeKeys?: Array<string> | undefined;
    };
  }> =
    (step.data?.hostMonitor?.metricViewConfig?.queryConfigs as Array<{
      metricQueryData?: {
        filterData?: {
          metricName?: string | undefined;
          attributes?: Record<string, string> | undefined;
        };
        groupByAttributeKeys?: Array<string> | undefined;
      };
    }>) || [];

  expect(queryConfigs.length).toBeGreaterThan(0);

  for (const qc of queryConfigs) {
    const metricName: string = String(
      qc.metricQueryData?.filterData?.metricName || "",
    );
    const requiredAttrs: Record<string, string> =
      qc.metricQueryData?.filterData?.attributes || {};
    const groupByKeys: Array<string> =
      qc.metricQueryData?.groupByAttributeKeys || [];

    const matching: Array<FlattenedDatapoint> = data.datapoints.filter(
      (dp: FlattenedDatapoint): boolean => {
        if (dp.metricName !== metricName) {
          return false;
        }

        if (dp.resourceAttributes["host.name"] !== data.hostIdentifier) {
          return false;
        }

        for (const [k, expected] of Object.entries(requiredAttrs)) {
          const actual: string | undefined = k.startsWith("resource.")
            ? dp.resourceAttributes[k.slice("resource.".length)]
            : dp.datapointAttributes[k];

          if (actual !== expected) {
            return false;
          }
        }

        for (const gk of groupByKeys) {
          const actual: string | undefined = gk.startsWith("resource.")
            ? dp.resourceAttributes[gk.slice("resource.".length)]
            : dp.datapointAttributes[gk];

          if (!actual) {
            return false;
          }
        }

        return true;
      },
    );

    expect({
      templateId: data.template.id,
      metricName,
      requiredAttrs,
      groupByKeys,
      hasMatch: matching.length > 0,
    }).toEqual({
      templateId: data.template.id,
      metricName,
      requiredAttrs,
      groupByKeys,
      hasMatch: true,
    });
  }
}

const SAMPLE_SSH_LINUX_STDOUT: string = `===ONEUPTIME_SECTION:UNAME===
Linux
x86_64
6.8.0-45-generic
===ONEUPTIME_SECTION:HOSTNAME===
spoofed-local-hostname
===ONEUPTIME_SECTION:IPS===
10.0.1.25 127.0.0.1
===ONEUPTIME_SECTION:OS_RELEASE===
NAME="Ubuntu"
VERSION_ID="24.04"
PRETTY_NAME="Ubuntu 24.04.1 LTS"
===ONEUPTIME_SECTION:NPROC===
4
===ONEUPTIME_SECTION:PROC_STAT===
cpu  1000 100 500 8000 200 50 50 100 0 0
===ONEUPTIME_SECTION:PROC_MEMINFO===
MemTotal:       16384000 kB
MemFree:         4096000 kB
MemAvailable:   10000000 kB
Buffers:          512000 kB
Cached:          3584000 kB
SReclaimable:     512000 kB
SUnreclaim:       256000 kB
SwapTotal:       2097152 kB
SwapFree:        1572864 kB
===ONEUPTIME_SECTION:PROC_LOADAVG===
1.25 0.90 0.75 2/180 12345
===ONEUPTIME_SECTION:PROC_UPTIME===
123456.78 400000.00
===ONEUPTIME_SECTION:DF_BYTES===
Filesystem     Type     1B-blocks        Used   Available Capacity Mounted on
/dev/nvme0n1p1 ext4  100000000000 45000000000 55000000000      45% /
/dev/sdb1      xfs   200000000000 80000000000 120000000000     40% /data
===ONEUPTIME_SECTION:DF_INODES===
Filesystem     Type      Inodes  IUsed   IFree IUse% Mounted on
/dev/nvme0n1p1 ext4     6000000 300000 5700000    5% /
/dev/sdb1      xfs     10000000 500000 9500000    5% /data
===ONEUPTIME_SECTION:PROC_NET_DEV===
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
  eth0: 5000000 5000 0 0 0 0 0 0 2500000 3000 0 0 0 0 0 0
===ONEUPTIME_SECTION:PROC_DISKSTATS===
 259       0 nvme0n1 100 0 2000 50 200 0 4000 80 0 100 130
===ONEUPTIME_SECTION:PROC_STATES===
R
S
S
Z
===ONEUPTIME_SECTION:SYSTEMD_UNITS===
nginx.service loaded active running Nginx HTTP Server
worker.service loaded failed failed Background Worker
===ONEUPTIME_SECTION:TOP_PROCESSES===
101 root 12.5 524288 nginx nginx: master process
202 postgres 4.2 1048576 postgres postgres -D /var/lib/postgresql
`;

function makeNtlmType2Header(): string {
  const buf: Buffer = Buffer.alloc(56);
  Buffer.from("NTLMSSP\0", "ascii").copy(buf, 0);
  buf.writeUInt32LE(2, 8);
  buf.writeUInt32LE(0x00080201, 20);
  Buffer.from([0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef]).copy(buf, 24);
  return `NTLM ${buf.toString("base64")}`;
}

function wrapWsManResponse(itemsXml: string): string {
  return `<?xml version="1.0" encoding="UTF-8"?>
<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"
  xmlns:n="http://schemas.xmlsoap.org/ws/2004/09/enumeration"
  xmlns:w="http://schemas.dmtf.org/wbem/wsman/1/wsman.xsd"
  xmlns:cim="http://schemas.dmtf.org/wbem/wscim/1/common">
  <s:Body>
    <n:EnumerateResponse>
      <w:Items>${itemsXml}</w:Items>
      <w:EndOfSequence/>
    </n:EnumerateResponse>
  </s:Body>
</s:Envelope>`;
}

function mockWinRmWqlResponse(body: string): string {
  if (body.includes("Win32_OperatingSystem")) {
    return wrapWsManResponse(`
      <p:Win32_OperatingSystem xmlns:p="http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/Win32_OperatingSystem">
        <p:CSName>WIN-E2E-01</p:CSName>
        <p:Caption>Microsoft Windows Server 2022 Standard</p:Caption>
        <p:Version>10.0.20348</p:Version>
        <p:OSArchitecture>64-bit</p:OSArchitecture>
        <p:TotalVisibleMemorySize>16777216</p:TotalVisibleMemorySize>
        <p:FreePhysicalMemory>6291456</p:FreePhysicalMemory>
        <p:TotalVirtualMemorySize>20971520</p:TotalVirtualMemorySize>
        <p:FreeVirtualMemory>8388608</p:FreeVirtualMemory>
        <p:NumberOfProcesses>95</p:NumberOfProcesses>
        <p:LastBootUpTime><cim:Datetime>2026-12-09T00:00:00Z</cim:Datetime></p:LastBootUpTime>
        <p:LocalDateTime><cim:Datetime>2026-12-10T00:00:00Z</cim:Datetime></p:LocalDateTime>
      </p:Win32_OperatingSystem>
    `);
  }

  if (body.includes("Win32_ComputerSystem")) {
    return wrapWsManResponse(`
      <p:Win32_ComputerSystem xmlns:p="http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/Win32_ComputerSystem">
        <p:Name>WIN-E2E-01</p:Name>
        <p:NumberOfLogicalProcessors>8</p:NumberOfLogicalProcessors>
      </p:Win32_ComputerSystem>
    `);
  }

  if (body.includes("Win32_PerfFormattedData_PerfOS_Processor")) {
    return wrapWsManResponse(`
      <p:Win32_PerfFormattedData_PerfOS_Processor xmlns:p="http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/Win32_PerfFormattedData_PerfOS_Processor">
        <p:Name>_Total</p:Name>
        <p:PercentProcessorTime>45</p:PercentProcessorTime>
        <p:PercentUserTime>30</p:PercentUserTime>
        <p:PercentPrivilegedTime>15</p:PercentPrivilegedTime>
        <p:PercentIdleTime>55</p:PercentIdleTime>
        <p:PercentInterruptTime>1</p:PercentInterruptTime>
      </p:Win32_PerfFormattedData_PerfOS_Processor>
    `);
  }

  if (body.includes("Win32_LogicalDisk")) {
    return wrapWsManResponse(`
      <p:Win32_LogicalDisk xmlns:p="http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/Win32_LogicalDisk">
        <p:DeviceID>C:</p:DeviceID>
        <p:FileSystem>NTFS</p:FileSystem>
        <p:Size>107374182400</p:Size>
        <p:FreeSpace>42949672960</p:FreeSpace>
        <p:DriveType>3</p:DriveType>
      </p:Win32_LogicalDisk>
    `);
  }

  if (body.includes("Win32_Service")) {
    return wrapWsManResponse(`
      <p:Win32_Service xmlns:p="http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/Win32_Service">
        <p:Name>W3SVC</p:Name>
        <p:State>Running</p:State>
        <p:StartMode>Auto</p:StartMode>
      </p:Win32_Service>
    `);
  }

  return wrapWsManResponse("");
}

function makeVarbind(
  oid: string,
  value: string | number | Buffer,
): snmp.Varbind {
  return {
    oid,
    type:
      typeof value === "number"
        ? snmp.ObjectType.Integer
        : snmp.ObjectType.OctetString,
    value,
  };
}

const REDFISH_ROUTES: Record<string, Record<string, unknown>> = {
  "/redfish/v1/Systems": {
    Members: [{ "@odata.id": "/redfish/v1/Systems/System.Embedded.1" }],
  },
  "/redfish/v1/Systems/System.Embedded.1": {
    HostName: "idrac-prod-01.dc1",
    Manufacturer: "Dell Inc.",
    Model: "PowerEdge R750",
    SerialNumber: "9Z4K1M2",
    BiosVersion: "2.2.0",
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
    ],
  },
  "/redfish/v1/Systems/System.Embedded.1/Drives/Disk.0": {
    Id: "Disk.0",
    Name: "Solid State Disk 0:0:0",
    Model: "SAMSUNG MZQL21T9HCJR",
    Status: { State: "Enabled", Health: "Warning" },
  },
  "/redfish/v1/Chassis": {
    Members: [{ "@odata.id": "/redfish/v1/Chassis/System.Embedded.1" }],
  },
  "/redfish/v1/Chassis/System.Embedded.1": {
    Power: { "@odata.id": "/redfish/v1/Chassis/System.Embedded.1/Power" },
    Thermal: { "@odata.id": "/redfish/v1/Chassis/System.Embedded.1/Thermal" },
  },
  "/redfish/v1/Chassis/System.Embedded.1/Power": {
    PowerControl: [{ PowerConsumedWatts: 340 }],
    PowerSupplies: [
      {
        MemberId: "PSU.Slot.1",
        Name: "PSU 1",
        Status: { State: "Enabled", Health: "OK" },
      },
      {
        MemberId: "PSU.Slot.2",
        Name: "PSU 2",
        Status: { State: "Enabled", Health: "Critical" },
      },
    ],
  },
  "/redfish/v1/Chassis/System.Embedded.1/Thermal": {
    Temperatures: [
      {
        MemberId: "Inlet",
        Name: "System Board Inlet Temp",
        ReadingCelsius: 24,
        Status: { State: "Enabled", Health: "OK" },
      },
    ],
    Fans: [
      {
        MemberId: "Fan1",
        Name: "System Board Fan1",
        Reading: 6200,
        ReadingUnits: "RPM",
        Status: { State: "Enabled", Health: "OK" },
      },
    ],
  },
};

describe("Agentless Host Monitoring end-to-end pipeline (#13577)", () => {
  const serversToClose: Array<{ close: (cb?: () => void) => void }> = [];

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
    resetSshHostCollectorState();
    resetSnmpHostCollectorState();

    while (serversToClose.length > 0) {
      const srv: { close: (cb?: () => void) => void } | undefined =
        serversToClose.pop();

      if (srv) {
        await new Promise<void>((resolve: () => void) => {
          srv.close(() => {
            resolve();
          });
        });
      }
    }
  });

  test("Linux SSH -> HostProbeMetrics -> satisfies all Linux Host Alert Templates", async () => {
    const keyPair: { publicKey: string; privateKey: string } =
      crypto.generateKeyPairSync("rsa", {
        modulusLength: 2048,
        publicKeyEncoding: { type: "pkcs1", format: "pem" },
        privateKeyEncoding: { type: "pkcs1", format: "pem" },
      });

    const parsedHostKey: ReturnType<typeof sshUtils.parseKey> =
      sshUtils.parseKey(keyPair.privateKey);
    if (parsedHostKey instanceof Error || Array.isArray(parsedHostKey)) {
      throw new Error("Failed to parse test SSH host key");
    }

    const hostPubBlob: Buffer = parsedHostKey.getPublicSSH();
    const pinnedFingerprint: string =
      extractSshHostKeyIdentity(hostPubBlob).fingerprint256;

    const sshServer: SshServer = new SshServer(
      { hostKeys: [keyPair.privateKey] },
      (client: Connection): void => {
        client.on("error", (): void => {
          // Ignore test teardown socket closures.
        });
        client.on("authentication", (ctx: AuthContext): void => {
          ctx.accept();
        });
        client.on("ready", (): void => {
          client.on("session", (accept: () => Session): void => {
            const session: Session = accept();
            session.on("exec", (acceptExec: () => ServerChannel): void => {
              const stream: ServerChannel = acceptExec();
              stream.write(SAMPLE_SSH_LINUX_STDOUT);
              stream.exit(0);
              stream.end();
            });
          });
        });
      },
    );

    await new Promise<void>((resolve: () => void) => {
      sshServer.listen(0, "127.0.0.1", () => {
        resolve();
      });
    });
    serversToClose.push(sshServer);

    const port: number = (sshServer.address() as AddressInfo).port;
    const hostIdentifier: string = "linux-e2e-01";

    const job: HostCollectionJob = {
      hostId: ObjectID.generate().toString(),
      hostIdentifier,
      hostName: "Linux E2E 01",
      protocol: HostCollectionProtocol.SSH,
      address: "127.0.0.1",
      port,
      useTls: false,
      trustedIdentityFingerprint: pinnedFingerprint,
      collectionIntervalInMinutes: 1,
      settingsVersion: 1,
      credentials: {
        protocol: HostCollectionProtocol.SSH,
        authMethod: HostCredentialAuthMethod.SshPassword,
        username: "oneuptime",
        password: "secret",
      },
      options: {
        collectProcesses: true,
        collectServices: true,
      },
    };

    const report: HostCollectionReport = await HostCollectorRouter.collect(job);
    expect(report.succeeded).toBe(true);
    expect(report.resourceMetrics).toBeDefined();

    // Feed through server-side HostProbeMetrics sanitizer.
    const prepared: HostProbeMetricsPayload = HostProbeMetrics.prepare({
      resourceMetrics: report.resourceMetrics,
      hostIdentifier,
      osType: report.summary?.osType,
    });

    expect(prepared.resourceCount).toBeGreaterThan(0);
    expect(prepared.datapointCount).toBeGreaterThan(15);

    const datapoints: Array<FlattenedDatapoint> = flattenOtlpDatapoints(
      prepared.resourceMetrics,
    );

    // Every single Linux Host Alert Template must be satisfied by the sanitized OTLP output.
    const linuxTemplateIds: Array<string> = [
      "host-stopped-reporting",
      "host-high-cpu",
      "host-high-memory",
      "host-high-filesystem",
      "host-high-load-average",
      "host-high-processes",
      "host-restarted",
      "host-high-swap",
      "host-running-out-of-inodes",
      "host-systemd-unit-failed",
    ];

    for (const templateId of linuxTemplateIds) {
      const template: HostAlertTemplate | undefined =
        getHostAlertTemplateById(templateId);
      expect(template).toBeDefined();
      assertTemplateSatisfied({
        template: template!,
        hostIdentifier,
        datapoints,
      });
    }
  });

  test("Windows WinRM/WMI HTTPS + NTLMv2 -> HostProbeMetrics -> satisfies Windows Host Alert Templates & Services", async () => {
    const cert: TestCertificate = makeSelfSignedCertificate("127.0.0.1");

    const server: https.Server = https.createServer(
      { key: cert.key, cert: cert.cert },
      (req: IncomingMessage, res: ServerResponse): void => {
        const auth: string = String(req.headers.authorization || "");
        const chunks: Array<Buffer> = [];

        req.on("data", (c: Buffer): void => {
          chunks.push(c);
        });
        req.on("end", (): void => {
          if (!auth) {
            res.writeHead(401, { "WWW-Authenticate": "NTLM" });
            res.end();
            return;
          }

          if (auth.startsWith("NTLM ")) {
            const payload: Buffer = Buffer.from(
              auth.slice("NTLM ".length),
              "base64",
            );
            const msgType: number =
              payload.length >= 12 ? payload.readUInt32LE(8) : 0;

            if (msgType === 1) {
              res.writeHead(401, { "WWW-Authenticate": makeNtlmType2Header() });
              res.end();
              return;
            }
          }

          const body: string = Buffer.concat(chunks).toString("utf8");
          res.writeHead(200, { "Content-Type": "application/soap+xml" });
          res.end(mockWinRmWqlResponse(body));
        });
      },
    );

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", () => {
        resolve();
      });
    });
    serversToClose.push(server);

    const port: number = (server.address() as AddressInfo).port;
    const hostIdentifier: string = "win-e2e-01";

    const report: HostCollectionReport = await HostCollectorRouter.collect({
      hostId: ObjectID.generate().toString(),
      hostIdentifier,
      hostName: "Windows E2E 01",
      protocol: HostCollectionProtocol.WinRM,
      address: "127.0.0.1",
      port,
      useTls: true,
      trustedIdentityFingerprint: cert.fingerprint256,
      collectionIntervalInMinutes: 1,
      settingsVersion: 1,
      credentials: {
        protocol: HostCollectionProtocol.WinRM,
        authMethod: HostCredentialAuthMethod.WinRmNtlm,
        username: "oneuptime",
        password: "secret",
        winRmDomain: "CORP",
      },
      options: {
        collectProcesses: false,
        collectServices: true,
      },
    });

    expect(report.succeeded).toBe(true);

    const prepared: HostProbeMetricsPayload = HostProbeMetrics.prepare({
      resourceMetrics: report.resourceMetrics,
      hostIdentifier,
      osType: report.summary?.osType,
    });

    const datapoints: Array<FlattenedDatapoint> = flattenOtlpDatapoints(
      prepared.resourceMetrics,
    );

    for (const templateId of [
      "host-stopped-reporting",
      "host-high-cpu",
      "host-high-memory",
      "host-high-filesystem",
      "host-restarted",
    ]) {
      const template: HostAlertTemplate | undefined =
        getHostAlertTemplateById(templateId);
      expect(template).toBeDefined();
      assertTemplateSatisfied({
        template: template!,
        hostIdentifier,
        datapoints,
      });
    }

    // Verify Windows service state metric passes through with standard attributes.
    const winServiceDp: FlattenedDatapoint | undefined = datapoints.find(
      (dp: FlattenedDatapoint): boolean => {
        return (
          dp.metricName === "windows.service.status" &&
          dp.datapointAttributes["name"] === "W3SVC"
        );
      },
    );
    expect(winServiceDp).toBeDefined();
    expect(winServiceDp?.resourceAttributes["os.type"]).toBe("windows");
    expect(winServiceDp?.datapointAttributes["startup_mode"]).toBe(
      "auto_start",
    );
    expect(winServiceDp?.numericValue).toBe(4);
  });

  test("SNMP -> HostProbeMetrics -> satisfies core Host Alert Templates", async () => {
    const varbinds: Array<snmp.Varbind> = [
      makeVarbind(
        "1.3.6.1.2.1.1.1.0",
        "Linux snmp-e2e-01 6.8.0-45-generic #45-Ubuntu x86_64",
      ),
      makeVarbind("1.3.6.1.2.1.1.5.0", "snmp-e2e-01"),
      makeVarbind("1.3.6.1.2.1.1.3.0", 8640000),
      makeVarbind("1.3.6.1.4.1.2021.11.9.0", 22),
      makeVarbind("1.3.6.1.4.1.2021.11.10.0", 8),
      makeVarbind("1.3.6.1.4.1.2021.11.11.0", 70),
      makeVarbind("1.3.6.1.4.1.2021.10.1.3.1", "0.75"),
      makeVarbind("1.3.6.1.4.1.2021.10.1.3.2", "0.60"),
      makeVarbind("1.3.6.1.4.1.2021.10.1.3.3", "0.50"),
      makeVarbind("1.3.6.1.4.1.2021.4.5.0", 16384000),
      makeVarbind("1.3.6.1.4.1.2021.4.6.0", 4096000),
      makeVarbind("1.3.6.1.4.1.2021.4.14.0", 512000),
      makeVarbind("1.3.6.1.4.1.2021.4.15.0", 3584000),
      makeVarbind("1.3.6.1.4.1.2021.4.3.0", 2097152),
      makeVarbind("1.3.6.1.4.1.2021.4.4.0", 1572864),
      makeVarbind("1.3.6.1.2.1.25.3.3.1.2.1", 30),
      makeVarbind("1.3.6.1.2.1.25.2.3.1.2.31", "1.3.6.1.2.1.25.2.1.4"),
      makeVarbind("1.3.6.1.2.1.25.2.3.1.3.31", "/"),
      makeVarbind("1.3.6.1.2.1.25.2.3.1.4.31", 4096),
      makeVarbind("1.3.6.1.2.1.25.2.3.1.5.31", 25000000),
      makeVarbind("1.3.6.1.2.1.25.2.3.1.6.31", 10000000),
    ];

    const byOid: Map<string, snmp.Varbind> = new Map();
    for (const item of varbinds) {
      byOid.set(item.oid, item);
    }

    const deps: SnmpHostCollectorDependencies = {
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
          walkSubtree: async (
            baseOid: string,
          ): Promise<Array<snmp.Varbind>> => {
            const prefix: string = `${baseOid}.`;
            return varbinds.filter((item: snmp.Varbind): boolean => {
              return item.oid.startsWith(prefix);
            });
          },
          close: (): void => {
            // No-op in mock client.
          },
        };
      },
    };

    const hostIdentifier: string = "snmp-e2e-01";
    const report: HostCollectionReport = await SnmpHostCollector.collect(
      {
        hostId: ObjectID.generate().toString(),
        hostIdentifier,
        hostName: "SNMP E2E 01",
        protocol: HostCollectionProtocol.SNMP,
        address: "127.0.0.1",
        port: 161,
        useTls: false,
        collectionIntervalInMinutes: 1,
        settingsVersion: 1,
        credentials: {
          protocol: HostCollectionProtocol.SNMP,
          authMethod: HostCredentialAuthMethod.SnmpV2c,
          snmpCommunity: "public",
        },
      },
      deps,
    );

    expect(report.succeeded).toBe(true);

    const prepared: HostProbeMetricsPayload = HostProbeMetrics.prepare({
      resourceMetrics: report.resourceMetrics,
      hostIdentifier,
      osType: report.summary?.osType,
    });

    const datapoints: Array<FlattenedDatapoint> = flattenOtlpDatapoints(
      prepared.resourceMetrics,
    );

    for (const templateId of [
      "host-stopped-reporting",
      "host-high-cpu",
      "host-high-memory",
      "host-high-filesystem",
      "host-high-load-average",
      "host-high-swap",
      "host-restarted",
    ]) {
      const template: HostAlertTemplate | undefined =
        getHostAlertTemplateById(templateId);
      expect(template).toBeDefined();
      assertTemplateSatisfied({
        template: template!,
        hostIdentifier,
        datapoints,
      });
    }
  });

  test("Bare-Metal BMC Redfish HTTPS -> HostProbeMetrics -> satisfies all 4 Bare-Metal BMC Alert Templates", async () => {
    const cert: TestCertificate = makeSelfSignedCertificate("127.0.0.1");

    const server: https.Server = https.createServer(
      { key: cert.key, cert: cert.cert },
      (req: IncomingMessage, res: ServerResponse): void => {
        const expectedAuth: string = `Basic ${Buffer.from("readonly:secret").toString("base64")}`;
        if (req.headers.authorization !== expectedAuth) {
          res.writeHead(401, { "WWW-Authenticate": 'Basic realm="Redfish"' });
          res.end();
          return;
        }

        const routeBody: Record<string, unknown> | undefined =
          REDFISH_ROUTES[req.url || ""];
        if (!routeBody) {
          res.writeHead(404);
          res.end();
          return;
        }

        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify(routeBody));
      },
    );

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", () => {
        resolve();
      });
    });
    serversToClose.push(server);

    const port: number = (server.address() as AddressInfo).port;
    const hostIdentifier: string = "idrac-e2e-01";

    const report: HostCollectionReport = await HostCollectorRouter.collect({
      hostId: ObjectID.generate().toString(),
      hostIdentifier,
      hostName: "iDRAC E2E 01",
      protocol: HostCollectionProtocol.Redfish,
      address: "127.0.0.1",
      port,
      useTls: true,
      trustedIdentityFingerprint: cert.fingerprint256,
      collectionIntervalInMinutes: 1,
      settingsVersion: 1,
      credentials: {
        protocol: HostCollectionProtocol.Redfish,
        authMethod: HostCredentialAuthMethod.RedfishBasic,
        username: "readonly",
        password: "secret",
      },
    });

    expect(report.succeeded).toBe(true);

    // Inject spoofed attributes to verify HostProbeMetrics strips them before ingest.
    const tamperedMetrics: JSONArray = JSON.parse(
      JSON.stringify(report.resourceMetrics || []),
    ) as JSONArray;
    const firstRm: JSONObject = tamperedMetrics[0] as JSONObject;
    const firstRes: JSONObject = firstRm["resource"] as JSONObject;
    const attrs: JSONArray = firstRes["attributes"] as JSONArray;
    attrs.push(
      { key: "host.name", value: { stringValue: "victim-host" } },
      { key: "k8s.cluster.name", value: { stringValue: "spoofed-cluster" } },
      { key: "service.name", value: { stringValue: "spoofed-service" } },
      { key: "oneuptime.agent.version", value: { stringValue: "9.9.9" } },
    );

    const prepared: HostProbeMetricsPayload = HostProbeMetrics.prepare({
      resourceMetrics: tamperedMetrics,
      hostIdentifier,
      osType: report.summary?.osType,
    });

    const datapoints: Array<FlattenedDatapoint> = flattenOtlpDatapoints(
      prepared.resourceMetrics,
    );

    // Spoofed attributes must be completely absent; authoritative host.name stamped.
    for (const dp of datapoints) {
      expect(dp.resourceAttributes["host.name"]).toBe(hostIdentifier);
      expect(dp.resourceAttributes["k8s.cluster.name"]).toBeUndefined();
      expect(dp.resourceAttributes["service.name"]).toBeUndefined();
      expect(dp.resourceAttributes["oneuptime.agent.version"]).toBeUndefined();
    }

    // All 4 bare-metal BMC alert templates must match the prepared OTLP metrics.
    const bmcTemplates: Array<HostAlertTemplate> =
      getBareMetalHostAlertTemplates();
    expect(bmcTemplates).toHaveLength(4);

    for (const template of bmcTemplates) {
      assertTemplateSatisfied({
        template,
        hostIdentifier,
        datapoints,
      });
    }
  });
});
