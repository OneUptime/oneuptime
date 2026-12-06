import { IsBillingEnabled } from "../../EnvironmentConfig";
import { ClickhouseAppInstance } from "../../Infrastructure/ClickhouseDatabase";
import Redis from "../../Infrastructure/Redis";
import InstanceHealthFindingPeriodService from "../../Services/InstanceHealthFindingPeriodService";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import TelemetryInsertBackpressure from "../Telemetry/TelemetryInsertBackpressure";
import { InstallationHealthHistoryPeriod } from "../../../Types/InstallationHealth/InstallationHealthHistory";
import {
  NO_SERVER_IMPACT,
  ProjectServerImpactAnswer,
  SERVER_IMPACT_READ_AGAIN_SHOWN_MS,
} from "../../../Types/ServerSending/ProjectServerImpact";
import ProjectServerImpactFindings from "../../../Types/ServerSending/ProjectServerImpactFindings";

/*
 * WHETHER THIS SERVER IS BEHIND IN A WAY A PROJECT'S MEMBERS NOTICE
 * (Types/ServerSending/ProjectServerImpact, #12798).
 *
 * The record of OneUptime Health's findings (the periods still open), and
 * what this process sees now: whether ClickHouse answers a ping, and
 * whether a telemetry writer had an insert pushed back in the last two
 * minutes (TelemetryInsertBackpressure). ProjectServerImpactFindings
 * makes the answer of them.
 *
 * The answer is the same for every project, so it is read at most every
 * five seconds, whoever asks, and every request meanwhile gets it: a page
 * that shows it asks every five seconds. Never on OneUptime Cloud.
 */

// How long a ping of ClickHouse may take before it is taken as no answer.
export const CLICKHOUSE_PING_TIMEOUT_MS: number = 3000;

// At most this many periods are read: far more than are ever open at once.
const PERIODS_READ_LIMIT: number = 500;

export default class ProjectServerImpactReader {
  private static answer: {
    value: ProjectServerImpactAnswer;
    readAtMs: number;
  } | null = null;

  private static reading: Promise<ProjectServerImpactAnswer> | null = null;

  // Since when this process found ClickHouse not answering; null while it answers.
  private static clickhouseDownSince: Date | null = null;

  // Since when this process found inserts pushed back; null while they are not.
  private static insertBackpressureSince: Date | null = null;

  @CaptureSpan()
  public static async read(): Promise<ProjectServerImpactAnswer> {
    if (IsBillingEnabled) {
      return { ...NO_SERVER_IMPACT };
    }

    if (
      this.answer &&
      Date.now() - this.answer.readAtMs < SERVER_IMPACT_READ_AGAIN_SHOWN_MS
    ) {
      return this.answer.value;
    }

    const reading: Promise<ProjectServerImpactAnswer> =
      this.reading || this.startReading();

    return await reading;
  }

  // Forgets what was read and seen, for the tests.
  public static reset(): void {
    this.answer = null;
    this.reading = null;
    this.clickhouseDownSince = null;
    this.insertBackpressureSince = null;
  }

  // One read at a time, whoever asks meanwhile gets its answer.
  private static startReading(): Promise<ProjectServerImpactAnswer> {
    const reading: Promise<ProjectServerImpactAnswer> = this.readNow()
      .catch((): ProjectServerImpactAnswer => {
        return { ...NO_SERVER_IMPACT };
      })
      .then((value: ProjectServerImpactAnswer): ProjectServerImpactAnswer => {
        this.answer = { value: value, readAtMs: Date.now() };

        if (this.reading === reading) {
          this.reading = null;
        }

        return value;
      });

    this.reading = reading;

    return reading;
  }

  private static async readNow(): Promise<ProjectServerImpactAnswer> {
    const [periods, isClickhouseAnswering, isInsertBackpressured]: [
      Array<InstallationHealthHistoryPeriod>,
      boolean,
      boolean | null,
    ] = await Promise.all([
      this.readPeriods(),
      this.isClickhouseAnswering(),
      this.isInsertBackpressured(),
    ]);

    const now: Date = new Date();

    this.clickhouseDownSince = isClickhouseAnswering
      ? null
      : this.clickhouseDownSince || now;

    if (isInsertBackpressured !== null) {
      this.insertBackpressureSince = isInsertBackpressured
        ? this.insertBackpressureSince || now
        : null;
    }

    return ProjectServerImpactFindings.getAnswer({
      periods: periods,
      live: {
        clickhouseDownSince: this.clickhouseDownSince,
        // Not known while Valkey is not: the record's finding then says.
        insertBackpressureSince:
          isInsertBackpressured === null
            ? undefined
            : this.insertBackpressureSince,
      },
      now: now,
    });
  }

  // The periods open now; none when the record cannot be read.
  private static async readPeriods(): Promise<
    Array<InstallationHealthHistoryPeriod>
  > {
    try {
      return await InstanceHealthFindingPeriodService.readPeriods({
        from: new Date(),
        limit: PERIODS_READ_LIMIT,
      });
    } catch (err) {
      logger.debug(
        `ProjectServerImpactReader: could not read OneUptime Health's record: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
      return [];
    }
  }

  // Whether ClickHouse answers this process's ping in time.
  private static async isClickhouseAnswering(): Promise<boolean> {
    const client: ReturnType<typeof ClickhouseAppInstance.getDataSource> =
      ClickhouseAppInstance.getDataSource();

    if (!client) {
      return false;
    }

    let timer: ReturnType<typeof setTimeout> | null = null;

    try {
      return await Promise.race([
        client
          .ping()
          .then((result: { success: boolean }): boolean => {
            return Boolean(result?.success);
          })
          .catch((): boolean => {
            return false;
          }),
        new Promise<boolean>((resolve: (value: boolean) => void): void => {
          timer = setTimeout((): void => {
            resolve(false);
          }, CLICKHOUSE_PING_TIMEOUT_MS);
        }),
      ]);
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
    }
  }

  // Whether inserts were pushed back lately; null while Valkey cannot say.
  private static async isInsertBackpressured(): Promise<boolean | null> {
    if (!Redis.isConnected()) {
      return null;
    }

    return await TelemetryInsertBackpressure.isActive();
  }
}
