import { AppApiHostname } from "../../EnvironmentConfig";
import logger from "../Logger";
import Telemetry from "../Telemetry";
import SelfMonitoringSettingsReader from "./SelfMonitoringSettingsReader";
import { SELF_MONITORING_READ_INTERVAL_IN_MS } from "../../../Types/SelfMonitoring/SelfMonitoring";

/*
 * EACH APP PROCESS TAKES UP WHETHER ONEUPTIME MONITORS ITSELF (#12833).
 *
 * Every App process - the app, the workers, the ingest and status page
 * tiers - reads Admin Dashboard > Settings > Monitor This OneUptime from
 * the server's settings when it starts and every minute after, and sends
 * its own metrics, traces and logs to the project that watches OneUptime
 * while it is on, or stops (Telemetry.applySelfMonitoring): no restart. It
 * sends to the App's own address, SERVER_APP_HOSTNAME:APP_PORT, where an
 * app process takes OTLP in. A process whose environment names an OTLP
 * endpoint sends there instead, as before, and still reads the settings:
 * it answers the global probes' /alive with the key to send with
 * (getIngestionKey).
 *
 * A read that fails changes nothing: the process goes on as it was, and is
 * told once until a read works again.
 */
export default class SelfMonitoringWatcher {
  private static timer: ReturnType<typeof setInterval> | null = null;

  // The key it sends with while it is on, for the global probes' /alive.
  private static ingestionKey: string | null = null;

  // Whether the last read failed, so a failing read is told once.
  private static isReadFailing: boolean = false;

  // The reads asked for, one at a time, in order.
  private static reading: Promise<void> = Promise.resolve();

  // OneUptime's own OTLP endpoint, at the App's internal address.
  public static getAppEndpoint(): string {
    return `http://${AppApiHostname.toString()}/otlp`;
  }

  // Reads it now, and every minute until the process stops.
  public static start(): void {
    if (this.timer) {
      return;
    }

    void this.readNow();

    this.timer = setInterval(() => {
      void this.readNow();
    }, SELF_MONITORING_READ_INTERVAL_IN_MS);

    // Never what keeps a process running.
    this.timer.unref?.();
  }

  public static stop(): void {
    if (this.timer) {
      clearInterval(this.timer);
      this.timer = null;
    }
  }

  /*
   * Reads the settings and applies them: after the reads already asked
   * for, so a change a master admin just made is never read before them.
   * Never throws.
   */
  public static readNow(): Promise<void> {
    const read: Promise<void> = this.reading.then(async (): Promise<void> => {
      try {
        await this.read();
      } catch (err) {
        // Never a broken chain, which would stop every read after it.
        logger.warn(err);
      }
    });

    this.reading = read;

    return read;
  }

  /*
   * The key a global probe sends its own telemetry with, while it is on:
   * null while it is off, before the first read, or while its key cannot
   * be sent with.
   */
  public static getIngestionKey(): string | null {
    return this.ingestionKey;
  }

  private static async read(): Promise<void> {
    let ingestionKey: string | null = null;

    try {
      ingestionKey = await SelfMonitoringSettingsReader.readSendingKey();
    } catch (err) {
      if (!this.isReadFailing) {
        logger.warn(
          "Could not read whether OneUptime monitors itself (Admin Dashboard > Settings > Monitor This OneUptime): this process goes on as it was, and reads it again every minute.",
        );
        logger.warn(err);
      }

      this.isReadFailing = true;
      return;
    }

    this.isReadFailing = false;
    this.ingestionKey = ingestionKey;

    await Telemetry.applySelfMonitoring(
      ingestionKey
        ? { endpoint: this.getAppEndpoint(), ingestionKey: ingestionKey }
        : null,
    );
  }
}
