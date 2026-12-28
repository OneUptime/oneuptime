import HostCollectionErrorCode from "./HostCollectionErrorCode";
import HostCollectionProtocol from "./HostCollectionProtocol";
import HostCredentialAuthMethod from "./HostCredentialAuthMethod";
import { JSONArray } from "../JSON";
import SnmpAuthProtocol from "../Monitor/SnmpMonitor/SnmpAuthProtocol";
import SnmpPrivProtocol from "../Monitor/SnmpMonitor/SnmpPrivProtocol";
import SnmpSecurityLevel from "../Monitor/SnmpMonitor/SnmpSecurityLevel";

/*
 * Wire contract between OneUptime and a probe for agentless host collection,
 * mirroring VMware / OpenStack / XCP-ng probe collection:
 *
 *   POST /probe/host/work         { runningHostIds } -> HostProbeWorkResponse
 *   POST /probe/host/collection   HostCollectionReport
 *   POST /probe/host/test         HostConnectionTestReport
 *
 * Credentials travel only in the authenticated HTTPS /work response, only to
 * the probe assigned to the host or connection test, and stay in probe memory.
 */

export const HOST_PROBE_WORK_POLL_INTERVAL_IN_SECONDS: number = 10;

// Maximum hosts one probe collects concurrently.
export const HOST_PROBE_COLLECTION_CONCURRENCY: number = 16;

// Maximum connection tests handed out in one /work response.
export const HOST_PROBE_TEST_BATCH_SIZE: number = 5;

// Maximum uncompressed JSON payload per host collection report.
export const HOST_COLLECTION_MAX_PAYLOAD_BYTES: number = 16 * 1024 * 1024;

export type HostPresentedIdentityKind = "ssh-host-key" | "tls-certificate";

/*
 * The SSH host key or TLS certificate presented by a host when it was not yet
 * trusted or changed from the pinned fingerprint.
 */
export interface HostPresentedIdentity {
  kind: HostPresentedIdentityKind;
  // Canonical 32 upper-case hex pairs joined by colons ("AB:CD:...").
  fingerprint256: string;
  // OpenSSH display form ("SHA256:...") for SSH host keys.
  sshFingerprint?: string | undefined;
  // SSH host key algorithm (e.g. "ssh-ed25519", "ecdsa-sha2-nistp256").
  keyType?: string | undefined;
  // TLS certificate fields (WinRM HTTPS / Redfish).
  subject?: string | undefined;
  issuer?: string | undefined;
  validFrom?: string | undefined;
  validTo?: string | undefined;
  subjectAltName?: string | undefined;
  isSelfSigned?: boolean | undefined;
  verificationError?: string | undefined;
}

export interface HostCollectionOptions {
  collectProcesses?: boolean | undefined;
  maxProcesses?: number | undefined;
  collectServices?: boolean | undefined;
  includeMountpoints?: Array<string> | undefined;
  excludeMountpoints?: Array<string> | undefined;
}

/*
 * Decrypted credentials materialized in memory strictly for one probe job.
 * Never persisted in plaintext and never returned to dashboard users.
 */
export interface HostCollectionCredentials {
  protocol: HostCollectionProtocol;
  authMethod: HostCredentialAuthMethod;
  username?: string | undefined;
  password?: string | undefined;
  sshPrivateKey?: string | undefined;
  sshPassphrase?: string | undefined;
  winRmDomain?: string | undefined;
  snmpCommunity?: string | undefined;
  snmpV3SecurityLevel?: SnmpSecurityLevel | undefined;
  snmpV3AuthProtocol?: SnmpAuthProtocol | undefined;
  snmpV3AuthKey?: string | undefined;
  snmpV3PrivProtocol?: SnmpPrivProtocol | undefined;
  snmpV3PrivKey?: string | undefined;
}

// Summary of what a probe collection or connection test observed on the host.
export interface HostCollectionSummary {
  hostname?: string | undefined;
  osType?: string | undefined;
  osDescription?: string | undefined;
  osVersion?: string | undefined;
  arch?: string | undefined;
  ipAddresses?: Array<string> | undefined;
  cpuCores?: number | undefined;
  cpuPercent?: number | undefined;
  memoryPercent?: number | undefined;
  totalMemoryBytes?: number | undefined;
  filesystemCount?: number | undefined;
  serviceCount?: number | undefined;
  // Bare-metal hardware identity (Redfish / BMC).
  manufacturer?: string | undefined;
  model?: string | undefined;
  serialNumber?: string | undefined;
  firmwareVersion?: string | undefined;
  // OTLP metrics emitted by this collection.
  resourceCount?: number | undefined;
  datapointCount?: number | undefined;
  warnings?: Array<string> | undefined;
}

// One host handed to a probe for scheduled agentless collection.
export interface HostCollectionJob {
  hostId: string;
  hostIdentifier: string;
  hostName: string;
  protocol: HostCollectionProtocol;
  address: string;
  port: number;
  useTls: boolean;
  credentials: HostCollectionCredentials;
  trustedIdentityFingerprint?: string | undefined;
  collectionIntervalInMinutes: number;
  options?: HostCollectionOptions | undefined;
  /*
   * Host.collectionSettingsVersion when this job was claimed. Reported back
   * so an older in-flight poll never overwrites status after newer edits.
   */
  settingsVersion: number;
}

// One connection test triggered from the dashboard.
export interface HostConnectionTestJob {
  hostConnectionTestId: string;
  protocol: HostCollectionProtocol;
  address: string;
  port: number;
  useTls: boolean;
  credentials: HostCollectionCredentials;
  trustedIdentityFingerprint?: string | undefined;
}

export interface HostProbeWorkResponse {
  collections: Array<HostCollectionJob>;
  tests: Array<HostConnectionTestJob>;
}

export interface HostCollectionReport {
  hostId: string;
  settingsVersion: number;
  succeeded: boolean;
  collectedAt: string;
  durationMs: number;
  // Standard OTLP ExportMetricsServiceRequest.resourceMetrics array.
  resourceMetrics?: JSONArray | undefined;
  summary?: HostCollectionSummary | undefined;
  errorCode?: HostCollectionErrorCode | undefined;
  errorMessage?: string | undefined;
  presentedIdentity?: HostPresentedIdentity | undefined;
}

export interface HostConnectionTestReport {
  hostConnectionTestId: string;
  succeeded: boolean;
  durationMs: number;
  summary?: HostCollectionSummary | undefined;
  errorCode?: HostCollectionErrorCode | undefined;
  errorMessage?: string | undefined;
  presentedIdentity?: HostPresentedIdentity | undefined;
}
