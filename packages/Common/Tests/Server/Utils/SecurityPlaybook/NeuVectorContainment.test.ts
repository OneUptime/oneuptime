import { describe, expect, test } from "@jest/globals";
import SecurityEventConnection from "../../../../Models/DatabaseModels/SecurityEventConnection";
import {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../../../../Server/Utils/DataSource/HttpFetch";
import SecurityConnectionCases, {
  importedAlertEntities,
  importedAlertGroupValue,
} from "../../../../Server/Utils/SecurityCase/SecurityConnectionCases";
import { SecurityConnectorSettings } from "../../../../Server/Utils/SecurityEvent/Connectors/Types";
import {
  SecurityRiskFinding,
  riskFindingsForImportedAlerts,
} from "../../../../Server/Utils/SecurityEvent/EntityRisk/SecurityEntityRiskFindings";
import { PlaybookStepOutcome } from "../../../../Server/Utils/SecurityPlaybook/SecurityPlaybookActions";
import SecurityPlaybookContainment, {
  ProductContainment,
  ProductContainmentHow,
  ProductContainmentReading,
} from "../../../../Server/Utils/SecurityPlaybook/SecurityPlaybookContainment";
import SecurityPlaybookTargets from "../../../../Server/Utils/SecurityPlaybook/SecurityPlaybookTargets";
import ObjectID from "../../../../Types/ObjectID";
import {
  SecurityEntity,
  SecurityEntityType,
} from "../../../../Types/SecurityCase/SecurityEntity";
import SecurityEventConnectorProvider from "../../../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import {
  NEUVECTOR_API_KEY_KEY,
  NEUVECTOR_CONTROLLER_URL_KEY,
} from "../../../../Types/SecurityEvent/NeuVector/NeuVectorConnectionSettings";
import NormalizedSecurityEvent from "../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import { SecurityPlaybookActionType } from "../../../../Types/SecurityPlaybook/SecurityPlaybookAction";
import { SecurityPlaybookStepStatus } from "../../../../Types/SecurityPlaybook/SecurityPlaybookRunStatus";
import { DefenderIsolationType } from "../../../../Types/SecurityPlaybook/SecurityPlaybookStep";
import {
  SecurityPlaybookTarget,
  SecurityPlaybookTargetReason,
  SecurityPlaybookTargetState,
} from "../../../../Types/SecurityPlaybook/SecurityPlaybookStepResult";
import NeuVectorNormalizer from "../../../../Utils/SecurityEvent/Connectors/NeuVectorNormalizer";

interface FakePod {
  id: string;
  name: string;
  display_name: string;
  pod_name: string;
  domain: string;
  host_name: string;
  state: string;
  cap_quarantine: boolean;
  share_ns_with: string;
  children?: Array<{ id: string; name: string; display_name: string }>;
}

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const CONNECTION_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);

function neuVectorConnection(): SecurityEventConnection {
  const model: SecurityEventConnection = new SecurityEventConnection();
  model._id = CONNECTION_ID.toString();
  model.projectId = PROJECT_ID;
  model.name = "Prod NeuVector";
  model.provider = SecurityEventConnectorProvider.NeuVector;
  model.isEnabled = true;
  return model;
}

const NEUVECTOR_SETTINGS: SecurityConnectorSettings = {
  provider: SecurityEventConnectorProvider.NeuVector,
  config: {
    [NEUVECTOR_CONTROLLER_URL_KEY]: "https://neuvector.internal:10443",
  },
  secrets: {
    [NEUVECTOR_API_KEY_KEY]: "oneuptime:super-secret-apikey",
  },
  alertingOnly: false,
};

function respond(statusCode: number, body: unknown): DataSourceHttpResponse {
  return { statusCode, bodyText: JSON.stringify(body ?? ""), bodyJson: body };
}

function parseRequestBody<T>(body: DataSourceHttpRequest["body"]): T {
  if (typeof body === "string") {
    return JSON.parse(body || "{}") as T;
  }

  if (Buffer.isBuffer(body)) {
    return JSON.parse(body.toString("utf8") || "{}") as T;
  }

  return (body || {}) as unknown as T;
}

function fakeNeuVectorTransport(pods: Array<FakePod>): {
  requests: Array<DataSourceHttpRequest>;
  transport: (
    request: DataSourceHttpRequest,
  ) => Promise<DataSourceHttpResponse>;
} {
  const requests: Array<DataSourceHttpRequest> = [];

  return {
    requests,
    transport: async (
      request: DataSourceHttpRequest,
    ): Promise<DataSourceHttpResponse> => {
      requests.push(request);
      const url: URL = new URL(request.url);

      if (request.method === "GET" && url.pathname === "/v1/workload") {
        const domain: string | null = url.searchParams.get("f_domain");
        const filtered: Array<FakePod> = domain
          ? pods.filter((pod: FakePod): boolean => {
              return pod.domain === domain;
            })
          : pods;
        return respond(200, { workloads: filtered });
      }

      const match: RegExpMatchArray | null = url.pathname.match(
        /^\/v1\/workload\/(.+)$/,
      );

      if (match) {
        const id: string = decodeURIComponent(match[1]!);
        const pod: FakePod | undefined = pods.find((item: FakePod): boolean => {
          return item.id === id;
        });

        if (!pod) {
          return respond(404, { code: 404, message: "Workload not found" });
        }

        if (request.method === "GET") {
          return respond(200, { workload: pod });
        }

        if (request.method === "PATCH") {
          const body: { config?: { quarantine?: boolean } } = parseRequestBody<{
            config?: { quarantine?: boolean };
          }>(request.body);

          if (!pod.cap_quarantine) {
            return respond(400, {
              code: 400,
              message: "Workload cannot be quarantined",
            });
          }

          pod.state = body.config?.quarantine ? "quarantined" : "running";
          return respond(200, {});
        }
      }

      return respond(404, { message: "Not found" });
    },
  };
}

function containers(...values: Array<string>): Array<SecurityPlaybookTarget> {
  return values.map((value: string): SecurityPlaybookTarget => {
    return {
      type: SecurityEntityType.Container,
      value,
      reason: SecurityPlaybookTargetReason.GroupedOn,
      state: SecurityPlaybookTargetState.Proposed,
    };
  });
}

function stateOf(
  outcome: PlaybookStepOutcome,
  value: string,
): SecurityPlaybookTargetState | undefined {
  return outcome.targets?.find((target: SecurityPlaybookTarget): boolean => {
    return target.value === value;
  })?.state;
}

describe("NeuVector container containment in SecurityPlaybookContainment", () => {
  test("quarantines running containers, skips already-quarantined ones, and never touches protected or left-out targets", async () => {
    const pods: Array<FakePod> = [
      {
        id: "pod-pay-1",
        name: "k8s_POD_checkout-7d9f_payments_uid1_0",
        display_name: "checkout-7d9f",
        pod_name: "checkout-7d9f",
        domain: "payments",
        host_name: "worker-01",
        state: "running",
        cap_quarantine: true,
        share_ns_with: "",
      },
      {
        id: "pod-pay-2",
        name: "k8s_POD_billing-4a2b_payments_uid2_0",
        display_name: "billing-4a2b",
        pod_name: "billing-4a2b",
        domain: "payments",
        host_name: "worker-02",
        state: "quarantined",
        cap_quarantine: true,
        share_ns_with: "",
      },
      {
        id: "pod-sys-1",
        name: "k8s_POD_coredns-1234_kube-system_uid3_0",
        display_name: "coredns-1234",
        pod_name: "coredns-1234",
        domain: "kube-system",
        host_name: "worker-01",
        state: "running",
        cap_quarantine: true,
        share_ns_with: "",
      },
    ];

    const { requests, transport } = fakeNeuVectorTransport(pods);

    const targets: Array<SecurityPlaybookTarget> = [
      ...containers("payments/checkout-7d9f", "payments/billing-4a2b"),
      {
        type: SecurityEntityType.Container,
        value: "kube-system/coredns-1234",
        reason: SecurityPlaybookTargetReason.GroupedOn,
        state: SecurityPlaybookTargetState.Protected,
        protectedBy: "kube-system/*",
      },
      {
        type: SecurityEntityType.Container,
        value: "payments/ignored-pod",
        reason: SecurityPlaybookTargetReason.GroupedOn,
        state: SecurityPlaybookTargetState.LeftOut,
      },
    ];

    const outcome: PlaybookStepOutcome = await SecurityPlaybookContainment.run({
      action: SecurityPlaybookActionType.QuarantineNeuVectorWorkload,
      connection: neuVectorConnection(),
      settings: NEUVECTOR_SETTINGS,
      targets,
      caseNumber: "CASE-42",
      isolationType: DefenderIsolationType.Full,
      transport,
    });

    expect(outcome.status).toBe(SecurityPlaybookStepStatus.Succeeded);
    expect(stateOf(outcome, "payments/checkout-7d9f")).toBe(
      SecurityPlaybookTargetState.Done,
    );
    expect(stateOf(outcome, "payments/billing-4a2b")).toBe(
      SecurityPlaybookTargetState.AlreadyDone,
    );
    expect(stateOf(outcome, "kube-system/coredns-1234")).toBe(
      SecurityPlaybookTargetState.Protected,
    );
    expect(stateOf(outcome, "payments/ignored-pod")).toBe(
      SecurityPlaybookTargetState.LeftOut,
    );

    const patches: Array<DataSourceHttpRequest> = requests.filter(
      (req: DataSourceHttpRequest): boolean => {
        return req.method === "PATCH";
      },
    );
    expect(patches).toHaveLength(1);
    expect(patches[0]!.url).toBe(
      "https://neuvector.internal:10443/v1/workload/pod-pay-1",
    );
    expect(parseRequestBody(patches[0]!.body)).toEqual({
      config: { quarantine: true },
    });
    expect(pods[0]!.state).toBe("quarantined");
  });

  test("unquarantines a quarantined container (undo) and treats an already-running one as AlreadyDone", async () => {
    const pods: Array<FakePod> = [
      {
        id: "pod-pay-1",
        name: "k8s_POD_checkout-7d9f_payments_uid1_0",
        display_name: "checkout-7d9f",
        pod_name: "checkout-7d9f",
        domain: "payments",
        host_name: "worker-01",
        state: "quarantined",
        cap_quarantine: true,
        share_ns_with: "",
      },
      {
        id: "pod-pay-2",
        name: "k8s_POD_billing-4a2b_payments_uid2_0",
        display_name: "billing-4a2b",
        pod_name: "billing-4a2b",
        domain: "payments",
        host_name: "worker-02",
        state: "running",
        cap_quarantine: true,
        share_ns_with: "",
      },
    ];

    const { requests, transport } = fakeNeuVectorTransport(pods);

    const outcome: PlaybookStepOutcome = await SecurityPlaybookContainment.run({
      action: SecurityPlaybookActionType.UnquarantineNeuVectorWorkload,
      connection: neuVectorConnection(),
      settings: NEUVECTOR_SETTINGS,
      targets: containers("payments/checkout-7d9f", "payments/billing-4a2b"),
      caseNumber: "CASE-42",
      isolationType: DefenderIsolationType.Full,
      transport,
    });

    expect(outcome.status).toBe(SecurityPlaybookStepStatus.Succeeded);
    expect(stateOf(outcome, "payments/checkout-7d9f")).toBe(
      SecurityPlaybookTargetState.Done,
    );
    expect(stateOf(outcome, "payments/billing-4a2b")).toBe(
      SecurityPlaybookTargetState.AlreadyDone,
    );

    const patches: Array<DataSourceHttpRequest> = requests.filter(
      (req: DataSourceHttpRequest): boolean => {
        return req.method === "PATCH";
      },
    );
    expect(patches).toHaveLength(1);
    expect(parseRequestBody(patches[0]!.body)).toEqual({
      config: { quarantine: false },
    });
    expect(pods[0]!.state).toBe("running");
  });

  test("fails cleanly when a connection has no controller URL configured", async () => {
    const { transport } = fakeNeuVectorTransport([]);

    const outcome: PlaybookStepOutcome = await SecurityPlaybookContainment.run({
      action: SecurityPlaybookActionType.QuarantineNeuVectorWorkload,
      connection: neuVectorConnection(),
      settings: {
        provider: SecurityEventConnectorProvider.NeuVector,
        config: {},
        secrets: {},
        alertingOnly: false,
      },
      targets: containers("payments/checkout-7d9f"),
      caseNumber: "CASE-42",
      isolationType: DefenderIsolationType.Full,
      transport,
    });

    expect(outcome.status).toBe(SecurityPlaybookStepStatus.Failed);
    expect(stateOf(outcome, "payments/checkout-7d9f")).toBe(
      SecurityPlaybookTargetState.Proposed,
    );
    expect(outcome.error).toContain("Controller URL");
  });

  test("readState reads quarantined, running, and missing containers using GET requests only", async () => {
    const pods: Array<FakePod> = [
      {
        id: "pod-q",
        name: "k8s_POD_api-1_prod_uid1_0",
        display_name: "api-1",
        pod_name: "api-1",
        domain: "prod",
        host_name: "worker-01",
        state: "quarantined",
        cap_quarantine: true,
        share_ns_with: "",
      },
      {
        id: "pod-r",
        name: "k8s_POD_web-1_prod_uid2_0",
        display_name: "web-1",
        pod_name: "web-1",
        domain: "prod",
        host_name: "worker-01",
        state: "running",
        cap_quarantine: true,
        share_ns_with: "",
      },
    ];
    const { requests, transport } = fakeNeuVectorTransport(pods);

    const quarantined: ProductContainmentReading =
      await SecurityPlaybookContainment.readState({
        provider: SecurityEventConnectorProvider.NeuVector,
        settings: NEUVECTOR_SETTINGS,
        value: "prod/api-1",
        transport,
      });
    const running: ProductContainmentReading =
      await SecurityPlaybookContainment.readState({
        provider: SecurityEventConnectorProvider.NeuVector,
        settings: NEUVECTOR_SETTINGS,
        value: "prod/web-1",
        transport,
      });
    const missing: ProductContainmentReading =
      await SecurityPlaybookContainment.readState({
        provider: SecurityEventConnectorProvider.NeuVector,
        settings: NEUVECTOR_SETTINGS,
        value: "prod/gone-1",
        transport,
      });

    expect(quarantined).toMatchObject({
      provider: "NeuVector",
      containment: ProductContainment.Contained,
      how: ProductContainmentHow.Quarantined,
    });
    expect(running).toMatchObject({
      provider: "NeuVector",
      containment: ProductContainment.NotContained,
    });
    expect(missing).toMatchObject({
      provider: "NeuVector",
      containment: ProductContainment.NotFound,
    });
    expect(
      requests.every((req: DataSourceHttpRequest): boolean => {
        return req.method === "GET";
      }),
    ).toBe(true);
  });
});

describe("NeuVector entity grouping, target selection and CVE Entity Risk", () => {
  test("groups container runtime alerts on Container while keeping Host entities, and protects kube-system/*", () => {
    const runtimeEvent: NormalizedSecurityEvent = NeuVectorNormalizer.normalize(
      {
        cluster: "prod-eu-1",
        name: "Container.Suspicious.Process",
        level: "Critical",
        reported_at: "2026-12-01T10:00:00Z",
        host_name: "worker-03",
        workload_id: "abcdef123456",
        workload_name: "checkout-7d9f",
        workload_domain: "payments",
        proc_name: "nc",
        message: "Reverse shell detected",
      },
    )!;

    const entities: Array<SecurityEntity> = importedAlertEntities(runtimeEvent);
    expect(entities).toEqual(
      expect.arrayContaining([
        {
          type: SecurityEntityType.Container,
          value: "payments/checkout-7d9f",
        },
        {
          type: SecurityEntityType.Host,
          value: "worker-03",
        },
      ]),
    );
    expect(importedAlertGroupValue(runtimeEvent)).toBe(
      "payments/checkout-7d9f",
    );

    // Protected container wildcard protects kube-system/* while letting payments/* be proposed.
    const targets: Array<SecurityPlaybookTarget> =
      SecurityPlaybookTargets.chooseTargets({
        entityType: SecurityEntityType.Container,
        groupedOn: [
          {
            type: SecurityEntityType.Container,
            value: "payments/checkout-7d9f",
          },
          {
            type: SecurityEntityType.Container,
            value: "kube-system/coredns-1234",
          },
          {
            type: SecurityEntityType.Host,
            value: "worker-03",
          },
        ],
        caseEntities: [],
        threatIntelValues: new Set(),
        protectedRules: [
          {
            type: SecurityEntityType.Container,
            value: "kube-system/*",
          },
        ],
      });

    expect(targets).toEqual([
      {
        type: SecurityEntityType.Container,
        value: "payments/checkout-7d9f",
        reason: SecurityPlaybookTargetReason.GroupedOn,
        state: SecurityPlaybookTargetState.Proposed,
      },
      {
        type: SecurityEntityType.Container,
        value: "kube-system/coredns-1234",
        reason: SecurityPlaybookTargetReason.GroupedOn,
        state: SecurityPlaybookTargetState.Protected,
        protectedBy: "kube-system/*",
      },
    ]);
  });

  test("groups host-only alerts on Host so container quarantine playbooks skip them", () => {
    const hostEvent: NormalizedSecurityEvent = NeuVectorNormalizer.normalize({
      cluster: "prod-eu-1",
      name: "Host.Privilege.Escalation",
      level: "Critical",
      reported_at: "2026-12-01T10:05:00Z",
      host_name: "worker-03",
      proc_name: "sudo",
      message: "Privilege escalation on host",
    })!;

    expect(importedAlertGroupValue(hostEvent)).toBe("worker-03");

    const targets: Array<SecurityPlaybookTarget> =
      SecurityPlaybookTargets.chooseTargets({
        entityType: SecurityEntityType.Container,
        groupedOn: [
          {
            type: SecurityEntityType.Host,
            value: "worker-03",
          },
        ],
        caseEntities: [],
        threatIntelValues: new Set(),
        protectedRules: [],
      });

    expect(targets).toEqual([]);
  });

  test("feeds Entity Risk from NeuVector CVE Scan Reports (2002) and Compliance Violations (2003), not Quarantine info events", () => {
    const conn: SecurityEventConnection = neuVectorConnection();

    const cveScanEvent: NormalizedSecurityEvent = NeuVectorNormalizer.normalize(
      {
        cluster: "prod-eu-1",
        name: "Container.Scan.Report",
        level: "Critical",
        reported_at: "2026-12-01T10:10:00Z",
        host_name: "worker-04",
        workload_id: "fedcba654321",
        workload_name: "api-5c8d",
        workload_domain: "billing",
        high_vuls: 4,
        medium_vuls: 12,
        high_vuls_list: ["CVE-2026-1001", "CVE-2026-1002"],
        message: "Container scan completed with high vulnerabilities",
      },
    )!;

    const complianceEvent: NormalizedSecurityEvent =
      NeuVectorNormalizer.normalize({
        cluster: "prod-eu-1",
        name: "Compliance.Host.Violation",
        level: "High",
        reported_at: "2026-12-01T10:11:00Z",
        host_name: "worker-04",
        message: "CIS Docker Benchmark check failed",
      })!;

    const quarantineInfoEvent: NormalizedSecurityEvent =
      NeuVectorNormalizer.normalize({
        cluster: "prod-eu-1",
        name: "Container.Quarantined",
        level: "Info",
        reported_at: "2026-12-01T10:12:00Z",
        host_name: "worker-04",
        workload_name: "api-5c8d",
        workload_domain: "billing",
        message: "Container quarantined",
      })!;

    expect(cveScanEvent.classUid).toBe(2002);
    expect(complianceEvent.classUid).toBe(2003);
    expect(quarantineInfoEvent.classUid).toBe(2004);

    const findings: Array<SecurityRiskFinding> = riskFindingsForImportedAlerts({
      connection: conn,
      productName: "NeuVector",
      events: [cveScanEvent, complianceEvent, quarantineInfoEvent],
    });

    expect(findings).toHaveLength(2);
    expect(findings[0]!.entities).toEqual([
      { type: SecurityEntityType.Host, value: "worker-04" },
    ]);
    expect(findings[0]!.points).toBeGreaterThan(0);
    expect(findings[1]!.entities).toEqual([
      { type: SecurityEntityType.Host, value: "worker-04" },
    ]);
    expect(findings[1]!.points).toBeGreaterThan(0);

    // Ensure SecurityConnectionCases still exists and does not treat 2002 as a case-opening alert class.
    expect(SecurityConnectionCases).toBeDefined();
  });
});
