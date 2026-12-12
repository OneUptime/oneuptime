import {
  NtlmType2Challenge,
  createNtlmType1Header,
  createNtlmType3Header,
  md4,
  parseNtlmType2Header,
} from "../../../Utils/Host/NtlmAuth";
import WinRmHostCollector, {
  ParsedWsManPage,
  mapWindowsServiceStartMode,
  mapWindowsServiceStateCode,
  parseWmiDatetimeToMs,
  parseWsManXmlResponse,
} from "../../../Utils/Host/WinRmHostCollector";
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
import { mapTlsOrNetworkError } from "../../../Utils/Host/HostTlsHelper";
import BadDataException from "Common/Types/Exception/BadDataException";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  test,
} from "@jest/globals";
import http, { IncomingMessage, ServerResponse } from "http";
import https from "https";
import { AddressInfo } from "net";

function makeNtlmType2Header(): string {
  // Minimal valid NTLM Type 2 (CHALLENGE_MESSAGE) with 8-byte server challenge.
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

function mockWqlResponse(body: string): string {
  if (body.includes("Win32_OperatingSystem")) {
    return wrapWsManResponse(`
      <p:Win32_OperatingSystem xmlns:p="http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/Win32_OperatingSystem">
        <p:CSName>WIN-APP-01</p:CSName>
        <p:Caption>Microsoft Windows Server 2022 Standard</p:Caption>
        <p:Version>10.0.20348</p:Version>
        <p:OSArchitecture>64-bit</p:OSArchitecture>
        <p:TotalVisibleMemorySize>16777216</p:TotalVisibleMemorySize>
        <p:FreePhysicalMemory>6291456</p:FreePhysicalMemory>
        <p:TotalVirtualMemorySize>20971520</p:TotalVirtualMemorySize>
        <p:FreeVirtualMemory>8388608</p:FreeVirtualMemory>
        <p:NumberOfProcesses>112</p:NumberOfProcesses>
        <p:LastBootUpTime><cim:Datetime>2026-12-09T00:00:00Z</cim:Datetime></p:LastBootUpTime>
        <p:LocalDateTime><cim:Datetime>2026-12-10T00:00:00Z</cim:Datetime></p:LocalDateTime>
      </p:Win32_OperatingSystem>
    `);
  }

  if (body.includes("Win32_ComputerSystem")) {
    return wrapWsManResponse(`
      <p:Win32_ComputerSystem xmlns:p="http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/Win32_ComputerSystem">
        <p:Name>WIN-APP-01</p:Name>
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

  if (body.includes("Win32_PerfRawData_Tcpip_NetworkInterface")) {
    return wrapWsManResponse(`
      <p:Win32_PerfRawData_Tcpip_NetworkInterface xmlns:p="http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/Win32_PerfRawData_Tcpip_NetworkInterface">
        <p:Name>Intel Ethernet</p:Name>
        <p:BytesReceivedPersec>987654321</p:BytesReceivedPersec>
        <p:BytesSentPersec>123456789</p:BytesSentPersec>
      </p:Win32_PerfRawData_Tcpip_NetworkInterface>
    `);
  }

  if (body.includes("Win32_PerfRawData_PerfDisk_LogicalDisk")) {
    return wrapWsManResponse(`
      <p:Win32_PerfRawData_PerfDisk_LogicalDisk xmlns:p="http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/Win32_PerfRawData_PerfDisk_LogicalDisk">
        <p:Name>C:</p:Name>
        <p:DiskReadBytesPersec>5000000</p:DiskReadBytesPersec>
        <p:DiskWriteBytesPersec>9000000</p:DiskWriteBytesPersec>
      </p:Win32_PerfRawData_PerfDisk_LogicalDisk>
    `);
  }

  if (body.includes("Win32_Service")) {
    return wrapWsManResponse(`
      <p:Win32_Service xmlns:p="http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/Win32_Service">
        <p:Name>W3SVC</p:Name>
        <p:State>Running</p:State>
        <p:StartMode>Auto</p:StartMode>
      </p:Win32_Service>
      <p:Win32_Service xmlns:p="http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/Win32_Service">
        <p:Name>Spooler</p:Name>
        <p:State>Stopped</p:State>
        <p:StartMode>Manual</p:StartMode>
      </p:Win32_Service>
    `);
  }

  if (body.includes("Win32_PerfFormattedData_PerfProc_Process")) {
    return wrapWsManResponse(`
      <p:Win32_PerfFormattedData_PerfProc_Process xmlns:p="http://schemas.microsoft.com/wbem/wsman/1/wmi/root/cimv2/Win32_PerfFormattedData_PerfProc_Process">
        <p:IDProcess>4200</p:IDProcess>
        <p:Name>sqlservr</p:Name>
        <p:PercentProcessorTime>80</p:PercentProcessorTime>
        <p:WorkingSetPrivate>2147483648</p:WorkingSetPrivate>
      </p:Win32_PerfFormattedData_PerfProc_Process>
    `);
  }

  return wrapWsManResponse("");
}

describe("NtlmAuth and WS-Man XML parsers", () => {
  test("md4 matches RFC 1320 test vectors", () => {
    expect(md4(Buffer.from("")).toString("hex")).toBe(
      "31d6cfe0d16ae931b73c59d7e0c089c0",
    );
    expect(md4(Buffer.from("a")).toString("hex")).toBe(
      "bde52cb31de33e46245e05fbdbd6fb24",
    );
    expect(md4(Buffer.from("abc")).toString("hex")).toBe(
      "a448017aaf21d8525fc10ae87aa6729d",
    );
    expect(md4(Buffer.from("message digest")).toString("hex")).toBe(
      "d9130a8164549fe818874806e1c7014b",
    );
  });

  test("creates valid NTLM Type 1 and Type 3 messages against a Type 2 challenge", () => {
    const type1: string = createNtlmType1Header({ domain: "CORP" });
    expect(type1.startsWith("NTLM ")).toBe(true);
    const type1Buf: Buffer = Buffer.from(type1.slice(5), "base64");
    expect(type1Buf.subarray(0, 8).toString("ascii")).toBe("NTLMSSP\0");
    expect(type1Buf.readUInt32LE(8)).toBe(1);

    const challenge: NtlmType2Challenge | null = parseNtlmType2Header(
      makeNtlmType2Header(),
    );
    expect(challenge).not.toBeNull();
    expect(challenge!.serverChallenge.length).toBe(8);

    const type3: string = createNtlmType3Header({
      username: "CORP\\monitor",
      password: "Password123!",
      challenge: challenge!,
    });
    expect(type3.startsWith("NTLM ")).toBe(true);
    const type3Buf: Buffer = Buffer.from(type3.slice(5), "base64");
    expect(type3Buf.subarray(0, 8).toString("ascii")).toBe("NTLMSSP\0");
    expect(type3Buf.readUInt32LE(8)).toBe(3);
  });

  test("parses WS-Man responses, CIM datetimes, and Windows service mappings", () => {
    const page: ParsedWsManPage = parseWsManXmlResponse(
      mockWqlResponse("Win32_OperatingSystem"),
    );
    expect(page.endOfSequence).toBe(true);
    expect(page.rows).toHaveLength(1);
    expect(page.rows[0]!["CSName"]).toBe("WIN-APP-01");
    expect(page.rows[0]!["LastBootUpTime"]).toBe("2026-12-09T00:00:00Z");

    expect(parseWmiDatetimeToMs("20261210120000.000000+000")).toBe(
      Date.UTC(2026, 11, 10, 12, 0, 0),
    );
    expect(mapWindowsServiceStateCode("Running")).toBe(4);
    expect(mapWindowsServiceStateCode("Stopped")).toBe(1);
    expect(mapWindowsServiceStartMode("Auto")).toBe("auto_start");
    expect(mapWindowsServiceStartMode("Manual")).toBe("demand_start");
  });
});

describe("WinRmHostCollector loopback HTTP/HTTPS/NTLM verification", () => {
  const activeServers: Array<http.Server | https.Server> = [];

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

  async function startHttpWinRmServer(
    handler: (req: IncomingMessage, body: string, res: ServerResponse) => void,
  ): Promise<number> {
    const server: http.Server = http.createServer(
      (req: IncomingMessage, res: ServerResponse) => {
        const chunks: Array<Buffer> = [];
        req.on("data", (chunk: Buffer) => {
          chunks.push(chunk);
        });
        req.on("end", () => {
          handler(req, Buffer.concat(chunks).toString("utf8"), res);
        });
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

  async function startHttpsWinRmServer(
    cert: TestCertificate,
    handler: (req: IncomingMessage, body: string, res: ServerResponse) => void,
  ): Promise<number> {
    const server: https.Server = https.createServer(
      { key: cert.key, cert: cert.cert },
      (req: IncomingMessage, res: ServerResponse) => {
        const chunks: Array<Buffer> = [];
        req.on("data", (chunk: Buffer) => {
          chunks.push(chunk);
        });
        req.on("end", () => {
          handler(req, Buffer.concat(chunks).toString("utf8"), res);
        });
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

  test("completes NTLM handshake and collects full OTLP metrics + windows.service.status", async () => {
    let type1Count: number = 0;
    let type3Count: number = 0;
    let authedSocket: unknown = null;

    const port: number = await startHttpWinRmServer(
      (req: IncomingMessage, body: string, res: ServerResponse) => {
        const auth: string = String(req.headers["authorization"] || "");

        if (authedSocket && req.socket === authedSocket) {
          res.writeHead(200, { "Content-Type": "application/soap+xml" });
          res.end(mockWqlResponse(body));
          return;
        }

        if (auth.startsWith("NTLM ")) {
          const buf: Buffer = Buffer.from(auth.slice(5), "base64");
          const msgType: number = buf.readUInt32LE(8);

          if (msgType === 1) {
            type1Count += 1;
            res.writeHead(401, {
              "WWW-Authenticate": makeNtlmType2Header(),
            });
            res.end();
            return;
          }

          if (msgType === 3) {
            type3Count += 1;
            authedSocket = req.socket;
            res.writeHead(200, { "Content-Type": "application/soap+xml" });
            res.end(mockWqlResponse(body));
            return;
          }
        }

        res.writeHead(401);
        res.end();
      },
    );

    const job: HostCollectionJob = {
      hostId: "win-1",
      hostIdentifier: "win-app-01",
      hostName: "win-app-01",
      protocol: HostCollectionProtocol.WinRM,
      address: "127.0.0.1",
      port,
      useTls: false,
      credentials: {
        protocol: HostCollectionProtocol.WinRM,
        authMethod: HostCredentialAuthMethod.WinRmNtlm,
        username: "monitor",
        password: "Password123!",
        winRmDomain: "CORP",
      },
      collectionIntervalInMinutes: 1,
      options: {
        collectProcesses: true,
        collectServices: true,
      },
      settingsVersion: 1,
    };

    const report: HostCollectionReport = await WinRmHostCollector.collect(job);

    expect(report.succeeded).toBe(true);
    expect(type1Count).toBe(1);
    expect(type3Count).toBe(1);
    expect(report.summary?.hostname).toBe("WIN-APP-01");
    expect(report.summary?.osType).toBe("windows");
    expect(report.summary?.cpuCores).toBe(8);
    expect(report.summary?.filesystemCount).toBe(1);
    expect(report.summary?.serviceCount).toBe(2);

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
        "system.uptime",
        "system.filesystem.utilization",
        "system.network.io",
        "system.disk.io",
        "windows.service.status",
      ]),
    );
  });

  test("returns AuthenticationFailed on HTTP 401 with zero retries (AD lockout protection)", async () => {
    let type3Attempts: number = 0;

    const port: number = await startHttpWinRmServer(
      (req: IncomingMessage, _body: string, res: ServerResponse) => {
        const auth: string = String(req.headers["authorization"] || "");

        if (auth.startsWith("NTLM ")) {
          const buf: Buffer = Buffer.from(auth.slice(5), "base64");
          const msgType: number = buf.readUInt32LE(8);

          if (msgType === 1) {
            res.writeHead(401, {
              "WWW-Authenticate": makeNtlmType2Header(),
            });
            res.end();
            return;
          }

          if (msgType === 3) {
            type3Attempts += 1;
            res.writeHead(401);
            res.end();
            return;
          }
        }

        res.writeHead(401);
        res.end();
      },
    );

    const job: HostCollectionJob = {
      hostId: "win-2",
      hostIdentifier: "win-app-02",
      hostName: "win-app-02",
      protocol: HostCollectionProtocol.WinRM,
      address: "127.0.0.1",
      port,
      useTls: false,
      credentials: {
        protocol: HostCollectionProtocol.WinRM,
        authMethod: HostCredentialAuthMethod.WinRmNtlm,
        username: "monitor",
        password: "WrongPassword!",
      },
      collectionIntervalInMinutes: 1,
      settingsVersion: 1,
    };

    const report: HostCollectionReport = await WinRmHostCollector.collect(job);

    expect(report.succeeded).toBe(false);
    expect(report.errorCode).toBe(HostCollectionErrorCode.AuthenticationFailed);
    expect(type3Attempts).toBe(1);
  });

  test("rejects untrusted self-signed WinRM HTTPS certificate BEFORE sending credentials and accepts once pinned", async () => {
    const cert: TestCertificate = makeSelfSignedCertificate("win-app-03.local");
    let receivedRequests: number = 0;

    const port: number = await startHttpsWinRmServer(
      cert,
      (_req: IncomingMessage, body: string, res: ServerResponse) => {
        receivedRequests += 1;
        res.writeHead(200, { "Content-Type": "application/soap+xml" });
        res.end(mockWqlResponse(body));
      },
    );

    const untrustedJob: HostConnectionTestJob = {
      hostConnectionTestId: "win-test-1",
      protocol: HostCollectionProtocol.WinRM,
      address: "127.0.0.1",
      port,
      useTls: true,
      credentials: {
        protocol: HostCollectionProtocol.WinRM,
        authMethod: HostCredentialAuthMethod.WinRmBasic,
        username: "monitor",
        password: "SecretPassword",
      },
    };

    const untrustedReport: HostConnectionTestReport =
      await WinRmHostCollector.test(untrustedJob);

    expect(untrustedReport.succeeded).toBe(false);
    expect(untrustedReport.errorCode).toBe(
      HostCollectionErrorCode.CertificateUntrusted,
    );
    expect(untrustedReport.presentedIdentity?.kind).toBe("tls-certificate");
    expect(untrustedReport.presentedIdentity?.fingerprint256).toBe(
      cert.fingerprint256,
    );
    expect(receivedRequests).toBe(0);

    // Once the operator trusts the certificate fingerprint, test succeeds!
    const pinnedReport: HostConnectionTestReport =
      await WinRmHostCollector.test({
        ...untrustedJob,
        trustedIdentityFingerprint: cert.fingerprint256,
      });

    expect(pinnedReport.succeeded).toBe(true);
    expect(pinnedReport.summary?.hostname).toBe("WIN-APP-01");
    expect(pinnedReport.summary?.cpuCores).toBe(8);
    expect(receivedRequests).toBeGreaterThanOrEqual(1);
  });
});

/*
 * In production the probe never connects to a loopback target (#13821):
 * resolvePinnedAddresses asks SSRFProtection, which refuses it with a
 * BadDataException, whose code is a number. mapTlsOrNetworkError called
 * toUpperCase on that number, so collect() threw a TypeError in place of a
 * report that says why.
 */
describe("a host collection target the probe never connects to", () => {
  const REFUSAL: string =
    "Host collection target points to a private, loopback, or link-local address and is not allowed.";

  test("a loopback address is refused before any request, and the report says why", async () => {
    let requests: number = 0;
    const server: http.Server = http.createServer(
      (_req: IncomingMessage, res: ServerResponse) => {
        requests += 1;
        res.writeHead(401);
        res.end();
      },
    );
    const port: number = await new Promise<number>(
      (resolve: (port: number) => void) => {
        server.listen(0, "127.0.0.1", () => {
          resolve((server.address() as AddressInfo).port);
        });
      },
    );

    try {
      const report: HostCollectionReport = await WinRmHostCollector.collect({
        hostId: "win-loopback",
        hostIdentifier: "win-loopback",
        hostName: "win-loopback",
        protocol: HostCollectionProtocol.WinRM,
        address: "127.0.0.1",
        port,
        useTls: false,
        credentials: {
          protocol: HostCollectionProtocol.WinRM,
          authMethod: HostCredentialAuthMethod.WinRmNtlm,
          username: "monitor",
          password: "Password123!",
        },
        collectionIntervalInMinutes: 1,
        settingsVersion: 1,
      });

      expect(report.succeeded).toBe(false);
      expect(report.errorCode).toBe(HostCollectionErrorCode.ProtocolError);
      expect(report.errorMessage).toBe(REFUSAL);
      expect(requests).toBe(0);
    } finally {
      await new Promise<void>((resolve: () => void) => {
        server.close(() => {
          resolve();
        });
      });
    }
  });

  test("an exception with a number for its code maps to its own message", () => {
    expect(mapTlsOrNetworkError(new BadDataException(REFUSAL))).toEqual({
      errorCode: HostCollectionErrorCode.ProtocolError,
      errorMessage: REFUSAL,
    });
  });
});
