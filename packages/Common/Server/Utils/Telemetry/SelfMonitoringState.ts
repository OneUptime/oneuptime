import { DisableTelemetry } from "../../EnvironmentConfig";

/*
 * WHETHER THIS PROCESS SENDS ITS OWN TELEMETRY TO THE PROJECT THAT WATCHES
 * ONEUPTIME NOW (#12833).
 *
 * A master admin turns it on in Admin Dashboard > Settings > Monitor This
 * OneUptime, and each process takes it up within a minute, without a
 * restart (Telemetry.applySelfMonitoring). While it is on, DISABLE_TELEMETRY
 * no longer keeps this process's telemetry off: the master admin asked for
 * it, and OneUptime's own services in Docker Compose have DISABLE_TELEMETRY
 * set by default.
 *
 * Kept apart from Telemetry, with nothing to import but the environment,
 * so that TelemetryContext, SpanUtil and CaptureSpan - which Telemetry
 * imports, through Logger - read it without an import cycle.
 */
export default class SelfMonitoringState {
  private static exporting: boolean = false;

  // Whether this process sends its own telemetry to the project now.
  public static isExporting(): boolean {
    return this.exporting;
  }

  public static setExporting(exporting: boolean): void {
    this.exporting = exporting;
  }

  /*
   * Whether this process's telemetry is off now: DISABLE_TELEMETRY, unless
   * it sends its own to the project that watches OneUptime.
   */
  public static isTelemetryDisabled(): boolean {
    return DisableTelemetry && !this.exporting;
  }
}
