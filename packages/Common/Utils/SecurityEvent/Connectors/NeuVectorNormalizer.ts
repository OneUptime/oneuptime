import { JSONObject, JSONValue } from "../../../Types/JSON";
import NormalizedSecurityEvent from "../../../Types/SecurityEvent/NormalizedSecurityEvent";
import { ocsfCategoryForClassUid } from "../../../Types/SecurityEvent/OcsfEventClass";
import OcsfSeverity, {
  OcsfSeverityId,
} from "../../../Types/SecurityEvent/OcsfSeverity";
import {
  NEUVECTOR_EVENT_KIND_ATTRIBUTE,
  NEUVECTOR_WORKLOAD_ENTITY_ATTRIBUTE,
} from "../../../Types/SecurityEvent/NeuVector/NeuVectorConnectionSettings";
import { writeOwnValue } from "../../LookupTable";
import {
  buildObservables,
  contentHashEventUid,
  flattenPayload,
  parseEventTime,
  readNumber,
  readString,
  readStringArray,
  readValue,
  sourceTimeOrNow,
} from "../NormalizerHelpers";

/*
 * NEUVECTOR (SUSE SECURITY) -> OCSF SECURITY EVENTS (#11811).
 *
 * Reads every JSON payload NeuVector v5.7.0 emits through its JSON webhook
 * (controller/common/output.go, WebhookTypeJSON) and its JSON syslog / stdout
 * log exporter (Syslogger.Send with SyslogInJSON):
 *
 *   - Threat (api.Threat): DPI/IDS/WAF/DLP attack -> Detection Finding (2004)
 *   - Violation (api.Violation): Zero-Trust network policy violation ->
 *     Detection Finding (2004)
 *   - Incident (api.Incident): runtime process, privilege escalation, file
 *     access, tunnel or package anomaly -> Detection Finding (2004);
 *     Container.Quarantined / Container.Unquarantined -> Informational
 *     containment lifecycle event (never opens a case, preventing loops)
 *   - Vulnerability scan report (api.Audit: Container/Host/Registry/Platform
 *     .Scan.Report) -> Vulnerability Finding (2002), with CVE counts and IDs
 *     so analysts can search CVEs and Entity Risk scores affected nodes
 *   - Compliance violation (api.Audit: Compliance.*.Violation, CIS benchmarks)
 *     -> Compliance Finding (2003)
 *   - Admission control (api.Audit: Admission.Control.*) -> Detection Finding
 *     (2004) when Denied/Violation, Compliance Finding (2003) Informational
 *     when Allowed
 *   - Exposure report (api.RESTExposureReportLog: Exposure.Report) -> Network
 *     Activity (4001), Informational, summarizing exposed ingress/egress routes
 *   - Operational events (api.Event: Container.Start, User.Login, ...) ->
 *     Authentication (3002), Application Lifecycle (6002) or Base Event (0),
 *     Informational
 *
 * Entity mapping ties every event back to OneUptime's Kubernetes and host
 * inventory: host_name populates principalHost/targetHost (matching Host and
 * k8s.node.name), cluster_name is kept in observables (matching
 * k8s.cluster.name), and container/pod workloads are stamped under
 * neuvector.workload.entity ("<namespace>/<workload_name>") so cases and
 * quarantine playbooks act on the specific compromised workload, never the
 * whole node.
 */

export const NEUVECTOR_VENDOR_NAME: string = "NeuVector";
export const NEUVECTOR_PRODUCT_NAME: string = "NeuVector";

export const NEUVECTOR_DETECTION_FINDING_CLASS_UID: number = 2004;
export const NEUVECTOR_VULNERABILITY_FINDING_CLASS_UID: number = 2002;
export const NEUVECTOR_COMPLIANCE_FINDING_CLASS_UID: number = 2003;
export const NEUVECTOR_AUTHENTICATION_CLASS_UID: number = 3002;
export const NEUVECTOR_NETWORK_ACTIVITY_CLASS_UID: number = 4001;
export const NEUVECTOR_APP_LIFECYCLE_CLASS_UID: number = 6002;
export const NEUVECTOR_BASE_EVENT_CLASS_UID: number = 0;

export enum NeuVectorEventKind {
  Threat = "threat",
  Violation = "violation",
  Incident = "incident",
  Containment = "containment",
  VulnerabilityReport = "vulnerability-report",
  Compliance = "compliance",
  AdmissionControl = "admission-control",
  ExposureReport = "exposure-report",
  Event = "event",
}

// Maximum CVE IDs stored per severity list in attributes / observables.
export const NEUVECTOR_MAX_CVES_IN_ATTRIBUTES: number = 50;
export const NEUVECTOR_MAX_CVES_IN_OBSERVABLES: number = 25;
// Maximum exposure summary items stored in attributes / observables.
export const NEUVECTOR_MAX_EXPOSURE_ITEMS: number = 30;

// Synthetic NeuVector endpoints that are not real container workloads.
const NEUVECTOR_SYNTHETIC_WORKLOADS: ReadonlySet<string> = new Set([
  "external",
  "nodes",
  "workload",
  "host",
  "unknown",
]);

const NEUVECTOR_CONTAINMENT_EVENT_NAMES: ReadonlySet<string> = new Set([
  "Container.Quarantined",
  "Container.Unquarantined",
]);

const NEUVECTOR_INCIDENT_NAMES: ReadonlySet<string> = new Set([
  "Host.Privilege.Escalation",
  "Container.Privilege.Escalation",
  "Host.Suspicious.Process",
  "Container.Suspicious.Process",
  "Host.FileAccess.Violation",
  "Container.FileAccess.Violation",
  "Host.Package.Updated",
  "Container.Package.Updated",
  "Host.Tunnel.Detected",
  "Container.Tunnel.Detected",
  "Process.Profile.Violation",
  "Host.Process.Violation",
  "Container.Quarantined",
  "Container.Unquarantined",
]);

const NEUVECTOR_VULNERABILITY_REPORT_NAMES: ReadonlySet<string> = new Set([
  "Container.Scan.Report",
  "Host.Scan.Report",
  "Registry.Scan.Report",
  "Platform.Scan.Report",
]);

const NEUVECTOR_COMPLIANCE_NAMES: ReadonlySet<string> = new Set([
  "Compliance.Container.Violation",
  "Compliance.ContainerFile.Violation",
  "Compliance.Host.Violation",
  "Compliance.Image.Violation",
  "Compliance.ContainerCustomCheck.Violation",
  "Compliance.HostCustomCheck.Violation",
  "Docker.CIS.Benchmark.Failed",
  "Kubenetes.CIS.Benchmark.Failed",
  "Kubernetes.CIS.Benchmark.Failed",
]);

const NEUVECTOR_ADMISSION_NAMES: ReadonlySet<string> = new Set([
  "Admission.Control.Allowed",
  "Admission.Control.Violation",
  "Admission.Control.Denied",
]);

const NEUVECTOR_SYSLOG_NOTIFICATIONS: ReadonlySet<string> = new Set([
  "threat",
  "violation",
  "incident",
  "audit",
  "event",
  "exposure",
]);

interface NeuVectorMitreMapping {
  tactics: Array<string>;
  techniques: Array<string>;
}

const NEUVECTOR_INCIDENT_MITRE: ReadonlyMap<string, NeuVectorMitreMapping> =
  new Map<string, NeuVectorMitreMapping>([
    [
      "Container.Privilege.Escalation",
      { tactics: ["TA0004"], techniques: ["T1611", "T1068"] },
    ],
    [
      "Host.Privilege.Escalation",
      { tactics: ["TA0004"], techniques: ["T1068"] },
    ],
    [
      "Container.Suspicious.Process",
      { tactics: ["TA0002"], techniques: ["T1059"] },
    ],
    ["Host.Suspicious.Process", { tactics: ["TA0002"], techniques: ["T1059"] }],
    [
      "Process.Profile.Violation",
      { tactics: ["TA0002"], techniques: ["T1059"] },
    ],
    ["Host.Process.Violation", { tactics: ["TA0002"], techniques: ["T1059"] }],
    [
      "Container.FileAccess.Violation",
      { tactics: ["TA0009"], techniques: ["T1005"] },
    ],
    [
      "Host.FileAccess.Violation",
      { tactics: ["TA0009"], techniques: ["T1005"] },
    ],
    [
      "Container.Tunnel.Detected",
      { tactics: ["TA0011"], techniques: ["T1572"] },
    ],
    ["Host.Tunnel.Detected", { tactics: ["TA0011"], techniques: ["T1572"] }],
    [
      "Container.Package.Updated",
      { tactics: ["TA0003"], techniques: ["T1072"] },
    ],
    ["Host.Package.Updated", { tactics: ["TA0003"], techniques: ["T1072"] }],
  ]);

interface NeuVectorWorkloadInfo {
  id: string;
  name: string;
  domain: string;
  image: string;
  service: string;
  entity: string;
}

function isObject(value: JSONValue | undefined): value is JSONObject {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function isSyntheticWorkload(value: string): boolean {
  const lower: string = value.trim().toLowerCase();

  return !lower || NEUVECTOR_SYNTHETIC_WORKLOADS.has(lower);
}

/*
 * Format a NeuVector container/pod workload into a clean, human-readable
 * Container entity value: "<namespace>/<workload_name>" in Kubernetes,
 * "<workload_name>" on standalone Docker, or the workload ID when no name is
 * present. Synthetic endpoints like "external" or "nodes" return "".
 */
export function formatNeuVectorWorkloadEntity(data: {
  domain?: string | undefined;
  name?: string | undefined;
  id?: string | undefined;
}): string {
  const domain: string = (data.domain || "").trim();
  const name: string = (data.name || "").trim();
  const id: string = (data.id || "").trim();

  if (isSyntheticWorkload(name) && isSyntheticWorkload(id)) {
    return "";
  }

  const cleanName: string = isSyntheticWorkload(name) ? "" : name;
  const cleanId: string = isSyntheticWorkload(id) ? "" : id;

  if (cleanName) {
    if (
      domain &&
      !cleanName.toLowerCase().startsWith(`${domain.toLowerCase()}/`)
    ) {
      return `${domain}/${cleanName}`;
    }

    return cleanName;
  }

  return cleanId;
}

function readWorkloadInfo(data: {
  payload: JSONObject;
  idKey: string;
  nameKey: string;
  domainKey: string;
  imageKey: string;
  serviceKey: string;
}): NeuVectorWorkloadInfo {
  const id: string = readString(data.payload, data.idKey).trim();
  const name: string = readString(data.payload, data.nameKey).trim();
  const domain: string = readString(data.payload, data.domainKey).trim();
  const image: string = readString(data.payload, data.imageKey).trim();
  const service: string = readString(data.payload, data.serviceKey).trim();

  return {
    id: isSyntheticWorkload(id) ? "" : id,
    name: isSyntheticWorkload(name) ? "" : name,
    domain,
    image,
    service,
    entity: formatNeuVectorWorkloadEntity({ domain, name, id }),
  };
}

function mapNeuVectorSeverityText(value: string): OcsfSeverity | null {
  const lower: string = value.trim().toLowerCase();

  switch (lower) {
    case "critical":
    case "emergency":
    case "alert":
      return OcsfSeverity.Critical;
    case "high":
    case "error":
    case "err":
      return OcsfSeverity.High;
    case "medium":
    case "warning":
    case "warn":
      return OcsfSeverity.Medium;
    case "low":
    case "notice":
      return OcsfSeverity.Low;
    case "info":
    case "informational":
    case "debug":
      return OcsfSeverity.Informational;
    default:
      return null;
  }
}

function mapNeuVectorActionToStatus(action: string): string {
  const lower: string = action.trim().toLowerCase();

  switch (lower) {
    case "deny":
    case "denied":
    case "block":
    case "blocked":
    case "reset":
    case "drop":
      return "Blocked";
    case "allow":
    case "allowed":
      return "Allowed";
    case "alert":
    case "violate":
    case "monitor":
      return "Alerted";
    default:
      return action.trim();
  }
}

const THREAT_EXPLOIT_PATTERN: RegExp =
  /sql|xss|rce|remote\.code|struts|log4j|shellshock|injection|deserial|cve-/;
const THREAT_DOS_PATTERN: RegExp = /ddos|dos|flood|slowloris|syn\.flood/;
const THREAT_TUNNEL_PATTERN: RegExp =
  /dns\.tunnel|tunnel|c2|beacon|botnet|backdoor/;
const THREAT_RECON_PATTERN: RegExp = /scan|sweep|recon|probe|enumerat/;
const THREAT_BRUTE_PATTERN: RegExp = /brute|ssh\.|rdp\.|password|credential/;
const THREAT_EXFIL_PATTERN: RegExp = /dlp|exfil|credit\.card|ssn|secret/;
const THREAT_EXEC_PATTERN: RegExp =
  /reverse\.shell|webshell|exec|bash|sh\.|command/;

function inferThreatMitre(name: string, sensor: string): NeuVectorMitreMapping {
  const combined: string = `${name} ${sensor}`.toLowerCase();

  if (THREAT_EXPLOIT_PATTERN.test(combined)) {
    return { tactics: ["TA0001"], techniques: ["T1190"] };
  }

  if (THREAT_DOS_PATTERN.test(combined)) {
    return { tactics: ["TA0040"], techniques: ["T1498"] };
  }

  if (THREAT_TUNNEL_PATTERN.test(combined)) {
    return { tactics: ["TA0011"], techniques: ["T1572"] };
  }

  if (THREAT_RECON_PATTERN.test(combined)) {
    return { tactics: ["TA0007"], techniques: ["T1046"] };
  }

  if (THREAT_BRUTE_PATTERN.test(combined)) {
    return { tactics: ["TA0006"], techniques: ["T1110"] };
  }

  if (THREAT_EXFIL_PATTERN.test(combined)) {
    return { tactics: ["TA0010"], techniques: ["T1041"] };
  }

  if (THREAT_EXEC_PATTERN.test(combined)) {
    return { tactics: ["TA0002"], techniques: ["T1059"] };
  }

  return { tactics: [], techniques: [] };
}

// When NeuVector reported it, or when OneUptime read it if it does not say (sourceTimeOrNow).
function readEventTime(
  payload: JSONObject,
): Pick<NormalizedSecurityEvent, "time" | "storedTimeRange"> {
  return sourceTimeOrNow(
    parseEventTime(readValue(payload, "reported_at")) ||
      parseEventTime(readValue(payload, "reported_timestamp")),
  );
}

function readClusterName(payload: JSONObject): string {
  return (
    readString(payload, "cluster_name").trim() ||
    readString(payload, "cluster").trim()
  );
}

function neuVectorEventUid(prefix: string, seed: string): string {
  const hash: string = contentHashEventUid({
    prefix,
    seed,
  }).replace(/^sha256:/, "");

  return `${prefix}:${hash}`;
}

function writeWorkloadAttributes(
  attributes: JSONObject,
  prefix: string,
  workload: NeuVectorWorkloadInfo,
): void {
  if (workload.entity) {
    writeOwnValue(
      attributes,
      prefix === "neuvector.workload"
        ? NEUVECTOR_WORKLOAD_ENTITY_ATTRIBUTE
        : `${prefix}.entity`,
      workload.entity,
    );
  }
  if (workload.id) {
    writeOwnValue(attributes, `${prefix}.id`, workload.id);
  }
  if (workload.name) {
    writeOwnValue(attributes, `${prefix}.name`, workload.name);
  }
  if (workload.domain) {
    writeOwnValue(attributes, `${prefix}.domain`, workload.domain);
  }
  if (workload.image) {
    writeOwnValue(attributes, `${prefix}.image`, workload.image);
  }
  if (workload.service) {
    writeOwnValue(attributes, `${prefix}.service`, workload.service);
  }
}

/*
 * Whether a JSON payload is a NeuVector webhook or syslog JSON event.
 * Matches NeuVector's LogCommon fields plus a NeuVector-distinctive structure
 * while avoiding false positives on OCSF, UDM, CrowdSec or arbitrary JSON.
 */
export function isNeuVectorEvent(payload: JSONObject): boolean {
  if (!isObject(payload)) {
    return false;
  }

  // OCSF and CrowdSec have their own unambiguous dialects.
  if (
    typeof payload["class_uid"] === "number" ||
    (typeof payload["scenario"] === "string" && isObject(payload["source"]))
  ) {
    return false;
  }

  const hasReportedTime: boolean =
    typeof payload["reported_at"] === "string" ||
    typeof payload["reported_timestamp"] === "number";

  if (!hasReportedTime) {
    return false;
  }

  const notification: string = readString(payload, "notification")
    .trim()
    .toLowerCase();

  if (notification && NEUVECTOR_SYSLOG_NOTIFICATIONS.has(notification)) {
    return true;
  }

  if (
    typeof payload["enforcer_id"] === "string" ||
    typeof payload["enforcer_name"] === "string"
  ) {
    return true;
  }

  if (
    typeof payload["threat_id"] === "number" &&
    (typeof payload["client_ip"] === "string" ||
      typeof payload["server_ip"] === "string" ||
      typeof payload["client_workload_id"] === "string" ||
      typeof payload["server_workload_id"] === "string")
  ) {
    return true;
  }

  if (
    typeof payload["policy_action"] === "string" &&
    (typeof payload["client_id"] === "string" ||
      typeof payload["server_id"] === "string" ||
      typeof payload["client_name"] === "string" ||
      typeof payload["server_name"] === "string")
  ) {
    return true;
  }

  const name: string = readString(payload, "name").trim();

  if (
    name &&
    (NEUVECTOR_INCIDENT_NAMES.has(name) ||
      NEUVECTOR_VULNERABILITY_REPORT_NAMES.has(name) ||
      NEUVECTOR_COMPLIANCE_NAMES.has(name) ||
      NEUVECTOR_ADMISSION_NAMES.has(name) ||
      (name === "Exposure.Report" && Array.isArray(payload["entries"])))
  ) {
    return true;
  }

  if (
    typeof payload["workload_id"] === "string" &&
    (typeof payload["workload_domain"] === "string" ||
      typeof payload["workload_image"] === "string" ||
      typeof payload["workload_service"] === "string" ||
      typeof payload["response_rule_id"] === "number" ||
      typeof payload["cluster_name"] === "string" ||
      typeof payload["cluster"] === "string")
  ) {
    return true;
  }

  if (
    typeof payload["critical_vul_cnt"] === "number" &&
    typeof payload["high_vul_cnt"] === "number" &&
    (typeof payload["cvedb_version"] === "string" ||
      typeof payload["cluster_name"] === "string" ||
      typeof payload["cluster"] === "string")
  ) {
    return true;
  }

  return false;
}

export function classifyNeuVectorEvent(
  payload: JSONObject,
): NeuVectorEventKind {
  const name: string = readString(payload, "name").trim();
  const notification: string = readString(payload, "notification")
    .trim()
    .toLowerCase();

  if (
    name === "Exposure.Report" ||
    (notification === "exposure" && Array.isArray(payload["entries"]))
  ) {
    return NeuVectorEventKind.ExposureReport;
  }

  if (NEUVECTOR_CONTAINMENT_EVENT_NAMES.has(name)) {
    return NeuVectorEventKind.Containment;
  }

  if (
    NEUVECTOR_VULNERABILITY_REPORT_NAMES.has(name) ||
    typeof payload["critical_vul_cnt"] === "number" ||
    typeof payload["high_vul_cnt"] === "number" ||
    Array.isArray(payload["critical_vuls"]) ||
    Array.isArray(payload["high_vuls"])
  ) {
    return NeuVectorEventKind.VulnerabilityReport;
  }

  if (NEUVECTOR_ADMISSION_NAMES.has(name)) {
    return NeuVectorEventKind.AdmissionControl;
  }

  if (NEUVECTOR_COMPLIANCE_NAMES.has(name)) {
    return NeuVectorEventKind.Compliance;
  }

  const threatId: number | null = readNumber(payload, "threat_id");

  if (
    notification === "threat" ||
    (threatId !== null && threatId > 0) ||
    (typeof payload["sensor"] === "string" &&
      typeof payload["severity"] === "string" &&
      (typeof payload["client_ip"] === "string" ||
        typeof payload["server_ip"] === "string"))
  ) {
    return NeuVectorEventKind.Threat;
  }

  if (
    notification === "violation" ||
    (typeof payload["policy_action"] === "string" &&
      (typeof payload["client_id"] === "string" ||
        typeof payload["server_id"] === "string" ||
        typeof payload["client_name"] === "string" ||
        typeof payload["server_name"] === "string"))
  ) {
    return NeuVectorEventKind.Violation;
  }

  if (
    notification === "incident" ||
    NEUVECTOR_INCIDENT_NAMES.has(name) ||
    Boolean(
      readString(payload, "proc_name") ||
        readString(payload, "proc_path") ||
        readString(payload, "file_path"),
    )
  ) {
    return NeuVectorEventKind.Incident;
  }

  return NeuVectorEventKind.Event;
}

export default class NeuVectorNormalizer {
  public static isNeuVectorEvent(payload: JSONObject): boolean {
    return isNeuVectorEvent(payload);
  }

  /*
   * Whether a normalized NeuVector event is an active runtime detection that
   * should open a Security Case at the connection's Open Cases From setting.
   * Vulnerability reports (2002) and compliance findings (2003) contribute to
   * Entity Risk without flooding individual cases; quarantine lifecycle events
   * (Container.Quarantined / Container.Unquarantined), Allowed admission
   * audits, exposure reports and operational events never open cases.
   */
  public static isDetection(event: NormalizedSecurityEvent): boolean {
    const kind: string = String(
      event.attributes[NEUVECTOR_EVENT_KIND_ATTRIBUTE] || "",
    );

    if (
      kind === NeuVectorEventKind.Containment ||
      kind === NeuVectorEventKind.VulnerabilityReport ||
      kind === NeuVectorEventKind.Compliance ||
      kind === NeuVectorEventKind.ExposureReport ||
      kind === NeuVectorEventKind.Event
    ) {
      return false;
    }

    if (kind === NeuVectorEventKind.AdmissionControl) {
      return (
        event.classUid === NEUVECTOR_DETECTION_FINDING_CLASS_UID &&
        event.severityName !== OcsfSeverity.Informational
      );
    }

    return (
      event.classUid === NEUVECTOR_DETECTION_FINDING_CLASS_UID &&
      event.severityName !== OcsfSeverity.Informational
    );
  }

  public static normalize(payload: JSONObject): NormalizedSecurityEvent | null {
    if (!isNeuVectorEvent(payload)) {
      return null;
    }

    const kind: NeuVectorEventKind = classifyNeuVectorEvent(payload);

    switch (kind) {
      case NeuVectorEventKind.Threat:
        return this.normalizeThreat(payload);
      case NeuVectorEventKind.Violation:
        return this.normalizeViolation(payload);
      case NeuVectorEventKind.Incident:
      case NeuVectorEventKind.Containment:
        return this.normalizeIncident(payload, kind);
      case NeuVectorEventKind.VulnerabilityReport:
        return this.normalizeVulnerabilityReport(payload);
      case NeuVectorEventKind.Compliance:
        return this.normalizeCompliance(payload);
      case NeuVectorEventKind.AdmissionControl:
        return this.normalizeAdmissionControl(payload);
      case NeuVectorEventKind.ExposureReport:
        return this.normalizeExposureReport(payload);
      default:
        return this.normalizeOperationalEvent(payload);
    }
  }

  private static baseAttributes(
    payload: JSONObject,
    kind: NeuVectorEventKind,
    cluster: string,
    hostName: string,
  ): JSONObject {
    const attributes: JSONObject = flattenPayload(payload);

    writeOwnValue(attributes, NEUVECTOR_EVENT_KIND_ATTRIBUTE, kind);

    if (cluster) {
      writeOwnValue(attributes, "neuvector.cluster", cluster);
      writeOwnValue(attributes, "k8s.cluster.name", cluster);
    }

    if (hostName) {
      writeOwnValue(attributes, "neuvector.host.name", hostName);
      writeOwnValue(attributes, "k8s.node.name", hostName);
    }

    const hostId: string = readString(payload, "host_id").trim();

    if (hostId) {
      writeOwnValue(attributes, "neuvector.host.id", hostId);
    }

    const enforcerName: string = readString(payload, "enforcer_name").trim();

    if (enforcerName) {
      writeOwnValue(attributes, "neuvector.enforcer.name", enforcerName);
    }

    const group: string = readString(payload, "group").trim();

    if (group) {
      writeOwnValue(attributes, "neuvector.group", group);
    }

    return attributes;
  }

  private static normalizeThreat(payload: JSONObject): NormalizedSecurityEvent {
    const stamped: Pick<NormalizedSecurityEvent, "time" | "storedTimeRange"> =
      readEventTime(payload);
    const time: Date = stamped.time;
    const cluster: string = readClusterName(payload);
    const hostName: string = readString(payload, "host_name").trim();
    const name: string = readString(payload, "name").trim() || "Threat";
    const sensor: string = readString(payload, "sensor").trim();
    const action: string = readString(payload, "action").trim();
    const targetSide: string = readString(payload, "target")
      .trim()
      .toLowerCase();
    const message: string = readString(payload, "message").trim();
    const application: string = readString(payload, "application").trim();

    const clientWl: NeuVectorWorkloadInfo = readWorkloadInfo({
      payload,
      idKey: "client_workload_id",
      nameKey: "client_workload_name",
      domainKey: "client_workload_domain",
      imageKey: "client_workload_image",
      serviceKey: "client_workload_service",
    });
    const serverWl: NeuVectorWorkloadInfo = readWorkloadInfo({
      payload,
      idKey: "server_workload_id",
      nameKey: "server_workload_name",
      domainKey: "server_workload_domain",
      imageKey: "server_workload_image",
      serviceKey: "server_workload_service",
    });

    const clientIp: string = readString(payload, "client_ip").trim();
    const serverIp: string = readString(payload, "server_ip").trim();
    const clientPort: number = readNumber(payload, "client_port") || 0;
    const serverPort: number =
      readNumber(payload, "server_port") ||
      readNumber(payload, "server_conn_port") ||
      0;

    // The compromised/enforced cluster workload targeted by or launching the threat.
    const primaryWl: NeuVectorWorkloadInfo =
      targetSide === "client"
        ? clientWl.entity
          ? clientWl
          : serverWl
        : serverWl.entity
          ? serverWl
          : clientWl;

    const principalIp: string = targetSide === "client" ? serverIp : clientIp;
    const targetIp: string = targetSide === "client" ? clientIp : serverIp;
    const targetPort: number =
      targetSide === "client" ? clientPort : serverPort;

    const severity: OcsfSeverity =
      mapNeuVectorSeverityText(readString(payload, "severity")) ||
      mapNeuVectorSeverityText(readString(payload, "level")) ||
      OcsfSeverity.High;

    const statusName: string = mapNeuVectorActionToStatus(action);
    const mitre: NeuVectorMitreMapping = inferThreatMitre(name, sensor);
    const category: { categoryUid: number; categoryName: string } =
      ocsfCategoryForClassUid(NEUVECTOR_DETECTION_FINDING_CLASS_UID);

    const attributes: JSONObject = this.baseAttributes(
      payload,
      NeuVectorEventKind.Threat,
      cluster,
      hostName,
    );

    if (primaryWl.entity) {
      writeWorkloadAttributes(attributes, "neuvector.workload", primaryWl);
    }
    if (clientWl.entity) {
      writeWorkloadAttributes(attributes, "neuvector.client", clientWl);
    }
    if (serverWl.entity) {
      writeWorkloadAttributes(attributes, "neuvector.server", serverWl);
    }
    if (sensor) {
      writeOwnValue(attributes, "neuvector.sensor", sensor);
    }
    if (application) {
      writeOwnValue(attributes, "neuvector.application", application);
    }

    const threatId: number | null = readNumber(payload, "threat_id");
    const rawId: string = readString(payload, "id").trim();
    const eventUid: string = rawId
      ? `neuvector:threat:${rawId}`
      : neuVectorEventUid(
          "neuvector:threat",
          `${cluster}|${hostName}|${name}|${clientIp}|${serverIp}|${time.toISOString()}`,
        );

    const summary: string =
      message ||
      (primaryWl.entity
        ? `NeuVector threat ${name} on ${primaryWl.entity}`
        : `NeuVector threat ${name}`);

    return {
      ...stamped,
      eventUid,
      categoryUid: category.categoryUid,
      categoryName: category.categoryName,
      classUid: NEUVECTOR_DETECTION_FINDING_CLASS_UID,
      className: "Detection Finding",
      activityName: name,
      severityId: OcsfSeverityId[severity],
      severityName: severity,
      statusName,
      message: summary,
      vendorName: NEUVECTOR_VENDOR_NAME,
      productName: NEUVECTOR_PRODUCT_NAME,
      ruleId: threatId !== null ? String(threatId) : name,
      ruleName: name,
      mitreTactics: mitre.tactics,
      mitreTechniques: mitre.techniques,
      principalUser: "",
      principalHost: hostName,
      principalIp,
      principalProcess: "",
      processName: "",
      processPath: "",
      processCommandLine: "",
      parentProcessName: "",
      parentProcessPath: "",
      parentProcessCommandLine: "",
      targetUser: "",
      targetHost: hostName,
      targetIp,
      targetPort,
      targetResource: primaryWl.entity || serverWl.entity || clientWl.entity,
      observables: buildObservables([
        hostName,
        cluster,
        primaryWl.entity,
        primaryWl.id,
        clientWl.entity,
        serverWl.entity,
        principalIp,
        targetIp,
      ]),
      attributes,
    };
  }

  private static normalizeViolation(
    payload: JSONObject,
  ): NormalizedSecurityEvent {
    const stamped: Pick<NormalizedSecurityEvent, "time" | "storedTimeRange"> =
      readEventTime(payload);
    const time: Date = stamped.time;
    const cluster: string = readClusterName(payload);
    const hostName: string = readString(payload, "host_name").trim();
    const policyAction: string = readString(payload, "policy_action").trim();
    const policyId: number | null = readNumber(payload, "policy_id");
    const fqdn: string = readString(payload, "fqdn").trim();
    const applications: Array<string> = readStringArray(
      payload,
      "applications",
    );

    const clientWl: NeuVectorWorkloadInfo = readWorkloadInfo({
      payload,
      idKey: "client_id",
      nameKey: "client_name",
      domainKey: "client_domain",
      imageKey: "client_image",
      serviceKey: "client_service",
    });
    const serverWl: NeuVectorWorkloadInfo = readWorkloadInfo({
      payload,
      idKey: "server_id",
      nameKey: "server_name",
      domainKey: "server_domain",
      imageKey: "server_image",
      serviceKey: "server_service",
    });

    const clientIp: string = readString(payload, "client_ip").trim();
    const serverIp: string = readString(payload, "server_ip").trim();
    const serverPort: number = readNumber(payload, "server_port") || 0;

    // Attribute the violation to the internal cluster workload initiating or receiving it.
    const primaryWl: NeuVectorWorkloadInfo = clientWl.entity
      ? clientWl
      : serverWl;

    const statusName: string = mapNeuVectorActionToStatus(policyAction);
    const isDenied: boolean = statusName === "Blocked";
    const severity: OcsfSeverity =
      mapNeuVectorSeverityText(readString(payload, "level")) ||
      OcsfSeverity.Medium;
    const ruleName: string = isDenied
      ? "Network Policy Violation (Denied)"
      : "Network Policy Violation";
    const category: { categoryUid: number; categoryName: string } =
      ocsfCategoryForClassUid(NEUVECTOR_DETECTION_FINDING_CLASS_UID);

    const attributes: JSONObject = this.baseAttributes(
      payload,
      NeuVectorEventKind.Violation,
      cluster,
      hostName,
    );

    if (primaryWl.entity) {
      writeWorkloadAttributes(attributes, "neuvector.workload", primaryWl);
    }
    if (clientWl.entity) {
      writeWorkloadAttributes(attributes, "neuvector.client", clientWl);
    }
    if (serverWl.entity) {
      writeWorkloadAttributes(attributes, "neuvector.server", serverWl);
    }
    if (fqdn) {
      writeOwnValue(attributes, "neuvector.fqdn", fqdn);
    }
    if (applications.length > 0) {
      writeOwnValue(
        attributes,
        "neuvector.applications",
        applications.join(","),
      );
    }

    const fromLabel: string =
      clientWl.entity ||
      readString(payload, "client_name").trim() ||
      clientIp ||
      "unknown";
    const toLabel: string =
      serverWl.entity ||
      fqdn ||
      readString(payload, "server_name").trim() ||
      serverIp ||
      "unknown";
    const portSuffix: string = serverPort > 0 ? `:${serverPort}` : "";
    const message: string = `${ruleName}: ${fromLabel} -> ${toLabel}${portSuffix}`;

    const rawId: string = readString(payload, "id").trim();
    const eventUid: string = rawId
      ? `neuvector:violation:${rawId}`
      : neuVectorEventUid(
          "neuvector:violation",
          `${cluster}|${hostName}|${fromLabel}|${toLabel}|${serverPort}|${time.toISOString()}`,
        );

    const isExternalTraffic: boolean =
      Boolean(fqdn) || !clientWl.entity || !serverWl.entity;
    const mitreTactics: Array<string> = isExternalTraffic
      ? ["TA0011"]
      : ["TA0008"];

    return {
      ...stamped,
      eventUid,
      categoryUid: category.categoryUid,
      categoryName: category.categoryName,
      classUid: NEUVECTOR_DETECTION_FINDING_CLASS_UID,
      className: "Detection Finding",
      activityName: ruleName,
      severityId: OcsfSeverityId[severity],
      severityName: severity,
      statusName,
      message,
      vendorName: NEUVECTOR_VENDOR_NAME,
      productName: NEUVECTOR_PRODUCT_NAME,
      ruleId:
        policyId !== null && policyId > 0
          ? `policy:${policyId}`
          : "network-policy-violation",
      ruleName,
      mitreTactics,
      mitreTechniques: [],
      principalUser: "",
      principalHost: hostName,
      principalIp: clientIp,
      principalProcess: "",
      processName: "",
      processPath: "",
      processCommandLine: "",
      parentProcessName: "",
      parentProcessPath: "",
      parentProcessCommandLine: "",
      targetUser: "",
      targetHost: hostName,
      targetIp: serverIp,
      targetPort: serverPort,
      targetResource: primaryWl.entity || toLabel,
      observables: buildObservables([
        hostName,
        cluster,
        primaryWl.entity,
        primaryWl.id,
        clientWl.entity,
        serverWl.entity,
        clientIp,
        serverIp,
        fqdn,
      ]),
      attributes,
    };
  }

  private static normalizeIncident(
    payload: JSONObject,
    kind: NeuVectorEventKind.Incident | NeuVectorEventKind.Containment,
  ): NormalizedSecurityEvent {
    const stamped: Pick<NormalizedSecurityEvent, "time" | "storedTimeRange"> =
      readEventTime(payload);
    const time: Date = stamped.time;
    const cluster: string = readClusterName(payload);
    const hostName: string = readString(payload, "host_name").trim();
    const name: string =
      readString(payload, "name").trim() || "Runtime Incident";
    const action: string = readString(payload, "action").trim();
    const message: string = readString(payload, "message").trim();
    const ruleId: string = readString(payload, "rule_id").trim();

    const workload: NeuVectorWorkloadInfo = readWorkloadInfo({
      payload,
      idKey: "workload_id",
      nameKey: "workload_name",
      domainKey: "workload_domain",
      imageKey: "workload_image",
      serviceKey: "workload_service",
    });

    const procName: string = readString(payload, "proc_name").trim();
    const procPath: string = readString(payload, "proc_path").trim();
    const procCmd: string = readString(payload, "proc_cmd").trim();
    const procParentName: string = readString(
      payload,
      "proc_parent_name",
    ).trim();
    const procParentPath: string = readString(
      payload,
      "proc_parent_path",
    ).trim();
    const procUser: string =
      readString(payload, "proc_effective_user").trim() ||
      readString(payload, "proc_real_user").trim();
    const filePath: string = readString(payload, "file_path").trim();
    const clientIp: string = readString(payload, "client_ip").trim();
    const serverIp: string = readString(payload, "server_ip").trim();
    const serverPort: number =
      readNumber(payload, "server_port") ||
      readNumber(payload, "server_conn_port") ||
      0;

    let severity: OcsfSeverity;

    if (kind === NeuVectorEventKind.Containment) {
      severity = OcsfSeverity.Informational;
    } else {
      const fromLevel: OcsfSeverity | null = mapNeuVectorSeverityText(
        readString(payload, "level"),
      );

      if (name.includes("Privilege.Escalation")) {
        severity =
          fromLevel === OcsfSeverity.Critical
            ? OcsfSeverity.Critical
            : OcsfSeverity.High;
      } else if (
        name.includes("Suspicious.Process") ||
        name.includes("Tunnel.Detected")
      ) {
        severity =
          fromLevel === OcsfSeverity.Critical
            ? OcsfSeverity.Critical
            : OcsfSeverity.High;
      } else {
        severity = fromLevel || OcsfSeverity.Medium;
      }
    }

    const mitre: NeuVectorMitreMapping =
      kind === NeuVectorEventKind.Containment
        ? { tactics: [], techniques: [] }
        : NEUVECTOR_INCIDENT_MITRE.get(name) || {
            tactics: [],
            techniques: [],
          };

    const category: { categoryUid: number; categoryName: string } =
      ocsfCategoryForClassUid(NEUVECTOR_DETECTION_FINDING_CLASS_UID);

    const attributes: JSONObject = this.baseAttributes(
      payload,
      kind,
      cluster,
      hostName,
    );

    if (workload.entity) {
      writeWorkloadAttributes(attributes, "neuvector.workload", workload);
    }
    if (filePath) {
      writeOwnValue(attributes, "neuvector.file_path", filePath);
    }

    const rawId: string = readString(payload, "id").trim();
    const eventUid: string = rawId
      ? `neuvector:incident:${rawId}`
      : neuVectorEventUid(
          "neuvector:incident",
          `${cluster}|${hostName}|${workload.entity}|${name}|${procPath}|${filePath}|${time.toISOString()}`,
        );

    const summary: string =
      message ||
      (workload.entity
        ? `${name} on ${workload.entity}`
        : hostName
          ? `${name} on ${hostName}`
          : name);

    return {
      ...stamped,
      eventUid,
      categoryUid: category.categoryUid,
      categoryName: category.categoryName,
      classUid: NEUVECTOR_DETECTION_FINDING_CLASS_UID,
      className: "Detection Finding",
      activityName: name,
      severityId: OcsfSeverityId[severity],
      severityName: severity,
      statusName: mapNeuVectorActionToStatus(action),
      message: summary,
      vendorName: NEUVECTOR_VENDOR_NAME,
      productName: NEUVECTOR_PRODUCT_NAME,
      ruleId: ruleId || name,
      ruleName: name,
      mitreTactics: mitre.tactics,
      mitreTechniques: mitre.techniques,
      principalUser: procUser,
      principalHost: hostName,
      principalIp: clientIp,
      principalProcess: procName || procPath,
      processName: procName,
      processPath: procPath,
      processCommandLine: procCmd,
      parentProcessName: procParentName,
      parentProcessPath: procParentPath,
      parentProcessCommandLine: "",
      targetUser: "",
      targetHost: hostName,
      targetIp: serverIp,
      targetPort: serverPort,
      targetResource: workload.entity || filePath || hostName,
      observables: buildObservables([
        procUser,
        hostName,
        cluster,
        workload.entity,
        workload.id,
        clientIp,
        serverIp,
      ]),
      attributes,
    };
  }

  private static normalizeVulnerabilityReport(
    payload: JSONObject,
  ): NormalizedSecurityEvent {
    const stamped: Pick<NormalizedSecurityEvent, "time" | "storedTimeRange"> =
      readEventTime(payload);
    const time: Date = stamped.time;
    const cluster: string = readClusterName(payload);
    const hostName: string = readString(payload, "host_name").trim();
    const name: string =
      readString(payload, "name").trim() || "Container.Scan.Report";
    const workload: NeuVectorWorkloadInfo = readWorkloadInfo({
      payload,
      idKey: "workload_id",
      nameKey: "workload_name",
      domainKey: "workload_domain",
      imageKey: "workload_image",
      serviceKey: "workload_service",
    });

    const image: string =
      workload.image ||
      readString(payload, "image").trim() ||
      [
        readString(payload, "repository").trim(),
        readString(payload, "tag").trim(),
      ]
        .filter(Boolean)
        .join(":");
    const baseOs: string = readString(payload, "base_os").trim();
    const cveDbVersion: string = readString(payload, "cvedb_version").trim();

    const criticalVuls: Array<string> = readStringArray(
      payload,
      "critical_vuls",
    );
    const highVuls: Array<string> = readStringArray(payload, "high_vuls");
    const mediumVuls: Array<string> = readStringArray(payload, "medium_vuls");

    const criticalCount: number = Math.max(
      readNumber(payload, "critical_vul_cnt") || 0,
      criticalVuls.length,
    );
    const highCount: number = Math.max(
      readNumber(payload, "high_vul_cnt") || 0,
      highVuls.length,
    );
    const mediumCount: number = Math.max(
      readNumber(payload, "medium_vul_cnt") || 0,
      mediumVuls.length,
    );

    let severity: OcsfSeverity;

    if (criticalCount > 0) {
      severity = OcsfSeverity.Critical;
    } else if (highCount > 0) {
      severity = OcsfSeverity.High;
    } else if (mediumCount > 0) {
      severity = OcsfSeverity.Medium;
    } else {
      severity = OcsfSeverity.Informational;
    }

    const category: { categoryUid: number; categoryName: string } =
      ocsfCategoryForClassUid(NEUVECTOR_VULNERABILITY_FINDING_CLASS_UID);

    const attributes: JSONObject = this.baseAttributes(
      payload,
      NeuVectorEventKind.VulnerabilityReport,
      cluster,
      hostName,
    );

    if (workload.entity) {
      writeWorkloadAttributes(attributes, "neuvector.workload", workload);
    }
    if (image) {
      writeOwnValue(attributes, "neuvector.image", image);
    }
    if (baseOs) {
      writeOwnValue(attributes, "neuvector.base_os", baseOs);
    }
    if (cveDbVersion) {
      writeOwnValue(attributes, "neuvector.cve.db_version", cveDbVersion);
    }

    writeOwnValue(attributes, "neuvector.cve.critical_count", criticalCount);
    writeOwnValue(attributes, "neuvector.cve.high_count", highCount);
    writeOwnValue(attributes, "neuvector.cve.medium_count", mediumCount);

    if (criticalVuls.length > 0) {
      writeOwnValue(
        attributes,
        "neuvector.cve.critical",
        criticalVuls.slice(0, NEUVECTOR_MAX_CVES_IN_ATTRIBUTES).join(","),
      );
    }
    if (highVuls.length > 0) {
      writeOwnValue(
        attributes,
        "neuvector.cve.high",
        highVuls.slice(0, NEUVECTOR_MAX_CVES_IN_ATTRIBUTES).join(","),
      );
    }
    if (mediumVuls.length > 0) {
      writeOwnValue(
        attributes,
        "neuvector.cve.medium",
        mediumVuls.slice(0, NEUVECTOR_MAX_CVES_IN_ATTRIBUTES).join(","),
      );
    }

    const targetLabel: string =
      workload.entity ||
      image ||
      hostName ||
      readString(payload, "platform").trim() ||
      cluster;
    const rawMessage: string = readString(payload, "message").trim();
    const message: string =
      rawMessage ||
      `${name}${targetLabel ? ` for ${targetLabel}` : ""}: ${criticalCount} critical, ${highCount} high, ${mediumCount} medium CVEs`;

    const eventUid: string = neuVectorEventUid(
      "neuvector:vuln",
      `${name}|${cluster}|${hostName}|${workload.id || workload.entity || image}|${time.toISOString()}|${criticalCount}|${highCount}|${mediumCount}`,
    );

    const topCves: Array<string> = [...criticalVuls, ...highVuls].slice(
      0,
      NEUVECTOR_MAX_CVES_IN_OBSERVABLES,
    );

    return {
      ...stamped,
      eventUid,
      categoryUid: category.categoryUid,
      categoryName: category.categoryName,
      classUid: NEUVECTOR_VULNERABILITY_FINDING_CLASS_UID,
      className: "Vulnerability Finding",
      activityName: name,
      severityId: OcsfSeverityId[severity],
      severityName: severity,
      statusName:
        criticalCount + highCount + mediumCount > 0 ? "Found" : "Clean",
      message,
      vendorName: NEUVECTOR_VENDOR_NAME,
      productName: NEUVECTOR_PRODUCT_NAME,
      ruleId: name,
      ruleName: name,
      mitreTactics: [],
      mitreTechniques: [],
      principalUser: "",
      principalHost: hostName,
      principalIp: "",
      principalProcess: "",
      processName: "",
      processPath: "",
      processCommandLine: "",
      parentProcessName: "",
      parentProcessPath: "",
      parentProcessCommandLine: "",
      targetUser: "",
      targetHost: hostName,
      targetIp: "",
      targetPort: 0,
      targetResource: targetLabel,
      observables: buildObservables([
        hostName,
        cluster,
        workload.entity,
        workload.id,
        ...topCves,
      ]),
      attributes,
    };
  }

  private static normalizeCompliance(
    payload: JSONObject,
  ): NormalizedSecurityEvent {
    const stamped: Pick<NormalizedSecurityEvent, "time" | "storedTimeRange"> =
      readEventTime(payload);
    const time: Date = stamped.time;
    const cluster: string = readClusterName(payload);
    const hostName: string = readString(payload, "host_name").trim();
    const name: string =
      readString(payload, "name").trim() || "Compliance.Violation";
    const workload: NeuVectorWorkloadInfo = readWorkloadInfo({
      payload,
      idKey: "workload_id",
      nameKey: "workload_name",
      domainKey: "workload_domain",
      imageKey: "workload_image",
      serviceKey: "workload_service",
    });
    const items: Array<string> = readStringArray(payload, "items");
    const severity: OcsfSeverity =
      mapNeuVectorSeverityText(readString(payload, "level")) ||
      OcsfSeverity.Medium;
    const category: { categoryUid: number; categoryName: string } =
      ocsfCategoryForClassUid(NEUVECTOR_COMPLIANCE_FINDING_CLASS_UID);

    const attributes: JSONObject = this.baseAttributes(
      payload,
      NeuVectorEventKind.Compliance,
      cluster,
      hostName,
    );

    if (workload.entity) {
      writeWorkloadAttributes(attributes, "neuvector.workload", workload);
    }

    const message: string =
      readString(payload, "message").trim() ||
      (items.length > 0
        ? `${name}: ${items.slice(0, 5).join(", ")}`
        : `${name}${workload.entity ? ` on ${workload.entity}` : hostName ? ` on ${hostName}` : ""}`);

    const eventUid: string = neuVectorEventUid(
      "neuvector:compliance",
      `${name}|${cluster}|${hostName}|${workload.entity}|${items.join(",")}|${time.toISOString()}`,
    );

    return {
      ...stamped,
      eventUid,
      categoryUid: category.categoryUid,
      categoryName: category.categoryName,
      classUid: NEUVECTOR_COMPLIANCE_FINDING_CLASS_UID,
      className: "Compliance Finding",
      activityName: name,
      severityId: OcsfSeverityId[severity],
      severityName: severity,
      statusName: "Failed",
      message,
      vendorName: NEUVECTOR_VENDOR_NAME,
      productName: NEUVECTOR_PRODUCT_NAME,
      ruleId: name,
      ruleName: name,
      mitreTactics: [],
      mitreTechniques: [],
      principalUser: "",
      principalHost: hostName,
      principalIp: "",
      principalProcess: "",
      processName: "",
      processPath: "",
      processCommandLine: "",
      parentProcessName: "",
      parentProcessPath: "",
      parentProcessCommandLine: "",
      targetUser: "",
      targetHost: hostName,
      targetIp: "",
      targetPort: 0,
      targetResource: workload.entity || hostName,
      observables: buildObservables([
        hostName,
        cluster,
        workload.entity,
        workload.id,
      ]),
      attributes,
    };
  }

  private static normalizeAdmissionControl(
    payload: JSONObject,
  ): NormalizedSecurityEvent {
    const stamped: Pick<NormalizedSecurityEvent, "time" | "storedTimeRange"> =
      readEventTime(payload);
    const time: Date = stamped.time;
    const cluster: string = readClusterName(payload);
    const hostName: string = readString(payload, "host_name").trim();
    const name: string =
      readString(payload, "name").trim() || "Admission.Control.Violation";
    const user: string = readString(payload, "user").trim();
    const image: string = readString(payload, "image").trim();
    const isAllowed: boolean = name === "Admission.Control.Allowed";
    const isDenied: boolean = name === "Admission.Control.Denied";

    const classUid: number = isAllowed
      ? NEUVECTOR_COMPLIANCE_FINDING_CLASS_UID
      : NEUVECTOR_DETECTION_FINDING_CLASS_UID;
    const className: string = isAllowed
      ? "Compliance Finding"
      : "Detection Finding";
    const severity: OcsfSeverity = isAllowed
      ? OcsfSeverity.Informational
      : mapNeuVectorSeverityText(readString(payload, "level")) ||
        OcsfSeverity.Medium;
    const category: { categoryUid: number; categoryName: string } =
      ocsfCategoryForClassUid(classUid);

    const attributes: JSONObject = this.baseAttributes(
      payload,
      NeuVectorEventKind.AdmissionControl,
      cluster,
      hostName,
    );

    const message: string =
      readString(payload, "message").trim() ||
      `${name}${image ? ` for ${image}` : ""}`;

    const eventUid: string = neuVectorEventUid(
      "neuvector:admission",
      `${name}|${cluster}|${user}|${image}|${message}|${time.toISOString()}`,
    );

    return {
      ...stamped,
      eventUid,
      categoryUid: category.categoryUid,
      categoryName: category.categoryName,
      classUid,
      className,
      activityName: name,
      severityId: OcsfSeverityId[severity],
      severityName: severity,
      statusName: isAllowed ? "Allowed" : isDenied ? "Blocked" : "Alerted",
      message,
      vendorName: NEUVECTOR_VENDOR_NAME,
      productName: NEUVECTOR_PRODUCT_NAME,
      ruleId: name,
      ruleName: name,
      mitreTactics: [],
      mitreTechniques: [],
      principalUser: user,
      principalHost: hostName,
      principalIp: "",
      principalProcess: "",
      processName: "",
      processPath: "",
      processCommandLine: "",
      parentProcessName: "",
      parentProcessPath: "",
      parentProcessCommandLine: "",
      targetUser: "",
      targetHost: hostName,
      targetIp: "",
      targetPort: 0,
      targetResource: image || cluster,
      observables: buildObservables([user, hostName, cluster]),
      attributes,
    };
  }

  private static normalizeExposureReport(
    payload: JSONObject,
  ): NormalizedSecurityEvent {
    const stamped: Pick<NormalizedSecurityEvent, "time" | "storedTimeRange"> =
      readEventTime(payload);
    const time: Date = stamped.time;
    const cluster: string = readClusterName(payload);
    const hostName: string = readString(payload, "host_name").trim();
    const rawEntries: JSONValue = readValue(payload, "entries");
    const entries: Array<JSONObject> = [];

    if (Array.isArray(rawEntries)) {
      for (const entry of rawEntries) {
        if (isObject(entry)) {
          entries.push(entry);
        }
      }
    }

    let ingressCount: number = 0;
    let egressCount: number = 0;
    const services: Set<string> = new Set();
    const pods: Set<string> = new Set();
    const externalEndpoints: Set<string> = new Set();

    for (const entry of entries) {
      const direction: string = readString(entry, "direction")
        .trim()
        .toLowerCase();

      if (direction === "ingress") {
        ingressCount++;
      } else if (direction === "egress") {
        egressCount++;
      }

      const service: string = readString(entry, "service").trim();
      const pod: string = readString(entry, "pod").trim();
      const externalIp: string = readString(entry, "external_ip").trim();
      const externalHost: string = readString(entry, "external_host").trim();

      if (service && services.size < NEUVECTOR_MAX_EXPOSURE_ITEMS) {
        services.add(service);
      }
      if (pod && pods.size < NEUVECTOR_MAX_EXPOSURE_ITEMS) {
        pods.add(pod);
      }
      if (externalIp && externalEndpoints.size < NEUVECTOR_MAX_EXPOSURE_ITEMS) {
        externalEndpoints.add(externalIp);
      }
      if (
        externalHost &&
        externalEndpoints.size < NEUVECTOR_MAX_EXPOSURE_ITEMS
      ) {
        externalEndpoints.add(externalHost);
      }
    }

    const category: { categoryUid: number; categoryName: string } =
      ocsfCategoryForClassUid(NEUVECTOR_NETWORK_ACTIVITY_CLASS_UID);
    const severity: OcsfSeverity = OcsfSeverity.Informational;

    // Avoid flattening potentially hundreds of raw exposure rows unboundedly.
    const attributes: JSONObject = {};

    writeOwnValue(
      attributes,
      NEUVECTOR_EVENT_KIND_ATTRIBUTE,
      NeuVectorEventKind.ExposureReport,
    );
    if (cluster) {
      writeOwnValue(attributes, "neuvector.cluster", cluster);
      writeOwnValue(attributes, "k8s.cluster.name", cluster);
    }
    if (hostName) {
      writeOwnValue(attributes, "neuvector.host.name", hostName);
    }
    writeOwnValue(attributes, "neuvector.exposure.total", entries.length);
    writeOwnValue(attributes, "neuvector.exposure.ingress_count", ingressCount);
    writeOwnValue(attributes, "neuvector.exposure.egress_count", egressCount);

    if (services.size > 0) {
      writeOwnValue(
        attributes,
        "neuvector.exposure.services",
        Array.from(services).join(","),
      );
    }
    if (pods.size > 0) {
      writeOwnValue(
        attributes,
        "neuvector.exposure.pods",
        Array.from(pods).join(","),
      );
    }
    if (externalEndpoints.size > 0) {
      writeOwnValue(
        attributes,
        "neuvector.exposure.external_endpoints",
        Array.from(externalEndpoints).join(","),
      );
    }

    const message: string = `NeuVector Exposure Report${cluster ? ` (${cluster})` : ""}: ${ingressCount} ingress, ${egressCount} egress exposed endpoints across ${services.size} services`;
    const eventUid: string = neuVectorEventUid(
      "neuvector:exposure",
      `${cluster}|${time.toISOString()}|${entries.length}|${ingressCount}|${egressCount}`,
    );

    return {
      ...stamped,
      eventUid,
      categoryUid: category.categoryUid,
      categoryName: category.categoryName,
      classUid: NEUVECTOR_NETWORK_ACTIVITY_CLASS_UID,
      className: "Network Activity",
      activityName: "Exposure.Report",
      severityId: OcsfSeverityId[severity],
      severityName: severity,
      statusName: "Reported",
      message,
      vendorName: NEUVECTOR_VENDOR_NAME,
      productName: NEUVECTOR_PRODUCT_NAME,
      ruleId: "Exposure.Report",
      ruleName: "Exposure.Report",
      mitreTactics: [],
      mitreTechniques: [],
      principalUser: "",
      principalHost: hostName,
      principalIp: "",
      principalProcess: "",
      processName: "",
      processPath: "",
      processCommandLine: "",
      parentProcessName: "",
      parentProcessPath: "",
      parentProcessCommandLine: "",
      targetUser: "",
      targetHost: hostName,
      targetIp: "",
      targetPort: 0,
      targetResource: cluster,
      observables: buildObservables([
        cluster,
        hostName,
        ...Array.from(externalEndpoints).slice(0, 15),
      ]),
      attributes,
    };
  }

  private static normalizeOperationalEvent(
    payload: JSONObject,
  ): NormalizedSecurityEvent {
    const stamped: Pick<NormalizedSecurityEvent, "time" | "storedTimeRange"> =
      readEventTime(payload);
    const time: Date = stamped.time;
    const cluster: string = readClusterName(payload);
    const hostName: string = readString(payload, "host_name").trim();
    const name: string = readString(payload, "name").trim() || "Event";
    const user: string = readString(payload, "user").trim();
    const userAddr: string = readString(payload, "user_addr").trim();
    const workload: NeuVectorWorkloadInfo = readWorkloadInfo({
      payload,
      idKey: "workload_id",
      nameKey: "workload_name",
      domainKey: "workload_domain",
      imageKey: "workload_image",
      serviceKey: "workload_service",
    });

    let classUid: number = NEUVECTOR_BASE_EVENT_CLASS_UID;
    let className: string = "Base Event";

    if (name.startsWith("User.")) {
      classUid = NEUVECTOR_AUTHENTICATION_CLASS_UID;
      className = "Authentication";
    } else if (name.startsWith("Container.")) {
      classUid = NEUVECTOR_APP_LIFECYCLE_CLASS_UID;
      className = "Application Lifecycle";
    }

    const severity: OcsfSeverity = OcsfSeverity.Informational;
    const category: { categoryUid: number; categoryName: string } =
      ocsfCategoryForClassUid(classUid);
    const attributes: JSONObject = this.baseAttributes(
      payload,
      NeuVectorEventKind.Event,
      cluster,
      hostName,
    );

    if (workload.entity) {
      writeWorkloadAttributes(attributes, "neuvector.workload", workload);
    }

    const message: string =
      readString(payload, "message").trim() ||
      `${name}${workload.entity ? ` (${workload.entity})` : ""}`;
    const eventUid: string = neuVectorEventUid(
      "neuvector:event",
      `${name}|${cluster}|${hostName}|${workload.id}|${user}|${time.toISOString()}`,
    );

    return {
      ...stamped,
      eventUid,
      categoryUid: category.categoryUid,
      categoryName: category.categoryName,
      classUid,
      className,
      activityName: name,
      severityId: OcsfSeverityId[severity],
      severityName: severity,
      statusName:
        name.includes("Failed") || name.includes("Denied")
          ? "Failure"
          : "Success",
      message,
      vendorName: NEUVECTOR_VENDOR_NAME,
      productName: NEUVECTOR_PRODUCT_NAME,
      ruleId: name,
      ruleName: name,
      mitreTactics: [],
      mitreTechniques: [],
      principalUser: user,
      principalHost: hostName,
      principalIp: userAddr,
      principalProcess: "",
      processName: "",
      processPath: "",
      processCommandLine: "",
      parentProcessName: "",
      parentProcessPath: "",
      parentProcessCommandLine: "",
      targetUser: "",
      targetHost: hostName,
      targetIp: "",
      targetPort: 0,
      targetResource: workload.entity || hostName || cluster,
      observables: buildObservables([
        user,
        hostName,
        cluster,
        userAddr,
        workload.entity,
      ]),
      attributes,
    };
  }
}
