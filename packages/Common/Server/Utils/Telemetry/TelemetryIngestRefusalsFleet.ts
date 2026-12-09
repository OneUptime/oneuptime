import os from "os";
import Redis from "../../Infrastructure/Redis";
import logger from "../Logger";
import TelemetryIngestRefusalsUtil, {
  TelemetryIngestRefusalsSnapshot,
} from "../../../Types/Telemetry/TelemetryIngestRefusals";

/*
 * WHAT EACH PROCESS THAT TAKES TELEMETRY REFUSES, WHERE ONEUPTIME HEALTH CAN
 * READ IT (#12764).
 *
 * TelemetryIngestShedding decides in each process that takes telemetry what
 * it refuses, from its own read of the telemetry queue every ten seconds.
 * After each read, a process that refuses anything writes what to Valkey
 * (the main one, as ProbeSchedulingFleetMetrics does), and one that refuses
 * nothing any more takes back what it wrote:
 *
 *   - its snapshot under its own key, which Valkey drops a minute after it
 *     was last written (TELEMETRY_INGEST_REFUSALS_TTL_MS): as long as the
 *     process itself goes on deciding by one read. A process that stops
 *     receiving, or stops, drops out on Valkey's clock, never on a process's
 *     own: one whose clock is off is neither dropped early nor kept late;
 *   - its name in one set, so a reader finds the keys without a scan.
 *
 * A process that refuses nothing writes nothing, so a healthy install adds
 * no writes. Writing never throws and never holds up a request: what a
 * process fails to write is written at its next read, and what it fails to
 * take back is gone within the minute.
 *
 * OneUptime Health reads every process's (readSnapshots) and adds them up
 * (TelemetryIngestRefusalsUtil.merge, InstanceHealth/TelemetryIngestRefusalsReader).
 */

export const TELEMETRY_INGEST_REFUSALS_KEY_PREFIX: string =
  "telemetry-ingest-refusals:process:";
export const TELEMETRY_INGEST_REFUSALS_INDEX_KEY: string =
  "telemetry-ingest-refusals:processes";

/*
 * How long a process's snapshot counts after it was written: what
 * TelemetryIngestShedding's STALE_AFTER_MS lets the process itself decide by
 * one read (a test holds the two together).
 */
export const TELEMETRY_INGEST_REFUSALS_TTL_MS: number = 60 * 1000;

// The set outlives any snapshot; each write renews it.
const INDEX_TTL_SECONDS: number = 10 * 60;

// What a process writes: its snapshot, but for its name, which is added here.
export type TelemetryIngestRefusalsWrite = Omit<
  TelemetryIngestRefusalsSnapshot,
  "process"
>;

// The slice of the Valkey client this needs; injectable for tests.
export interface TelemetryIngestRefusalsClient {
  set(
    key: string,
    value: string,
    mode: "PX",
    milliseconds: number,
  ): Promise<unknown>;
  del(...keys: Array<string>): Promise<unknown>;
  sadd(key: string, ...members: Array<string>): Promise<unknown>;
  srem(key: string, ...members: Array<string>): Promise<unknown>;
  smembers(key: string): Promise<Array<string>>;
  mget(...keys: Array<string>): Promise<Array<string | null>>;
  expire(key: string, seconds: number): Promise<unknown>;
}

export class TelemetryIngestRefusalsFleet {
  // Whether this process's snapshot may be in Valkey: it took nothing back since it last wrote.
  private hasWritten: boolean = false;

  public constructor(
    private readonly client: () => TelemetryIngestRefusalsClient | null = (): TelemetryIngestRefusalsClient | null => {
      return Redis.isConnected()
        ? (Redis.getClient() as unknown as TelemetryIngestRefusalsClient | null)
        : null;
    },
    private readonly processName: string = `${os.hostname()}:${process.pid}`,
  ) {}

  public getProcessName(): string {
    return this.processName;
  }

  /*
   * After each read of the queue: what this process refuses, written while
   * it refuses anything, and taken back once it refuses nothing. Never
   * throws.
   */
  public async publish(snapshot: TelemetryIngestRefusalsWrite): Promise<void> {
    const isRefusing: boolean =
      snapshot.isRefusingAll || snapshot.projects.length > 0;

    if (!isRefusing && !this.hasWritten) {
      return;
    }

    try {
      const client: TelemetryIngestRefusalsClient | null = this.client();

      if (!client) {
        return;
      }

      const key: string = `${TELEMETRY_INGEST_REFUSALS_KEY_PREFIX}${this.processName}`;

      if (isRefusing) {
        const written: TelemetryIngestRefusalsSnapshot = {
          ...snapshot,
          process: this.processName,
        };

        await client.set(
          key,
          JSON.stringify(written),
          "PX",
          TELEMETRY_INGEST_REFUSALS_TTL_MS,
        );
        this.hasWritten = true;
        await client.sadd(
          TELEMETRY_INGEST_REFUSALS_INDEX_KEY,
          this.processName,
        );
        await client.expire(
          TELEMETRY_INGEST_REFUSALS_INDEX_KEY,
          INDEX_TTL_SECONDS,
        );
        return;
      }

      await client.del(key);
      this.hasWritten = false;
      await client.srem(TELEMETRY_INGEST_REFUSALS_INDEX_KEY, this.processName);
    } catch (error) {
      logger.debug(
        "TelemetryIngestRefusalsFleet: could not write what this process refuses; it is written at its next read of the queue.",
      );
      logger.debug(error);
    }
  }

  /*
   * What every process that refuses anything wrote in the last minute,
   * each read strictly. The names of processes whose snapshot Valkey has
   * dropped are taken out of the set as they are found. Throws when Valkey
   * cannot be read, so the reader says it could not check.
   */
  public async readSnapshots(): Promise<
    Array<TelemetryIngestRefusalsSnapshot>
  > {
    const client: TelemetryIngestRefusalsClient | null = this.client();

    if (!client) {
      throw new Error("Valkey is not connected.");
    }

    const processes: Array<string> =
      (await client.smembers(TELEMETRY_INGEST_REFUSALS_INDEX_KEY)) || [];

    if (processes.length === 0) {
      return [];
    }

    const values: Array<string | null> =
      (await client.mget(
        ...processes.map((name: string): string => {
          return `${TELEMETRY_INGEST_REFUSALS_KEY_PREFIX}${name}`;
        }),
      )) || [];

    const snapshots: Array<TelemetryIngestRefusalsSnapshot> = [];
    const dropped: Array<string> = [];

    processes.forEach((name: string, index: number): void => {
      const value: string | null | undefined = values[index];

      if (value === null || value === undefined) {
        dropped.push(name);
        return;
      }

      const snapshot: TelemetryIngestRefusalsSnapshot | null =
        TelemetryIngestRefusalsUtil.parseSnapshot(value);

      if (
        snapshot &&
        TelemetryIngestRefusalsUtil.isRefusingAnything(snapshot)
      ) {
        snapshots.push(snapshot);
      }
    });

    if (dropped.length > 0) {
      await client
        .srem(TELEMETRY_INGEST_REFUSALS_INDEX_KEY, ...dropped)
        .catch((): void => {
          // Taken out at the next read.
        });
    }

    return snapshots;
  }
}

export default new TelemetryIngestRefusalsFleet();
