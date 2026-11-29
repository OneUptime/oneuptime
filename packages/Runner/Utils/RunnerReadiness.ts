import ServerException from "Common/Types/Exception/ServerException";

/*
 * Readiness state for the Runner's /status/ready endpoint.
 *
 * A Runner is NOT ready until registration succeeds, becomes NOT ready during
 * graceful shutdown (sign-off) or after consecutive heartbeat failures, and
 * recovers automatically on the next successful heartbeat or re-registration.
 */
export const MAX_CONSECUTIVE_HEARTBEAT_FAILURES: number = 3;

export default class RunnerReadiness {
  private static registeredRunnerId: string | null = null;
  private static disconnecting: boolean = false;
  private static consecutiveHeartbeatFailures: number = 0;
  private static lastFailureReason: string | null = null;
  private static lastHeartbeatSuccessAt: Date | null = null;

  public static markRegistered(runnerId: string): void {
    RunnerReadiness.registeredRunnerId = runnerId;
    RunnerReadiness.disconnecting = false;
    RunnerReadiness.consecutiveHeartbeatFailures = 0;
    RunnerReadiness.lastFailureReason = null;
  }

  public static markDisconnecting(): void {
    RunnerReadiness.disconnecting = true;
  }

  public static markHeartbeatSuccess(): void {
    RunnerReadiness.consecutiveHeartbeatFailures = 0;
    RunnerReadiness.lastFailureReason = null;
    RunnerReadiness.lastHeartbeatSuccessAt = new Date();
  }

  public static markHeartbeatFailure(reason?: string): void {
    RunnerReadiness.consecutiveHeartbeatFailures += 1;
    RunnerReadiness.lastFailureReason = reason || "Heartbeat request failed";
  }

  public static isRegistered(): boolean {
    return Boolean(RunnerReadiness.registeredRunnerId);
  }

  public static isDisconnecting(): boolean {
    return RunnerReadiness.disconnecting;
  }

  public static getConsecutiveHeartbeatFailures(): number {
    return RunnerReadiness.consecutiveHeartbeatFailures;
  }

  public static getLastHeartbeatSuccessAt(): Date | null {
    return RunnerReadiness.lastHeartbeatSuccessAt;
  }

  public static checkReady(): void {
    if (RunnerReadiness.disconnecting) {
      throw new ServerException("Runner is disconnecting.");
    }

    if (!RunnerReadiness.registeredRunnerId) {
      throw new ServerException(
        "Runner is not registered with the OneUptime server yet.",
      );
    }

    if (
      RunnerReadiness.consecutiveHeartbeatFailures >=
      MAX_CONSECUTIVE_HEARTBEAT_FAILURES
    ) {
      const detail: string = RunnerReadiness.lastFailureReason
        ? ` (${RunnerReadiness.lastFailureReason})`
        : "";
      throw new ServerException(
        `Runner has failed ${RunnerReadiness.consecutiveHeartbeatFailures} consecutive heartbeats${detail}.`,
      );
    }
  }

  public static resetForTest(): void {
    RunnerReadiness.registeredRunnerId = null;
    RunnerReadiness.disconnecting = false;
    RunnerReadiness.consecutiveHeartbeatFailures = 0;
    RunnerReadiness.lastFailureReason = null;
    RunnerReadiness.lastHeartbeatSuccessAt = null;
  }
}
