import Redis, { ClientType } from "../../Infrastructure/Redis";
import logger from "../Logger";
import {
  ClickhouseInsertRefusal,
  ClickhouseInsertRefusalCode,
  getClickhouseInsertRefusalCode,
  parseClickhouseInsertRefusal,
  readClickhouseTableName,
} from "../../../Types/AnalyticsDatabase/ClickhouseReplicationHealth";

/*
 * THE INSERTS CLICKHOUSE REFUSED, FOR ONEUPTIME HEALTH TO SAY (#12765).
 *
 * A telemetry writer (TelemetryFanInWriter) gives up at once on an insert
 * ClickHouse refuses for a reason no retry gets past - a read-only table,
 * a full disk, a Keeper out of reach, a password it no longer takes - so
 * the insert backpressure flag (TelemetryInsertBackpressure), which only
 * retried refusals set, never saw them, and OneUptime Health said nothing
 * while no telemetry was saved.
 *
 * So the writer keeps the last such refusal of each table in one Valkey
 * hash, for every pod's doctor to read: the table, its code and when.
 * The doctor says the refusals of the last INSERT_REFUSAL_WINDOW_MS. A
 * writer whose insert into a table it marked goes through again clears the
 * table at once; another writer still refused marks it again within
 * RECORD_INTERVAL_MS.
 *
 * Fire and forget, as the backpressure flag is: never throws, never makes
 * an insert wait, and a Valkey it cannot reach marks nothing.
 */

export const TELEMETRY_INSERT_REFUSALS_KEY: string =
  "oneuptime:telemetry:clickhouse-insert-refusals";

// How long a refusal is said after the last one.
export const INSERT_REFUSAL_WINDOW_MS: number = 10 * 60 * 1000;

/*
 * A writer marks a table's refusal at most this often, however many of its
 * inserts are refused: a write per insert would add load to a Valkey that
 * may be carrying the backlog the refusals leave.
 */
export const RECORD_INTERVAL_MS: number = 10_000;

// A doctor's read waits this long for Valkey at most.
const READ_TIMEOUT_MS: number = 1000;

export default class TelemetryInsertRefusals {
  // When this process last marked each table, by table and code.
  private static lastRecordedAtMs: Map<string, number> = new Map();

  // The tables this process marked, to clear once it inserts into them again.
  private static markedTables: Set<string> = new Set();

  /*
   * An insert into a table that ClickHouse refused. Marks it when the error
   * is one of the refusals OneUptime Health says (ClickhouseInsertRefusalCode),
   * and does nothing for any other error.
   */
  public static record(data: {
    tableName: string;
    error: unknown;
    nowMs?: number | undefined;
  }): void {
    const code: ClickhouseInsertRefusalCode | null =
      getClickhouseInsertRefusalCode(data.error);
    const table: string | null = readClickhouseTableName(data.tableName);

    if (!code || !table) {
      return;
    }

    const now: number = data.nowMs ?? Date.now();
    const recordKey: string = `${table}\u0000${code}`;
    const lastRecordedAt: number | undefined =
      this.lastRecordedAtMs.get(recordKey);

    if (
      lastRecordedAt !== undefined &&
      now - lastRecordedAt < RECORD_INTERVAL_MS
    ) {
      return;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return;
    }

    this.lastRecordedAtMs.set(recordKey, now);
    this.markedTables.add(table);

    Promise.all([
      client.hset(
        TELEMETRY_INSERT_REFUSALS_KEY,
        table,
        JSON.stringify({ code: code, at: new Date(now).toISOString() }),
      ),
      client.pexpire(TELEMETRY_INSERT_REFUSALS_KEY, INSERT_REFUSAL_WINDOW_MS),
    ]).catch((err: unknown) => {
      logger.debug(
        `TelemetryInsertRefusals: could not mark ClickHouse refusing inserts into ${table}: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    });
  }

  /*
   * An insert into a table that went through. Clears the table's refusal
   * when this process marked it; a table it did not mark costs nothing.
   */
  public static clear(tableName: string): void {
    if (!this.markedTables.has(tableName)) {
      return;
    }

    this.markedTables.delete(tableName);

    for (const recordKey of Array.from(this.lastRecordedAtMs.keys())) {
      if (recordKey.startsWith(`${tableName}\u0000`)) {
        this.lastRecordedAtMs.delete(recordKey);
      }
    }

    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return;
    }

    client
      .hdel(TELEMETRY_INSERT_REFUSALS_KEY, tableName)
      .catch((err: unknown) => {
        logger.debug(
          `TelemetryInsertRefusals: could not clear ClickHouse's refusals of inserts into ${tableName}: ${
            err instanceof Error ? err.message : String(err)
          }`,
        );
      });
  }

  /*
   * The refusals of the last INSERT_REFUSAL_WINDOW_MS, newest first; null
   * when Valkey cannot be read, which says nothing either way. An entry
   * that is not one is left out.
   */
  public static async read(
    nowMs?: number | undefined,
  ): Promise<Array<ClickhouseInsertRefusal> | null> {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return null;
    }

    let entries: Record<string, string>;
    let timer: ReturnType<typeof setTimeout> | undefined = undefined;

    try {
      entries = await Promise.race([
        client.hgetall(TELEMETRY_INSERT_REFUSALS_KEY),
        new Promise<never>(
          (_resolve: (value: never) => void, reject: (err: Error) => void) => {
            timer = setTimeout(() => {
              reject(new Error("Valkey did not answer in time"));
            }, READ_TIMEOUT_MS);
            timer.unref?.();
          },
        ),
      ]);
    } catch (err) {
      logger.debug(
        `TelemetryInsertRefusals: could not read ClickHouse's refused inserts: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
      return null;
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
    }

    const now: number = nowMs ?? Date.now();
    const refusals: Array<ClickhouseInsertRefusal> = [];

    for (const [table, raw] of Object.entries(entries || {})) {
      let value: unknown = null;

      try {
        value = JSON.parse(raw);
      } catch {
        continue;
      }

      const refusal: ClickhouseInsertRefusal | null =
        parseClickhouseInsertRefusal({ table: table, value: value });

      if (
        refusal &&
        now - new Date(refusal.at).getTime() <= INSERT_REFUSAL_WINDOW_MS
      ) {
        refusals.push(refusal);
      }
    }

    return refusals.sort(
      (left: ClickhouseInsertRefusal, right: ClickhouseInsertRefusal) => {
        return right.at.localeCompare(left.at);
      },
    );
  }

  // For tests.
  public static reset(): void {
    this.lastRecordedAtMs.clear();
    this.markedTables.clear();
  }
}
