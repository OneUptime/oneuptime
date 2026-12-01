import { IncomingMessage, ServerResponse } from "http";
import https from "https";
import { AddressInfo } from "net";
import {
  StorageArrayHttpRequest,
  StorageArrayHttpResponse,
  StorageArrayTransport,
} from "../../../../../../Utils/StorageArray/StorageArrayTransport";
import { TestCertificate } from "../../../../VMware/Helpers/TestCertificates";

/*
 * Realistic in-memory and HTTPS loopback HPE WSAPI v1 server for unit, TLS,
 * and end-to-end ingest contract tests (#11842). Mirrors real HPE 3PAR OS,
 * HPE Primera OS, and HPE Alletra 9000 OS WSAPI JSON response shapes.
 */

export interface RecordedWsapiRequest {
  method: string;
  path: string;
  sessionKey: string | undefined;
  body: string | undefined;
}

export interface FakeHpeWsapiOptions {
  username?: string | undefined;
  password?: string | undefined;
  apiVersion?: { major: number; minor: number; revision: number } | undefined;
  system?: Record<string, unknown> | undefined;
  capacity?: Record<string, unknown> | undefined;
  cpgs?: Array<Record<string, unknown>> | undefined;
  volumes?: Array<Record<string, unknown>> | undefined;
  hosts?: Array<Record<string, unknown>> | undefined;
  vluns?: Array<Record<string, unknown>> | undefined;
  ports?: Array<Record<string, unknown>> | undefined;
  nodes?: Array<Record<string, unknown>> | undefined;
  physicalDisks?: Array<Record<string, unknown>> | undefined;
  remoteCopyGroups?: Array<Record<string, unknown>> | undefined;
  alerts?: Array<Record<string, unknown>> | undefined;
  vlunStats?: Array<Record<string, unknown>> | undefined;
  portStats?: Array<Record<string, unknown>> | undefined;
  cpuStats?: Array<Record<string, unknown>> | undefined;
  // Endpoint status overrides: path prefix -> HTTP status (e.g. 404 or 403).
  statusOverrides?: Record<string, number> | undefined;
  // Reject `;groupby:VV_NAME` to test fallback to plain `vlunstatistics/hires`.
  rejectVlunGroupBy?: boolean | undefined;
  // Return non-WSAPI HTML on /api/v1.
  serveHtmlInstead?: boolean | undefined;
}

export const DEFAULT_USER: string = "oneuptime";
export const DEFAULT_PASSWORD: string = "HpeBrowse!2026";
export const DEFAULT_SESSION_KEY: string = "0-abc123sessionkey-999";

export function makeAlletra9040Options(
  overrides: FakeHpeWsapiOptions = {},
): FakeHpeWsapiOptions {
  return {
    username: DEFAULT_USER,
    password: DEFAULT_PASSWORD,
    apiVersion: { major: 1, minor: 9, revision: 5 },
    system: {
      id: 4201,
      name: "alletra-prod-01",
      systemVersion: "9.5.12.5",
      serialNumber: "4UW0012345",
      model: "HPE Alletra 9040",
      totalNodes: 2,
      masterNode: 0,
      onlineNodes: [0, 1],
      totalCapacityMiB: 104_857_600,
      allocatedCapacityMiB: 47_185_920,
      freeCapacityMiB: 57_671_680,
      failedCapacityMiB: 0,
    },
    capacity: {
      allCapacity: {
        totalMiB: 104_857_600,
        allocated: {
          totalAllocatedMiB: 47_185_920,
        },
        freeMiB: 57_671_680,
        failedCapacityMiB: 0,
        capacityEfficiency: {
          compaction: 2.1,
          deduplication: 2.4,
          compression: 1.5,
          dataReduction: 3.6,
          overProvisioning: 1.8,
        },
      },
    },
    cpgs: [
      {
        id: 1,
        name: "SSD_r6",
        domain: "prod",
        state: 1,
        numTPVVs: 2,
        numTDVVs: 1,
        numFPVVs: 0,
        UsrUsage: { totalMiB: 12_000_000, usedMiB: 7_200_000 },
        SAUsage: { totalMiB: 500_000, usedMiB: 100_000 },
        SDUsage: { totalMiB: 1_500_000, usedMiB: 400_000 },
        SDGrowth: {
          LDLayout: { RAIDType: 4, diskPatterns: [{ diskType: 3 }] },
          limitMiB: 20_000_000,
        },
      },
      {
        id: 2,
        name: "NVMe_r6",
        domain: "prod",
        state: 2,
        numTPVVs: 1,
        UsrUsage: { totalMiB: 4_000_000, usedMiB: 3_600_000 },
        SAUsage: { totalMiB: 100_000, usedMiB: 50_000 },
        SDUsage: { totalMiB: 200_000, usedMiB: 100_000 },
        SDGrowth: {
          LDLayout: { RAIDType: 4, diskPatterns: [{ diskType: 3 }] },
          limitMiB: 4_500_000,
        },
      },
    ],
    volumes: [
      {
        id: 10,
        name: "db-prod-01",
        wwn: "60002AC0000000000000000A00012345",
        sizeMiB: 1_048_576,
        userSpace: { usedMiB: 400_000 },
        snapshotSpace: { usedMiB: 50_000 },
        adminSpace: { usedMiB: 10_000 },
        userCPG: "SSD_r6",
        provisioningType: 6,
        state: 1,
      },
      {
        id: 11,
        name: "app-prod-01",
        wwn: "60002AC0000000000000000B00012345",
        sizeMiB: 524_288,
        userSpace: { usedMiB: 120_000 },
        snapshotSpace: { usedMiB: 0 },
        adminSpace: { usedMiB: 2_000 },
        userCPG: "NVMe_r6",
        provisioningType: 2,
        state: 1,
      },
    ],
    hosts: [
      {
        id: 1,
        name: "esxi-01",
        persona: 11,
        domain: "prod",
        FCPaths: [
          {
            wwn: "10000090FA000001",
            portPos: { node: 0, slot: 1, cardPort: 1 },
          },
          {
            wwn: "10000090FA000002",
            portPos: { node: 1, slot: 1, cardPort: 1 },
          },
        ],
        iSCSIPaths: [],
      },
    ],
    vluns: [
      { volumeName: "db-prod-01", hostname: "esxi-01", lun: 1 },
      { volumeName: "app-prod-01", hostname: "esxi-01", lun: 2 },
    ],
    ports: [
      {
        portPos: { node: 0, slot: 1, cardPort: 1 },
        mode: 2,
        linkState: 4,
        type: 1,
        protocol: 1,
        linkSpeed: "32 Gbps",
      },
      {
        portPos: { node: 1, slot: 1, cardPort: 1 },
        mode: 2,
        linkState: 5,
        type: 1,
        protocol: 1,
        linkSpeed: "32 Gbps",
      },
      // Free port — must NOT trigger port_offline!
      {
        portPos: { node: 0, slot: 2, cardPort: 1 },
        mode: 1,
        linkState: 5,
        type: 3,
        protocol: 1,
      },
    ],
    nodes: [
      { id: 0, name: "Node 0", state: 1, master: true, inCluster: true },
      { id: 1, name: "Node 1", state: 1, master: false, inCluster: true },
    ],
    physicalDisks: [
      {
        id: 0,
        position: "0:0:0",
        type: 3,
        state: 1,
        totalSizeMiB: 3_662_109,
        temperature: 29,
        manufacturing: {
          model: "VO003840JWZJL",
          firmwareRev: "3P02",
          serialNumber: "S5B1NE0N100001",
        },
      },
      {
        id: 1,
        position: "0:0:1",
        type: 3,
        state: 3,
        totalSizeMiB: 3_662_109,
        temperature: 41,
        manufacturing: {
          model: "VO003840JWZJL",
          firmwareRev: "3P02",
          serialNumber: "S5B1NE0N100002",
        },
      },
    ],
    remoteCopyGroups: [
      {
        name: "rcg-dr-prod",
        role: 1,
        status: 3,
        targets: [
          {
            targetName: "alletra-dr-01",
            mode: 2,
            syncStatus: 3,
          },
        ],
        volumes: [{ volumeName: "db-prod-01" }],
      },
    ],
    alerts: [
      {
        id: 101,
        state: 1,
        severity: 2,
        messageCode: "0x0180001",
        component: "pd:1",
        message: "Physical drive 0:0:1 failed",
      },
      {
        id: 102,
        state: 1,
        severity: 4,
        messageCode: "0x0190002",
        component: "cpg:NVMe_r6",
        message: "CPG NVMe_r6 warning limit reached",
      },
      // Fixed / resolved alert — must be ignored
      {
        id: 103,
        state: 3,
        severity: 2,
        messageCode: "0x0180009",
        component: "port:0:1:1",
        message: "Old resolved alert",
      },
      // Informational alert — must be ignored
      {
        id: 104,
        state: 1,
        severity: 6,
        messageCode: "0x0010001",
        component: "sw",
        message: "Routine info message",
      },
    ],
    vlunStats: [
      {
        vvName: "db-prod-01",
        IO: { read: 1000, write: 500, total: 1500 },
        KBytes: { read: 80_000, write: 40_000, total: 120_000 },
        serviceTimeMS: { read: 0.4, write: 0.8, total: 0.533 },
      },
      {
        vvName: "app-prod-01",
        IO: { read: 500, write: 500, total: 1000 },
        KBytes: { read: 20_000, write: 20_000, total: 40_000 },
        serviceTimeMS: { read: 1.0, write: 1.2, total: 1.1 },
      },
    ],
    portStats: [
      {
        portPos: { node: 0, slot: 1, cardPort: 1 },
        IO: { read: 1500, write: 1000, total: 2500 },
        KBytes: { read: 100_000, write: 60_000, total: 160_000 },
        busyPct: 24.5,
      },
    ],
    cpuStats: [
      { node: 0, totalPct: 38.2 },
      { node: 1, totalPct: 44.6 },
    ],
    ...overrides,
  };
}

export default class FakeHpeWsapi {
  public readonly options: FakeHpeWsapiOptions;
  public readonly requests: Array<RecordedWsapiRequest> = [];
  public readonly activeSessions: Set<string> = new Set();
  public logoutCount: number = 0;
  private server: https.Server | null = null;

  public constructor(options: FakeHpeWsapiOptions = makeAlletra9040Options()) {
    this.options = options;
  }

  public handle(
    method: string,
    path: string,
    headers: Record<string, string | undefined>,
    body?: string | undefined,
  ): StorageArrayHttpResponse {
    const sessionKey: string | undefined =
      headers["x-hp3par-wsapi-sessionkey"] ||
      headers["X-HP3PAR-WSAPI-SessionKey"];
    this.requests.push({ method, path, sessionKey, body });

    if (this.options.serveHtmlInstead) {
      return {
        status: 200,
        headers: { "content-type": "text/html" },
        body: "<html><body>Not WSAPI</body></html>",
      };
    }

    if (this.options.statusOverrides) {
      for (const [overridePath, status] of Object.entries(
        this.options.statusOverrides,
      )) {
        if (path === overridePath || path.startsWith(`${overridePath}?`)) {
          return this.json(status, {
            code: status,
            desc: `Simulated HTTP ${status} on ${overridePath}`,
          });
        }
      }
    }

    // Unauthenticated API version endpoint.
    if (method === "GET" && path === "/api/v1") {
      const version: { major: number; minor: number; revision: number } = this
        .options.apiVersion || { major: 1, minor: 9, revision: 5 };
      return this.json(200, {
        ...version,
        systemReporterVersion: "3.3.1",
      });
    }

    // Login
    if (method === "POST" && path === "/api/v1/credentials") {
      let parsed: { user?: string; password?: string } = {};
      try {
        parsed = JSON.parse(body || "{}") as {
          user?: string;
          password?: string;
        };
      } catch {
        return this.json(400, { code: 1, desc: "Invalid JSON" });
      }
      const expectedUser: string = this.options.username ?? DEFAULT_USER;
      const expectedPassword: string =
        this.options.password ?? DEFAULT_PASSWORD;
      if (
        parsed.user !== expectedUser ||
        parsed.password !== expectedPassword
      ) {
        return this.json(401, {
          code: 6,
          desc: "invalid username or password",
        });
      }
      this.activeSessions.add(DEFAULT_SESSION_KEY);
      return this.json(201, { key: DEFAULT_SESSION_KEY });
    }

    // Logout
    if (method === "DELETE" && path.startsWith("/api/v1/credentials/")) {
      const key: string = decodeURIComponent(
        path.slice("/api/v1/credentials/".length),
      );
      this.activeSessions.delete(key);
      this.logoutCount += 1;
      return { status: 200, headers: {}, body: "" };
    }

    // All other endpoints require a valid session key.
    if (!sessionKey || !this.activeSessions.has(sessionKey)) {
      return this.json(403, { code: 6, desc: "invalid session key" });
    }

    if (method === "GET" && path === "/api/v1/system") {
      return this.json(200, this.options.system || {});
    }
    if (method === "GET" && path === "/api/v1/capacity") {
      return this.json(200, this.options.capacity || {});
    }
    if (method === "GET" && path === "/api/v1/cpgs") {
      return this.json(200, { members: this.options.cpgs || [] });
    }
    if (method === "GET" && path === "/api/v1/volumes") {
      return this.json(200, { members: this.options.volumes || [] });
    }
    if (method === "GET" && path === "/api/v1/hosts") {
      return this.json(200, { members: this.options.hosts || [] });
    }
    if (method === "GET" && path === "/api/v1/vluns") {
      return this.json(200, { members: this.options.vluns || [] });
    }
    if (method === "GET" && path === "/api/v1/ports") {
      return this.json(200, { members: this.options.ports || [] });
    }
    if (method === "GET" && path === "/api/v1/nodes") {
      return this.json(200, { members: this.options.nodes || [] });
    }
    if (method === "GET" && path === "/api/v1/physicaldisks") {
      return this.json(200, { members: this.options.physicalDisks || [] });
    }
    if (method === "GET" && path === "/api/v1/remotecopygroups") {
      return this.json(200, { members: this.options.remoteCopyGroups || [] });
    }
    if (method === "GET" && path === "/api/v1/alerts") {
      return this.json(200, { members: this.options.alerts || [] });
    }
    if (
      method === "GET" &&
      path.startsWith(
        "/api/v1/systemreporter/attime/vlunstatistics/hires;groupby:VV_NAME",
      )
    ) {
      if (this.options.rejectVlunGroupBy) {
        return this.json(400, {
          code: 40,
          desc: "unsupported groupby parameter",
        });
      }
      return this.json(200, { members: this.options.vlunStats || [] });
    }
    if (
      method === "GET" &&
      path.startsWith("/api/v1/systemreporter/attime/vlunstatistics/hires")
    ) {
      return this.json(200, { members: this.options.vlunStats || [] });
    }
    if (
      method === "GET" &&
      path.startsWith("/api/v1/systemreporter/attime/portstatistics/hires")
    ) {
      return this.json(200, { members: this.options.portStats || [] });
    }
    if (
      method === "GET" &&
      path.startsWith("/api/v1/systemreporter/attime/cpustatistics/hires")
    ) {
      return this.json(200, { members: this.options.cpuStats || [] });
    }

    return this.json(404, { code: 404, desc: `Not found: ${path}` });
  }

  public transport(): StorageArrayTransport {
    return async (
      request: StorageArrayHttpRequest,
    ): Promise<StorageArrayHttpResponse> => {
      return this.handle(
        request.method,
        request.path,
        request.headers || {},
        request.body,
      );
    };
  }

  public async listen(certificate: TestCertificate): Promise<number> {
    this.server = https.createServer(
      { key: certificate.key, cert: certificate.cert },
      (req: IncomingMessage, res: ServerResponse) => {
        const chunks: Array<Buffer> = [];
        req.on("data", (chunk: Buffer) => {
          chunks.push(chunk);
        });
        req.on("end", () => {
          const headers: Record<string, string | undefined> = {};
          for (const [k, v] of Object.entries(req.headers)) {
            headers[k] = Array.isArray(v) ? v.join(",") : v;
          }
          const response: StorageArrayHttpResponse = this.handle(
            req.method || "GET",
            req.url || "/",
            headers,
            chunks.length > 0
              ? Buffer.concat(chunks).toString("utf8")
              : undefined,
          );
          res.writeHead(response.status, response.headers);
          res.end(response.body);
        });
      },
    );
    await new Promise<void>((resolve: () => void) => {
      this.server!.listen(0, "127.0.0.1", () => {
        resolve();
      });
    });
    return (this.server.address() as AddressInfo).port;
  }

  public async close(): Promise<void> {
    if (!this.server) {
      return;
    }
    await new Promise<void>((resolve: () => void) => {
      this.server!.close(() => {
        resolve();
      });
    });
    this.server = null;
  }

  private json(status: number, payload: unknown): StorageArrayHttpResponse {
    return {
      status,
      headers: { "content-type": "application/json" },
      body: JSON.stringify(payload),
    };
  }
}
