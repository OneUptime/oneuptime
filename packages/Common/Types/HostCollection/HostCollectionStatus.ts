/*
 * Where agentless (probe-based) collection of a host stands:
 *
 *   - Pending: the probe has not tried the current settings yet.
 *   - Succeeded: the last collection succeeded.
 *   - Failed: the last collection failed for a transient or operational reason
 *     (unreachable, timeout, protocol error); the probe retries on schedule.
 *   - AuthFailed: authentication was rejected (e.g. HTTP 401 on WinRM/Redfish
 *     or SSH auth failure). Scheduling halts immediately to avoid Active
 *     Directory account lockouts or fail2ban bans until credentials are updated
 *     or the operator explicitly retries.
 *   - UntrustedIdentity: the SSH host key or TLS certificate was untrusted or
 *     changed. Scheduling halts until the operator inspects and trusts it.
 *   - Paused: collection is paused by the operator.
 */
enum HostCollectionStatus {
  Pending = "Pending",
  Succeeded = "Succeeded",
  Failed = "Failed",
  AuthFailed = "AuthFailed",
  UntrustedIdentity = "UntrustedIdentity",
  Paused = "Paused",
}

const VALID_STATUSES: ReadonlySet<string> = new Set<string>(
  Object.values(HostCollectionStatus),
);

export class HostCollectionStatusUtil {
  public static isValid(value: unknown): value is HostCollectionStatus {
    return typeof value === "string" && VALID_STATUSES.has(value);
  }

  public static isHalted(
    status: HostCollectionStatus | null | undefined,
  ): boolean {
    return (
      status === HostCollectionStatus.AuthFailed ||
      status === HostCollectionStatus.UntrustedIdentity ||
      status === HostCollectionStatus.Paused
    );
  }
}

export default HostCollectionStatus;
