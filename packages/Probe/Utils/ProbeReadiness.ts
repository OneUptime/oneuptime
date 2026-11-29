import ServerException from "Common/Types/Exception/ServerException";

/*
 * Readiness state for the Probe's /status/ready endpoint.
 *
 * A Probe is NOT ready until it has registered with OneUptime (and holds a
 * valid probe ID), and becomes NOT ready if consecutive heartbeat (/alive)
 * checks fail (indicating lost server connectivity or revoked credentials).
 * The next successful heartbeat restores readiness automatically.
 */
export const MAX_CONSECUTIVE_ALIVE_FAILURES: number = 3;

export default class ProbeReadiness {
  private static registeredProbeId: string | null = null;
  private static consecutiveAliveFailures: number = 0;
  private static lastAliveFailureReason: string | null = null;
  private static lastAliveSuccessAt: Date | null = null;

  public static markRegistered(probeId: string): void {
    ProbeReadiness.registeredProbeId = probeId;
    ProbeReadiness.consecutiveAliveFailures = 0;
    ProbeReadiness.lastAliveFailureReason = null;
  }

  public static markUnregistered(reason?: string): void {
    ProbeReadiness.registeredProbeId = null;
    if (reason) {
      ProbeReadiness.lastAliveFailureReason = reason;
    }
  }

  public static markAliveSuccess(): void {
    ProbeReadiness.consecutiveAliveFailures = 0;
    ProbeReadiness.lastAliveFailureReason = null;
    ProbeReadiness.lastAliveSuccessAt = new Date();
  }

  public static markAliveFailure(reason?: string): void {
    ProbeReadiness.consecutiveAliveFailures += 1;
    ProbeReadiness.lastAliveFailureReason =
      reason || "Heartbeat request failed";
  }

  public static isRegistered(): boolean {
    return Boolean(ProbeReadiness.registeredProbeId);
  }

  public static getConsecutiveAliveFailures(): number {
    return ProbeReadiness.consecutiveAliveFailures;
  }

  public static getLastAliveSuccessAt(): Date | null {
    return ProbeReadiness.lastAliveSuccessAt;
  }

  public static checkReady(): void {
    if (!ProbeReadiness.registeredProbeId) {
      throw new ServerException(
        "Probe is not registered with the OneUptime server yet.",
      );
    }

    if (
      ProbeReadiness.consecutiveAliveFailures >= MAX_CONSECUTIVE_ALIVE_FAILURES
    ) {
      const detail: string = ProbeReadiness.lastAliveFailureReason
        ? ` (${ProbeReadiness.lastAliveFailureReason})`
        : "";
      throw new ServerException(
        `Probe has failed ${ProbeReadiness.consecutiveAliveFailures} consecutive alive heartbeats${detail}.`,
      );
    }
  }

  public static resetForTest(): void {
    ProbeReadiness.registeredProbeId = null;
    ProbeReadiness.consecutiveAliveFailures = 0;
    ProbeReadiness.lastAliveFailureReason = null;
    ProbeReadiness.lastAliveSuccessAt = null;
  }
}
