import { ClickhouseAppInstance } from "../../Infrastructure/ClickhouseDatabase";
import JobDataRedis from "../../Infrastructure/JobDataRedis";
import PostgresAppInstance from "../../Infrastructure/PostgresDatabase";
import Redis, { ClientType } from "../../Infrastructure/Redis";
import logger from "../Logger";
import {
  CLOCK_READ_TIMEOUT_MS,
  CLOCK_SOURCE_NAMES,
  ClockReading,
  ClockSource,
} from "../../../Types/InstallationHealth/ClockSkew";

/*
 * Each datastore's clock against this app's, for OneUptime Health's
 * clock-skew finding (#12781, Types/InstallationHealth/ClockSkew): one query
 * each - PostgreSQL's clock_timestamp(), ClickHouse's now64(3), Valkey's
 * TIME, and the queue Valkey's when it is separate - all at once, each timed
 * and taken to be read halfway through its round trip, and given up after
 * CLOCK_READ_TIMEOUT_MS. A datastore that is not connected is not read (its
 * own finding says so), and one that does not answer is left out; neither
 * is ever taken for a clock that agrees.
 */

// A datastore's clock, in milliseconds since the epoch; null when it is not connected.
export type ClockReader = () => Promise<number | null>;

export interface ClockReadingsOptions {
  /*
   * The datastores to read: those OneUptime Health found answering, so one
   * that does not is never asked (its own finding says why). Every one when
   * left out.
   */
  sources?: ReadonlyArray<ClockSource> | undefined;
  readers?: Partial<Record<ClockSource, ClockReader>> | undefined;
  // This app's clock.
  now?: (() => number) | undefined;
  timeoutMs?: number | undefined;
}

const readNumber: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  const parsed: number =
    typeof value === "number" ? value : Number(String(value ?? ""));

  return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
};

// Valkey's TIME: seconds and microseconds.
const readValkeyTime: (client: ClientType) => Promise<number | null> = async (
  client: ClientType,
): Promise<number | null> => {
  const time: Array<unknown> = (await client.time()) as Array<unknown>;
  const seconds: number | null = readNumber(time?.[0]);
  const microseconds: number = Number(time?.[1]);

  return seconds === null || !Number.isFinite(microseconds)
    ? null
    : seconds * 1000 + Math.floor(microseconds / 1000);
};

export const DEFAULT_CLOCK_READERS: Record<ClockSource, ClockReader> = {
  [ClockSource.Postgres]: async (): Promise<number | null> => {
    const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
      PostgresAppInstance.getDataSource();

    if (!dataSource || !PostgresAppInstance.isConnected()) {
      return null;
    }

    // clock_timestamp(), not now(): now() is when the transaction began.
    const rows: Array<{ ms?: unknown }> = await dataSource.query(
      "SELECT (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::float8 AS ms",
    );

    return readNumber(rows?.[0]?.ms);
  },
  [ClockSource.Clickhouse]: async (): Promise<number | null> => {
    const client: ReturnType<typeof ClickhouseAppInstance.getDataSource> =
      ClickhouseAppInstance.getDataSource();

    if (!client) {
      return null;
    }

    const rows: Array<{ ms?: unknown }> = (await (
      await client.query({
        query: "SELECT toUnixTimestamp64Milli(now64(3)) AS ms",
        format: "JSONEachRow",
      })
    ).json()) as Array<{ ms?: unknown }>;

    return readNumber(rows?.[0]?.ms);
  },
  [ClockSource.Valkey]: async (): Promise<number | null> => {
    const client: ClientType | null = Redis.isConnected()
      ? Redis.getClient()
      : null;

    return client ? readValkeyTime(client) : null;
  },
  [ClockSource.QueueValkey]: async (): Promise<number | null> => {
    const client: ClientType | null = JobDataRedis.isQueueValkeySeparate()
      ? JobDataRedis.getConnectedClient()
      : null;

    return client ? readValkeyTime(client) : null;
  },
};

const TIMED_OUT: unique symbol = Symbol("timed out");

/*
 * One datastore's clock against this app's, or null when it is not
 * connected, did not answer in time, or answered with no time.
 */
export async function readClock(data: {
  source: ClockSource;
  read: ClockReader;
  now: () => number;
  timeoutMs: number;
}): Promise<ClockReading | null> {
  const timeout: { timer: ReturnType<typeof setTimeout> | null } = {
    timer: null,
  };

  try {
    const sentAt: number = data.now();
    const answer: number | null | typeof TIMED_OUT = await Promise.race([
      data.read(),
      new Promise<typeof TIMED_OUT>(
        (resolve: (value: typeof TIMED_OUT) => void): void => {
          timeout.timer = setTimeout((): void => {
            resolve(TIMED_OUT);
          }, data.timeoutMs);
          timeout.timer.unref?.();
        },
      ),
    ]);
    const receivedAt: number = data.now();

    if (answer === TIMED_OUT) {
      logger.warn(
        `AdminHealth: ${CLOCK_SOURCE_NAMES[data.source]} did not tell its time within ${data.timeoutMs} ms, so its clock is not compared.`,
      );
      return null;
    }

    if (answer === null) {
      return null;
    }

    const roundTripMs: number = Math.max(0, receivedAt - sentAt);

    return {
      source: data.source,
      offsetMs: Math.round(answer - (sentAt + roundTripMs / 2)),
      roundTripMs: roundTripMs,
    };
  } catch (err) {
    logger.error(
      `AdminHealth: could not read ${CLOCK_SOURCE_NAMES[data.source]}'s clock, so it is not compared.`,
    );
    logger.error(err);
    return null;
  } finally {
    if (timeout.timer) {
      clearTimeout(timeout.timer);
    }
  }
}

// Every connected datastore's clock against this app's, read all at once.
export async function readClockReadings(
  options: ClockReadingsOptions = {},
): Promise<Array<ClockReading>> {
  const readers: Record<ClockSource, ClockReader> = {
    ...DEFAULT_CLOCK_READERS,
    ...(options.readers || {}),
  };
  const now: () => number =
    options.now ||
    ((): number => {
      return Date.now();
    });

  const sources: ReadonlyArray<ClockSource> =
    options.sources || Object.values(ClockSource);

  const readings: Array<ClockReading | null> = await Promise.all(
    sources.map((source: ClockSource): Promise<ClockReading | null> => {
      return readClock({
        source: source,
        read: readers[source],
        now: now,
        timeoutMs: options.timeoutMs ?? CLOCK_READ_TIMEOUT_MS,
      });
    }),
  );

  return readings.filter(
    (reading: ClockReading | null): reading is ClockReading => {
      return reading !== null;
    },
  );
}
