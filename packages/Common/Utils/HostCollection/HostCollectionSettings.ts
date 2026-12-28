import HostCollectionProtocol from "../../Types/HostCollection/HostCollectionProtocol";
import HostCredentialAuthMethod, {
  HostCredentialAuthMethodUtil,
} from "../../Types/HostCollection/HostCredentialAuthMethod";
import { HostCollectionOptions } from "../../Types/HostCollection/HostProbeCollection";
import SnmpSecurityLevel from "../../Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import HostIdentityFingerprint from "./HostIdentityFingerprint";

/*
 * Shared pure validation rules for agentless (probe-based) host collection.
 * Used by server save hooks, connection test validation, probe-ingest routes,
 * and dashboard forms so every layer enforces the same security invariants.
 */

export const DEFAULT_HOST_COLLECTION_INTERVAL_IN_MINUTES: number = 1;
export const MIN_HOST_COLLECTION_INTERVAL_IN_MINUTES: number = 1;
export const MAX_HOST_COLLECTION_INTERVAL_IN_MINUTES: number = 60;

export const MAX_HOST_USERNAME_LENGTH: number = 256;
export const MAX_HOST_PASSWORD_LENGTH: number = 512;
export const MAX_HOST_DOMAIN_LENGTH: number = 256;
export const MAX_HOST_SSH_PRIVATE_KEY_LENGTH: number = 32768;
export const MAX_HOST_SSH_PASSPHRASE_LENGTH: number = 512;
export const MAX_HOST_SNMP_SECRET_LENGTH: number = 512;
export const DEFAULT_MAX_COLLECTED_PROCESSES: number = 25;
export const MAX_COLLECTED_PROCESSES: number = 100;

export interface HostCollectionProbeFacts {
  isGlobalProbe?: boolean | null | undefined;
  projectId?: string | null | undefined;
}

export interface HostCredentialValidationInput {
  protocol: HostCollectionProtocol;
  authMethod: HostCredentialAuthMethod;
  username?: string | null | undefined;
  winRmDomain?: string | null | undefined;
  hasPassword: boolean;
  passwordLength?: number | undefined;
  hasSshPrivateKey: boolean;
  sshPrivateKeyLength?: number | undefined;
  sshPassphraseLength?: number | undefined;
  hasSnmpCommunity: boolean;
  snmpCommunityLength?: number | undefined;
  snmpV3SecurityLevel?: SnmpSecurityLevel | null | undefined;
  snmpV3AuthProtocol?: string | null | undefined;
  hasSnmpV3AuthKey: boolean;
  snmpV3AuthKeyLength?: number | undefined;
  snmpV3PrivProtocol?: string | null | undefined;
  hasSnmpV3PrivKey: boolean;
  snmpV3PrivKeyLength?: number | undefined;
}

export default class HostCollectionSettings {
  public static getIntervalRefusal(value: unknown): string | null {
    if (
      typeof value !== "number" ||
      !Number.isInteger(value) ||
      value < MIN_HOST_COLLECTION_INTERVAL_IN_MINUTES ||
      value > MAX_HOST_COLLECTION_INTERVAL_IN_MINUTES
    ) {
      return `Collect every ${MIN_HOST_COLLECTION_INTERVAL_IN_MINUTES} to ${MAX_HOST_COLLECTION_INTERVAL_IN_MINUTES}\u00a0minutes, in whole minutes.`;
    }

    return null;
  }

  /*
   * Enforces custom-probe-only on OneUptime Cloud (billing enabled), matching
   * VMware, OpenStack, StorageArray, and XCP-ng probe collection. Shared cloud
   * probes must never receive customer SSH keys, WinRM accounts, SNMPv3 keys,
   * or Redfish credentials. On self-hosted installs, the instance's own global
   * probes are allowed.
   */
  public static getProbeRefusal(data: {
    probe: HostCollectionProbeFacts;
    projectId: string;
    isBillingEnabled: boolean;
  }): string | null {
    const isGlobal: boolean =
      data.probe.isGlobalProbe === true || !data.probe.projectId;

    if (isGlobal) {
      if (data.isBillingEnabled) {
        return "Pick a custom probe of your own. Shared OneUptime Cloud probes never receive host credentials — add a custom probe in your network and select it here.";
      }

      return null;
    }

    if (data.probe.projectId !== data.projectId) {
      return "This probe belongs to another project. Pick one of this project's probes.";
    }

    return null;
  }

  public static getIdentityFingerprintRefusal(
    value: string | null | undefined,
  ): string | null {
    if (value === null || value === undefined || value.trim() === "") {
      return null;
    }

    if (!HostIdentityFingerprint.isValid(value)) {
      return "Trusted identity fingerprint must be a valid SHA-256 fingerprint (hex pairs like AB:CD:... or OpenSSH SHA256:...).";
    }

    return null;
  }

  public static validateCredentialProfile(
    input: HostCredentialValidationInput,
  ): string | null {
    if (
      !HostCredentialAuthMethodUtil.isAllowedForProtocol(
        input.protocol,
        input.authMethod,
      )
    ) {
      return `Authentication method "${input.authMethod}" is not supported for protocol "${input.protocol}".`;
    }

    const username: string = (input.username || "").trim();

    if (username.length > MAX_HOST_USERNAME_LENGTH) {
      return `Username must be at most ${MAX_HOST_USERNAME_LENGTH} characters.`;
    }

    if (
      input.winRmDomain &&
      input.winRmDomain.trim().length > MAX_HOST_DOMAIN_LENGTH
    ) {
      return `Domain must be at most ${MAX_HOST_DOMAIN_LENGTH} characters.`;
    }

    if (
      input.passwordLength !== undefined &&
      input.passwordLength > MAX_HOST_PASSWORD_LENGTH
    ) {
      return `Password must be at most ${MAX_HOST_PASSWORD_LENGTH} characters.`;
    }

    if (
      input.sshPrivateKeyLength !== undefined &&
      input.sshPrivateKeyLength > MAX_HOST_SSH_PRIVATE_KEY_LENGTH
    ) {
      return `SSH private key must be at most ${MAX_HOST_SSH_PRIVATE_KEY_LENGTH} characters.`;
    }

    if (
      input.sshPassphraseLength !== undefined &&
      input.sshPassphraseLength > MAX_HOST_SSH_PASSPHRASE_LENGTH
    ) {
      return `SSH passphrase must be at most ${MAX_HOST_SSH_PASSPHRASE_LENGTH} characters.`;
    }

    if (
      input.snmpCommunityLength !== undefined &&
      input.snmpCommunityLength > MAX_HOST_SNMP_SECRET_LENGTH
    ) {
      return `SNMP community string must be at most ${MAX_HOST_SNMP_SECRET_LENGTH} characters.`;
    }

    if (
      input.snmpV3AuthKeyLength !== undefined &&
      input.snmpV3AuthKeyLength > MAX_HOST_SNMP_SECRET_LENGTH
    ) {
      return `SNMPv3 authentication key must be at most ${MAX_HOST_SNMP_SECRET_LENGTH} characters.`;
    }

    if (
      input.snmpV3PrivKeyLength !== undefined &&
      input.snmpV3PrivKeyLength > MAX_HOST_SNMP_SECRET_LENGTH
    ) {
      return `SNMPv3 privacy key must be at most ${MAX_HOST_SNMP_SECRET_LENGTH} characters.`;
    }

    switch (input.authMethod) {
      case HostCredentialAuthMethod.SshKey:
        if (!username) {
          return "Username is required for SSH key authentication.";
        }
        if (!input.hasSshPrivateKey) {
          return "SSH private key is required for SSH key authentication.";
        }
        return null;

      case HostCredentialAuthMethod.SshPassword:
        if (!username) {
          return "Username is required for SSH password authentication.";
        }
        if (!input.hasPassword) {
          return "Password is required for SSH password authentication.";
        }
        return null;

      case HostCredentialAuthMethod.WinRmNtlm:
      case HostCredentialAuthMethod.WinRmBasic:
        if (!username) {
          return "Username is required for WinRM authentication.";
        }
        if (!input.hasPassword) {
          return "Password is required for WinRM authentication.";
        }
        return null;

      case HostCredentialAuthMethod.RedfishBasic:
        if (!username) {
          return "Username is required for Redfish authentication.";
        }
        if (!input.hasPassword) {
          return "Password is required for Redfish authentication.";
        }
        return null;

      case HostCredentialAuthMethod.SnmpV2c:
        if (!input.hasSnmpCommunity) {
          return "SNMP community string is required for SNMPv2c authentication.";
        }
        return null;

      case HostCredentialAuthMethod.SnmpV3: {
        if (!username) {
          return "Username is required for SNMPv3 authentication.";
        }

        const level: SnmpSecurityLevel =
          input.snmpV3SecurityLevel || SnmpSecurityLevel.AuthPriv;

        if (
          level === SnmpSecurityLevel.AuthNoPriv ||
          level === SnmpSecurityLevel.AuthPriv
        ) {
          if (!input.snmpV3AuthProtocol) {
            return "SNMPv3 authentication protocol is required for this security level.";
          }
          if (!input.hasSnmpV3AuthKey) {
            return "SNMPv3 authentication key is required for this security level.";
          }
        }

        if (level === SnmpSecurityLevel.AuthPriv) {
          if (!input.snmpV3PrivProtocol) {
            return "SNMPv3 privacy protocol is required for authPriv security level.";
          }
          if (!input.hasSnmpV3PrivKey) {
            return "SNMPv3 privacy key is required for authPriv security level.";
          }
        }

        return null;
      }
    }
  }

  public static normalizeOptions(
    options: HostCollectionOptions | null | undefined,
  ): HostCollectionOptions | undefined {
    if (!options || typeof options !== "object" || Array.isArray(options)) {
      return undefined;
    }

    const normalized: HostCollectionOptions = {};

    if (typeof options.collectProcesses === "boolean") {
      normalized.collectProcesses = options.collectProcesses;
    }

    if (
      typeof options.maxProcesses === "number" &&
      Number.isInteger(options.maxProcesses)
    ) {
      normalized.maxProcesses = Math.min(
        Math.max(1, options.maxProcesses),
        MAX_COLLECTED_PROCESSES,
      );
    }

    if (typeof options.collectServices === "boolean") {
      normalized.collectServices = options.collectServices;
    }

    if (Array.isArray(options.includeMountpoints)) {
      normalized.includeMountpoints = options.includeMountpoints
        .filter((m: unknown): m is string => {
          return typeof m === "string" && m.trim().length > 0;
        })
        .map((m: string): string => {
          return m.trim();
        })
        .slice(0, 100);
    }

    if (Array.isArray(options.excludeMountpoints)) {
      normalized.excludeMountpoints = options.excludeMountpoints
        .filter((m: unknown): m is string => {
          return typeof m === "string" && m.trim().length > 0;
        })
        .map((m: string): string => {
          return m.trim();
        })
        .slice(0, 100);
    }

    return Object.keys(normalized).length > 0 ? normalized : undefined;
  }
}
