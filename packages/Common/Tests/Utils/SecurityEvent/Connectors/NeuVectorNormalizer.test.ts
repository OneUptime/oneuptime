import { describe, expect, test } from "@jest/globals";
import { JSONObject } from "../../../../Types/JSON";
import NormalizedSecurityEvent from "../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import OcsfSeverity from "../../../../Types/SecurityEvent/OcsfSeverity";
import SecurityEventFormat from "../../../../Types/SecurityEvent/SecurityEventFormat";
import {
  NEUVECTOR_EVENT_KIND_ATTRIBUTE,
  NEUVECTOR_WORKLOAD_ENTITY_ATTRIBUTE,
} from "../../../../Types/SecurityEvent/NeuVector/NeuVectorConnectionSettings";
import NeuVectorNormalizer, {
  NEUVECTOR_COMPLIANCE_FINDING_CLASS_UID,
  NEUVECTOR_DETECTION_FINDING_CLASS_UID,
  NEUVECTOR_NETWORK_ACTIVITY_CLASS_UID,
  NEUVECTOR_PRODUCT_NAME,
  NEUVECTOR_VENDOR_NAME,
  NEUVECTOR_VULNERABILITY_FINDING_CLASS_UID,
  NeuVectorEventKind,
  formatNeuVectorWorkloadEntity,
  isNeuVectorEvent,
} from "../../../../Utils/SecurityEvent/Connectors/NeuVectorNormalizer";
import SecurityEventNormalizer from "../../../../Utils/SecurityEvent/SecurityEventNormalizer";

/*
 * Payloads recorded directly from NeuVector v5.7.0's controller structs
 * (controller/api/log_apis.go, controller/common/output.go,
 * controller/cache/exposure.go).
 */

const PROCESS_INCIDENT_WEBHOOK: JSONObject = {
  cluster: "production-eks",
  cluster_name: "production-eks",
  name: "Process.Profile.Violation",
  level: "Warning",
  reported_timestamp: 1737126591,
  reported_at: "2025-01-17T15:09:51Z",
  response_rule_id: 1,
  id: "c844d75d-012c-49fe-af5d-e0703ffb0592",
  host_id: "ip-10-0-1-100:2bdb0d42-a231-5bdc-6d96-b8a310564fd3",
  host_name: "ip-10-0-1-100",
  enforcer_id:
    "b2ab72ca2c105093a929f7f286f18f5a5f4a337665ee6ba691ec956d1e095a02",
  enforcer_name: "neuvector-enforcer-pod-n64l5",
  workload_id:
    "0dc2075cc67c345cf621f9962d0e9296f99c4df542236a15d00de2906c703876",
  workload_name: "alertmanager-0",
  workload_domain: "cattle-monitoring-system",
  workload_image: "docker.io/rancher/mirrored-prometheus-alertmanager:v0.27.0",
  workload_service: "alertmanager.cattle-monitoring-system",
  proc_name: "ping",
  proc_path: "/bin/ping",
  proc_cmd: "ping 8.8.8.8",
  proc_effective_uid: 1000,
  proc_effective_user: "nobody",
  proc_parent_name: "sh",
  proc_parent_path: "/bin/sh",
  action: "violate",
  group: "nv.alertmanager-0.cattle-monitoring-system",
  rule_id: "00000000-0000-0000-0000-000000000006",
  count: 1,
  message: "Process profile violation, not from its root process",
};

const THREAT_WEBHOOK: JSONObject = {
  cluster: "production-eks",
  cluster_name: "production-eks",
  name: "Apache.Struts.Remote.Code.Execution",
  level: "Critical",
  reported_timestamp: 1737126700,
  reported_at: "2025-01-17T15:11:40Z",
  host_name: "ip-10-0-1-101",
  enforcer_name: "neuvector-enforcer-pod-x91ab",
  id: "a1111111-2222-3333-4444-555555555555",
  threat_id: 100042,
  client_workload_id: "external",
  client_workload_name: "external",
  server_workload_id:
    "1111111111111111111111111111111111111111111111111111111111111111",
  server_workload_name: "payments-api-7f9b8c-xk2lm",
  server_workload_domain: "payments",
  server_workload_image: "registry.example.com/payments-api:1.4.2",
  severity: "Critical",
  action: "deny",
  count: 3,
  client_ip: "198.51.100.42",
  server_ip: "10.244.1.19",
  client_port: 54321,
  server_port: 8080,
  application: "HTTP",
  sensor: "waf.default",
  target: "server",
  message: "Detected Apache Struts RCE attempt",
};

const VIOLATION_WEBHOOK: JSONObject = {
  cluster: "production-eks",
  cluster_name: "production-eks",
  level: "Warning",
  reported_timestamp: 1737126800,
  reported_at: "2025-01-17T15:13:20Z",
  host_name: "ip-10-0-1-102",
  enforcer_name: "neuvector-enforcer-pod-v1",
  id: "b2222222-3333-4444-5555-666666666666",
  client_id: "2222222222222222222222222222222222222222222222222222222222222222",
  client_name: "checkout-55d8f-99abc",
  client_domain: "payments",
  server_id: "external",
  server_name: "external",
  server_port: 443,
  ip_proto: 6,
  applications: ["SSL"],
  sessions: 2,
  policy_action: "deny",
  policy_id: 1004,
  client_ip: "10.244.2.15",
  server_ip: "203.0.113.88",
  fqdn: "c2.evil.example",
};

const CVE_SCAN_REPORT_WEBHOOK: JSONObject = {
  cluster: "production-eks",
  cluster_name: "production-eks",
  name: "Container.Scan.Report",
  level: "Info",
  reported_timestamp: 1737127000,
  reported_at: "2025-01-17T15:16:40Z",
  host_name: "ip-10-0-1-100",
  workload_id:
    "0dc2075cc67c345cf621f9962d0e9296f99c4df542236a15d00de2906c703876",
  workload_name: "payments-api-7f9b8c-xk2lm",
  workload_domain: "payments",
  workload_image: "registry.example.com/payments-api:1.4.2",
  base_os: "alpine:3.19",
  cvedb_version: "3.920",
  critical_vul_cnt: 2,
  high_vul_cnt: 3,
  medium_vul_cnt: 5,
  critical_vuls: ["CVE-2024-1111", "CVE-2024-2222"],
  high_vuls: ["CVE-2024-3333", "CVE-2024-4444", "CVE-2024-5555"],
  medium_vuls: ["CVE-2024-6666"],
};

describe("NeuVectorNormalizer", () => {
  test("formats container entities cleanly and ignores synthetic NeuVector endpoints", () => {
    expect(
      formatNeuVectorWorkloadEntity({
        domain: "payments",
        name: "checkout-1",
        id: "abc123",
      }),
    ).toBe("payments/checkout-1");
    expect(
      formatNeuVectorWorkloadEntity({
        domain: "",
        name: "redis-standalone",
        id: "abc123",
      }),
    ).toBe("redis-standalone");
    expect(
      formatNeuVectorWorkloadEntity({
        domain: "payments",
        name: "payments/checkout-1",
      }),
    ).toBe("payments/checkout-1");
    expect(
      formatNeuVectorWorkloadEntity({
        domain: "",
        name: "external",
        id: "external",
      }),
    ).toBe("");
    expect(
      formatNeuVectorWorkloadEntity({
        domain: "",
        name: "nodes",
        id: "nodes",
      }),
    ).toBe("");
  });

  test("normalizes a runtime Process.Profile.Violation incident into an OCSF Detection Finding", () => {
    expect(isNeuVectorEvent(PROCESS_INCIDENT_WEBHOOK)).toBe(true);
    expect(SecurityEventNormalizer.detectFormat(PROCESS_INCIDENT_WEBHOOK)).toBe(
      SecurityEventFormat.NeuVector,
    );

    const normalized: NormalizedSecurityEvent | null =
      NeuVectorNormalizer.normalize(PROCESS_INCIDENT_WEBHOOK);

    expect(normalized).not.toBeNull();
    expect(normalized!.vendorName).toBe(NEUVECTOR_VENDOR_NAME);
    expect(normalized!.productName).toBe(NEUVECTOR_PRODUCT_NAME);
    expect(normalized!.classUid).toBe(NEUVECTOR_DETECTION_FINDING_CLASS_UID);
    expect(normalized!.severityName).toBe(OcsfSeverity.Medium);
    expect(normalized!.statusName).toBe("Alerted");
    expect(normalized!.eventUid).toBe(
      "neuvector:incident:c844d75d-012c-49fe-af5d-e0703ffb0592",
    );
    expect(normalized!.principalHost).toBe("ip-10-0-1-100");
    expect(normalized!.principalUser).toBe("nobody");
    expect(normalized!.processName).toBe("ping");
    expect(normalized!.processPath).toBe("/bin/ping");
    expect(normalized!.processCommandLine).toBe("ping 8.8.8.8");
    expect(normalized!.parentProcessName).toBe("sh");
    expect(normalized!.parentProcessPath).toBe("/bin/sh");
    expect(normalized!.mitreTactics).toEqual(["TA0002"]);
    expect(normalized!.mitreTechniques).toEqual(["T1059"]);
    expect(normalized!.attributes[NEUVECTOR_WORKLOAD_ENTITY_ATTRIBUTE]).toBe(
      "cattle-monitoring-system/alertmanager-0",
    );
    expect(normalized!.attributes["k8s.cluster.name"]).toBe("production-eks");
    expect(normalized!.attributes["k8s.node.name"]).toBe("ip-10-0-1-100");
    expect(normalized!.observables).toEqual(
      expect.arrayContaining([
        "ip-10-0-1-100",
        "production-eks",
        "cattle-monitoring-system/alertmanager-0",
      ]),
    );
    expect(NeuVectorNormalizer.isDetection(normalized!)).toBe(true);
  });

  test("normalizes privilege escalation incidents as High/Critical with container escape MITRE", () => {
    const privEsc: NormalizedSecurityEvent | null =
      NeuVectorNormalizer.normalize({
        ...PROCESS_INCIDENT_WEBHOOK,
        id: "priv-1",
        name: "Container.Privilege.Escalation",
        level: "Critical",
        action: "Denied",
      });

    expect(privEsc).not.toBeNull();
    expect(privEsc!.severityName).toBe(OcsfSeverity.Critical);
    expect(privEsc!.statusName).toBe("Blocked");
    expect(privEsc!.mitreTactics).toEqual(["TA0004"]);
    expect(privEsc!.mitreTechniques).toEqual(["T1611", "T1068"]);
    expect(NeuVectorNormalizer.isDetection(privEsc!)).toBe(true);
  });

  test("marks Container.Quarantined and Container.Unquarantined as Informational non-detections to avoid loops", () => {
    for (const name of ["Container.Quarantined", "Container.Unquarantined"]) {
      const normalized: NormalizedSecurityEvent | null =
        NeuVectorNormalizer.normalize({
          ...PROCESS_INCIDENT_WEBHOOK,
          id: `quar-${name}`,
          name,
          level: "Warning",
        });

      expect(normalized).not.toBeNull();
      expect(normalized!.severityName).toBe(OcsfSeverity.Informational);
      expect(normalized!.attributes[NEUVECTOR_EVENT_KIND_ATTRIBUTE]).toBe(
        NeuVectorEventKind.Containment,
      );
      expect(NeuVectorNormalizer.isDetection(normalized!)).toBe(false);
    }
  });

  test("normalizes a Threat payload with attacker/target orientation and MITRE inference", () => {
    const normalized: NormalizedSecurityEvent | null =
      NeuVectorNormalizer.normalize(THREAT_WEBHOOK);

    expect(normalized).not.toBeNull();
    expect(normalized!.classUid).toBe(NEUVECTOR_DETECTION_FINDING_CLASS_UID);
    expect(normalized!.severityName).toBe(OcsfSeverity.Critical);
    expect(normalized!.statusName).toBe("Blocked");
    expect(normalized!.principalIp).toBe("198.51.100.42");
    expect(normalized!.targetIp).toBe("10.244.1.19");
    expect(normalized!.targetPort).toBe(8080);
    expect(normalized!.principalHost).toBe("ip-10-0-1-101");
    expect(normalized!.attributes[NEUVECTOR_WORKLOAD_ENTITY_ATTRIBUTE]).toBe(
      "payments/payments-api-7f9b8c-xk2lm",
    );
    expect(normalized!.mitreTactics).toEqual(["TA0001"]);
    expect(normalized!.mitreTechniques).toEqual(["T1190"]);
    expect(NeuVectorNormalizer.isDetection(normalized!)).toBe(true);
  });

  test("normalizes a Zero-Trust Network Policy Violation with external FQDN and ignores synthetic 'external' workload", () => {
    const normalized: NormalizedSecurityEvent | null =
      NeuVectorNormalizer.normalize(VIOLATION_WEBHOOK);

    expect(normalized).not.toBeNull();
    expect(normalized!.classUid).toBe(NEUVECTOR_DETECTION_FINDING_CLASS_UID);
    expect(normalized!.ruleName).toBe("Network Policy Violation (Denied)");
    expect(normalized!.statusName).toBe("Blocked");
    expect(normalized!.principalIp).toBe("10.244.2.15");
    expect(normalized!.targetIp).toBe("203.0.113.88");
    expect(normalized!.targetPort).toBe(443);
    expect(normalized!.attributes[NEUVECTOR_WORKLOAD_ENTITY_ATTRIBUTE]).toBe(
      "payments/checkout-55d8f-99abc",
    );
    expect(normalized!.observables).toContain("c2.evil.example");
    expect(normalized!.observables).not.toContain("external");
    expect(NeuVectorNormalizer.isDetection(normalized!)).toBe(true);
  });

  test("normalizes CVE Scan Reports into OCSF Vulnerability Findings (2002) with CVE observables and no direct case spam", () => {
    const normalized: NormalizedSecurityEvent | null =
      NeuVectorNormalizer.normalize(CVE_SCAN_REPORT_WEBHOOK);

    expect(normalized).not.toBeNull();
    expect(normalized!.classUid).toBe(
      NEUVECTOR_VULNERABILITY_FINDING_CLASS_UID,
    );
    expect(normalized!.className).toBe("Vulnerability Finding");
    expect(normalized!.severityName).toBe(OcsfSeverity.Critical);
    expect(normalized!.principalHost).toBe("ip-10-0-1-100");
    expect(normalized!.attributes["neuvector.cve.critical_count"]).toBe(2);
    expect(normalized!.attributes["neuvector.cve.high_count"]).toBe(3);
    expect(normalized!.attributes["neuvector.cve.critical"]).toBe(
      "CVE-2024-1111,CVE-2024-2222",
    );
    expect(normalized!.observables).toEqual(
      expect.arrayContaining([
        "ip-10-0-1-100",
        "production-eks",
        "payments/payments-api-7f9b8c-xk2lm",
        "CVE-2024-1111",
        "CVE-2024-3333",
      ]),
    );
    // Feeds Entity Risk without opening a case per scan.
    expect(NeuVectorNormalizer.isDetection(normalized!)).toBe(false);

    // Clean scan -> Informational.
    const clean: NormalizedSecurityEvent | null = NeuVectorNormalizer.normalize(
      {
        ...CVE_SCAN_REPORT_WEBHOOK,
        critical_vul_cnt: 0,
        high_vul_cnt: 0,
        medium_vul_cnt: 0,
        critical_vuls: [],
        high_vuls: [],
        medium_vuls: [],
      },
    );

    expect(clean!.severityName).toBe(OcsfSeverity.Informational);
    expect(clean!.statusName).toBe("Clean");
  });

  test("normalizes Compliance violations into OCSF Compliance Findings (2003)", () => {
    const normalized: NormalizedSecurityEvent | null =
      NeuVectorNormalizer.normalize({
        notification: "audit",
        name: "Compliance.Host.Violation",
        level: "Warning",
        reported_timestamp: 1737127100,
        reported_at: "2025-01-17T15:18:20Z",
        cluster_name: "production-eks",
        host_name: "ip-10-0-1-100",
        items: ["K.4.1.1", "K.4.2.1"],
      });

    expect(normalized).not.toBeNull();
    expect(normalized!.classUid).toBe(NEUVECTOR_COMPLIANCE_FINDING_CLASS_UID);
    expect(normalized!.severityName).toBe(OcsfSeverity.Medium);
    expect(NeuVectorNormalizer.isDetection(normalized!)).toBe(false);
  });

  test("normalizes Admission Control Denied as a detection and Allowed as Informational", () => {
    const denied: NormalizedSecurityEvent | null =
      NeuVectorNormalizer.normalize({
        cluster_name: "production-eks",
        name: "Admission.Control.Denied",
        level: "Warning",
        reported_at: "2025-01-17T15:19:00Z",
        user: "alice@example.com",
        image: "untrusted/app:latest",
        message: "High CVEs exceed threshold",
      });

    expect(denied!.classUid).toBe(NEUVECTOR_DETECTION_FINDING_CLASS_UID);
    expect(denied!.statusName).toBe("Blocked");
    expect(NeuVectorNormalizer.isDetection(denied!)).toBe(true);

    const allowed: NormalizedSecurityEvent | null =
      NeuVectorNormalizer.normalize({
        cluster_name: "production-eks",
        name: "Admission.Control.Allowed",
        level: "Info",
        reported_at: "2025-01-17T15:19:10Z",
        user: "alice@example.com",
        image: "trusted/app:1.0",
      });

    expect(allowed!.classUid).toBe(NEUVECTOR_COMPLIANCE_FINDING_CLASS_UID);
    expect(allowed!.severityName).toBe(OcsfSeverity.Informational);
    expect(NeuVectorNormalizer.isDetection(allowed!)).toBe(false);
  });

  test("normalizes Syslog JSON Exposure.Report payloads as Informational Network Activity with bounded summaries", () => {
    const normalized: NormalizedSecurityEvent | null =
      NeuVectorNormalizer.normalize({
        notification: "exposure",
        name: "Exposure.Report",
        level: "Info",
        reported_timestamp: 1737127200,
        reported_at: "2025-01-17T15:20:00Z",
        cluster_name: "production-eks",
        entries: [
          {
            direction: "ingress",
            service: "gateway.prod",
            pod: "gateway-1",
            external_ip: "198.51.100.9",
            port: 443,
          },
          {
            direction: "egress",
            service: "payments.prod",
            pod: "payments-1",
            external_ip: "203.0.113.5",
            external_host: "api.stripe.com",
            port: 443,
          },
        ],
      });

    expect(normalized).not.toBeNull();
    expect(normalized!.classUid).toBe(NEUVECTOR_NETWORK_ACTIVITY_CLASS_UID);
    expect(normalized!.severityName).toBe(OcsfSeverity.Informational);
    expect(normalized!.attributes["neuvector.exposure.ingress_count"]).toBe(1);
    expect(normalized!.attributes["neuvector.exposure.egress_count"]).toBe(1);
    expect(normalized!.attributes["neuvector.exposure.services"]).toBe(
      "gateway.prod,payments.prod",
    );
    expect(normalized!.observables).toEqual(
      expect.arrayContaining([
        "production-eks",
        "198.51.100.9",
        "api.stripe.com",
      ]),
    );
    expect(NeuVectorNormalizer.isDetection(normalized!)).toBe(false);
  });

  test("does not false-positive on OCSF, CrowdSec or generic JSON payloads", () => {
    expect(
      isNeuVectorEvent({
        class_uid: 2004,
        severity_id: 4,
        reported_at: "2025-01-17T15:00:00Z",
      }),
    ).toBe(false);
    expect(
      isNeuVectorEvent({
        scenario: "crowdsecurity/ssh-bf",
        source: { scope: "Ip", value: "198.51.100.7" },
        reported_at: "2025-01-17T15:00:00Z",
      }),
    ).toBe(false);
    expect(isNeuVectorEvent({ message: "hello world" })).toBe(false);
    expect(SecurityEventNormalizer.parseFormat("neuvector")).toBe(
      SecurityEventFormat.NeuVector,
    );
    expect(SecurityEventNormalizer.parseFormat("neuvector-webhook")).toBe(
      SecurityEventFormat.NeuVector,
    );
  });

  test("produces distinct, deterministic eventUids for distinct events of the same kind", () => {
    const firstIncident: NormalizedSecurityEvent =
      NeuVectorNormalizer.normalize({
        cluster: "prod-1",
        name: "Container.Suspicious.Process",
        level: "Critical",
        reported_at: "2026-12-01T10:00:00Z",
        host_name: "worker-01",
        workload_name: "checkout-1",
        workload_domain: "payments",
        proc_name: "nc",
      })!;
    const secondIncident: NormalizedSecurityEvent =
      NeuVectorNormalizer.normalize({
        cluster: "prod-1",
        name: "Container.Quarantined",
        level: "Info",
        reported_at: "2026-12-01T10:01:00Z",
        host_name: "worker-01",
        workload_name: "checkout-1",
        workload_domain: "payments",
      })!;
    const redeliveredFirst: NormalizedSecurityEvent =
      NeuVectorNormalizer.normalize({
        cluster: "prod-1",
        name: "Container.Suspicious.Process",
        level: "Critical",
        reported_at: "2026-12-01T10:00:00Z",
        host_name: "worker-01",
        workload_name: "checkout-1",
        workload_domain: "payments",
        proc_name: "nc",
      })!;

    expect(firstIncident.eventUid).not.toBe(secondIncident.eventUid);
    expect(firstIncident.eventUid).toBe(redeliveredFirst.eventUid);
    expect(firstIncident.eventUid.startsWith("neuvector:incident:")).toBe(true);
  });
});
