import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import SecurityEventConnection from "../../../../../Models/DatabaseModels/SecurityEventConnection";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "../../../../../Server/Services/OpenTelemetryIngestService";
import SecurityEventConnectionService from "../../../../../Server/Services/SecurityEventConnectionService";
import SecurityEventService from "../../../../../Server/Services/SecurityEventService";
import SecurityConnectionCases from "../../../../../Server/Utils/SecurityCase/SecurityConnectionCases";
import PushedConnectionAlerts, {
  PushedAlertsResult,
} from "../../../../../Server/Utils/SecurityEvent/Connectors/PushedConnectionAlerts";
import { SecurityRiskFinding } from "../../../../../Server/Utils/SecurityEvent/EntityRisk/SecurityEntityRiskFindings";
import SecurityEntityRiskRecorder from "../../../../../Server/Utils/SecurityEvent/EntityRisk/SecurityEntityRiskRecorder";
import RealTimeDetections from "../../../../../Server/Utils/SecurityEvent/RealTime/RealTimeDetections";
import SecurityEventDedupe from "../../../../../Server/Utils/SecurityEvent/SecurityEventDedupe";
import ThreatIntelEnricher from "../../../../../Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelEnricher";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import { SECURITY_CONNECTION_ID_ATTRIBUTE } from "../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectionDiagnostics";
import SecurityEventConnectorProvider from "../../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import NormalizedSecurityEvent from "../../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import NeuVectorNormalizer from "../../../../../Utils/SecurityEvent/Connectors/NeuVectorNormalizer";

jest.mock("../../../../../Server/Utils/Logger");

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const CONNECTION_ID: ObjectID = new ObjectID(
  "dddddddd-dddd-4ddd-8ddd-000000000001",
);

let inserted: Array<JSONObject>;
let screened: Array<JSONObject>;
let cased: Array<NormalizedSecurityEvent>;
let riskRecorded: Array<SecurityRiskFinding>;
let existing: Set<string>;
let stored: SecurityEventConnection | null;

function neuVectorConnection(
  overrides?: Partial<SecurityEventConnection>,
): SecurityEventConnection {
  const made: SecurityEventConnection = new SecurityEventConnection();
  made._id = CONNECTION_ID.toString();
  made.projectId = PROJECT_ID;
  made.name = "NeuVector prod";
  made.provider = SecurityEventConnectorProvider.NeuVector;
  made.isEnabled = true;
  Object.assign(made, overrides || {});
  return made;
}

function mixedNeuVectorBatch(): Array<NormalizedSecurityEvent> {
  const raw: Array<JSONObject> = [
    // 1. Runtime Threat -> detection (opens case)
    {
      cluster: "prod-us-1",
      name: "DDoS.Attack",
      level: "Critical",
      reported_at: "2026-12-01T09:00:00Z",
      threat_id: 1001,
      host_name: "worker-01",
      workload_name: "frontend-1",
      workload_domain: "web",
      client_ip: "198.51.100.7",
      server_ip: "10.0.1.12",
      message: "SYN flood threat detected",
    },
    // 2. Runtime Incident -> detection (opens case)
    {
      cluster: "prod-us-1",
      name: "Container.Suspicious.Process",
      level: "High",
      reported_at: "2026-12-01T09:01:00Z",
      host_name: "worker-01",
      workload_name: "checkout-1",
      workload_domain: "payments",
      proc_name: "xmrig",
      message: "Crypto miner started inside container",
    },
    // 3. Network Policy Violation -> detection (opens case)
    {
      cluster: "prod-us-1",
      level: "Warning",
      reported_at: "2026-12-01T09:02:00Z",
      policy_id: 10001,
      policy_action: "deny",
      host_name: "worker-02",
      client_id: "wl-checkout-1",
      client_name: "checkout-1",
      client_domain: "payments",
      server_ip: "203.0.113.99",
      server_port: 4444,
      message: "Egress connection denied by zero-trust policy",
    },
    // 4. Container.Quarantined -> informational confirmation (MUST NOT open case or loop)
    {
      cluster: "prod-us-1",
      name: "Container.Quarantined",
      level: "Info",
      reported_at: "2026-12-01T09:03:00Z",
      host_name: "worker-01",
      workload_name: "checkout-1",
      workload_domain: "payments",
      message: "Container was quarantined",
    },
    // 5. CVE Scan Report -> OCSF 2002 Vulnerability Finding (NO case spam; DOES feed Entity Risk)
    {
      cluster: "prod-us-1",
      name: "Container.Scan.Report",
      level: "Critical",
      reported_at: "2026-12-01T09:04:00Z",
      host_name: "worker-02",
      workload_name: "api-1",
      workload_domain: "billing",
      high_vuls: 5,
      medium_vuls: 8,
      high_vuls_list: ["CVE-2026-1111"],
      message: "Scan report with critical CVEs",
    },
    // 6. Compliance Violation -> OCSF 2003 Compliance Finding (NO case spam; DOES feed Entity Risk)
    {
      cluster: "prod-us-1",
      name: "Compliance.Host.Violation",
      level: "High",
      reported_at: "2026-12-01T09:05:00Z",
      host_name: "worker-03",
      message: "CIS Kubernetes Benchmark check failed",
    },
    // 7. Exposure Report -> OCSF 4001 Network Activity Informational (stored, no case, no risk)
    {
      notification: "exposure",
      name: "Exposure.Report",
      level: "Info",
      reported_at: "2026-12-01T09:06:00Z",
      cluster_name: "prod-us-1",
      entries: [
        {
          type: "ingress",
          service: "frontend",
          policy_action: "allow",
          entries: [{ ip: "198.51.100.1", port: 443 }],
        },
      ],
      message: "Cluster exposure report",
    },
  ];

  return raw.map((item: JSONObject): NormalizedSecurityEvent => {
    const normalized: NormalizedSecurityEvent | null =
      NeuVectorNormalizer.normalize(item);
    if (!normalized) {
      throw new Error("Expected NeuVector test event to normalize");
    }
    return normalized;
  });
}

beforeEach(() => {
  inserted = [];
  screened = [];
  cased = [];
  riskRecorded = [];
  existing = new Set();
  stored = neuVectorConnection();
  PushedConnectionAlerts.clearCache();

  jest
    .spyOn(SecurityEventDedupe, "findExistingEventUids")
    .mockImplementation((async (data: { ids: Array<string> }) => {
      return new Set(
        data.ids.filter((id: string): boolean => {
          return existing.has(id);
        }),
      );
    }) as never);

  jest
    .spyOn(OTelIngestService, "telemetryServiceFromName")
    .mockImplementation((async () => {
      return {
        serviceName: "NeuVector",
        primaryEntityId: new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-000000000002"),
        primaryEntityType: "OpenTelemetry",
        entityKeys: [],
      } as unknown as TelemetryServiceMetadata;
    }) as never);

  jest
    .spyOn(ThreatIntelEnricher, "enrichNormalizedEvents")
    .mockImplementation((async () => {
      return undefined;
    }) as never);

  jest.spyOn(SecurityEventService, "insertJsonRows").mockImplementation((async (
    rows: Array<JSONObject>,
  ) => {
    inserted.push(...rows);
  }) as never);

  jest.spyOn(RealTimeDetections, "screen").mockImplementation((async (data: {
    rows: Array<JSONObject>;
  }) => {
    screened.push(...data.rows);
  }) as never);

  jest
    .spyOn(SecurityConnectionCases, "recordImportedAlerts")
    .mockImplementation((async (data: {
      events: Array<NormalizedSecurityEvent>;
    }) => {
      cased.push(...data.events);
      return data.events.length;
    }) as never);

  jest.spyOn(SecurityEntityRiskRecorder, "record").mockImplementation((async (
    findings: Array<SecurityRiskFinding>,
  ) => {
    riskRecorded.push(...findings);
    return {
      entitiesUpdated: findings.length,
      findingsRecorded: findings.length,
      casesOpened: 0,
    };
  }) as never);

  jest
    .spyOn(SecurityEventConnectionService, "findOneBy")
    .mockImplementation((async () => {
      return stored;
    }) as never);

  jest
    .spyOn(SecurityEventConnectionService, "updateOneById")
    .mockImplementation((async () => {
      return undefined;
    }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("PushedConnectionAlerts with NeuVector", () => {
  test("accepts a NeuVector connection by id because alerts are pushed", async () => {
    await expect(
      PushedConnectionAlerts.findConnection({
        projectId: PROJECT_ID,
        connectionId: CONNECTION_ID.toString(),
      }),
    ).resolves.toBe(stored);
  });

  test("stores every event, opens cases only for runtime detections, and feeds Entity Risk from CVE & compliance findings", async () => {
    const result: PushedAlertsResult = await PushedConnectionAlerts.receive({
      projectId: PROJECT_ID,
      connection: neuVectorConnection(),
      events: mixedNeuVectorBatch(),
    });

    expect(result).toEqual({
      received: 7,
      duplicates: 0,
      stored: 7,
      detections: 3,
      casesOpened: 3,
      ownAddressBans: 0,
      // The billable bytes of the rows stored, for the daily budgets (#13793).
      storedBytes: expect.any(Number),
    });

    expect(inserted).toHaveLength(7);
    expect(screened).toHaveLength(7);

    // Every stored row is attributed to this connection.
    for (const row of inserted) {
      const attrs: JSONObject = (row["attributes"] || {}) as JSONObject;
      expect(attrs[SECURITY_CONNECTION_ID_ATTRIBUTE]).toBe(
        CONNECTION_ID.toString(),
      );
    }

    // Only the 3 runtime detections go to SecurityConnectionCases (not Quarantine info, CVE scan, Compliance, or Exposure).
    expect(cased).toHaveLength(3);
    expect(
      cased.map((e: NormalizedSecurityEvent): string => {
        return e.className;
      }),
    ).toEqual(["Detection Finding", "Detection Finding", "Detection Finding"]);

    // CVE scan (2002) and Compliance (2003) findings feed Entity Risk without spamming cases!
    expect(riskRecorded).toHaveLength(2);
    expect(
      riskRecorded.map((f: SecurityRiskFinding): string => {
        return f.entities[0]!.value;
      }),
    ).toEqual(["worker-02", "worker-03"]);
  });

  test("deduplicates redelivered NeuVector webhook events", async () => {
    const batch: Array<NormalizedSecurityEvent> = mixedNeuVectorBatch();
    for (const event of batch) {
      existing.add(event.eventUid);
    }

    const result: PushedAlertsResult = await PushedConnectionAlerts.receive({
      projectId: PROJECT_ID,
      connection: neuVectorConnection(),
      events: batch,
    });

    expect(result).toEqual({
      received: 7,
      duplicates: 7,
      stored: 0,
      detections: 0,
      casesOpened: 0,
    });
    expect(inserted).toHaveLength(0);
    expect(cased).toHaveLength(0);
    expect(riskRecorded).toHaveLength(0);
  });

  test("keeps events but opens no cases and records no risk when the connection is disabled", async () => {
    const result: PushedAlertsResult = await PushedConnectionAlerts.receive({
      projectId: PROJECT_ID,
      connection: neuVectorConnection({ isEnabled: false }),
      events: mixedNeuVectorBatch(),
    });

    expect(result.stored).toBe(7);
    expect(result.casesOpened).toBe(0);
    expect(cased).toHaveLength(0);
    expect(riskRecorded).toHaveLength(0);
  });
});
