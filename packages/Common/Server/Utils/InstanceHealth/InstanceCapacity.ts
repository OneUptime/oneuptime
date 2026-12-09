import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import Probe, {
  ProbeConnectionStatus,
} from "../../../Models/DatabaseModels/Probe";
import PostgresAppInstance from "../../Infrastructure/PostgresDatabase";
import Queue, { QueueName } from "../../Infrastructure/Queue";
import Redis from "../../Infrastructure/Redis";
import GlobalConfigService from "../../Services/GlobalConfigService";
import WorkerQueues from "../../Infrastructure/WorkerQueues";
import MonitorProbeService from "../../Services/MonitorProbeService";
import ProbeService from "../../Services/ProbeService";
import {
  ClickhouseDiskSnapshot,
  getClickhouseDiskSnapshots,
} from "../AnalyticsDatabase/ClickhouseCapacity";
import logger from "../Logger";
import { readTelemetryIngestSheddingSettingsFromEnv } from "../Telemetry/TelemetryIngestShedding";
import { getRecentShedCount } from "../Telemetry/TelemetryWriterShedMetrics";
import {
  ClickhouseDiskForecastReads,
  ClickhouseDiskOutlook,
  getClickhouseDiskOutlooks,
  readClickhouseDiskForecastReads,
} from "./ClickhouseDiskForecasts";
import {
  getQueueRedisInfoSnapshot,
  getRedisInfoSnapshot,
  RedisInfoSnapshot,
} from "./RedisHealth";
import {
  PostgresConnectionCounts,
  PostgresQuery,
  readPostgresConnectionCounts,
  readPostgresDatabasesSize,
  readPostgresWalSize,
} from "./PostgresReadings";
import {
  getPostgresDiskUsedBytes,
  InstallationHealthPostgresVolume,
  readPostgresVolume,
} from "../../../Types/InstallationHealth/PostgresDisk";
import { readPgBouncerPoolsReading } from "./PgBouncerPools";
import {
  InstanceCapacityPgBouncerReading,
  isPostgresBehindPgBouncer,
} from "../../../Types/InstanceCapacity/PgBouncerPools";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import { getClickhouseDiskScope } from "../../../Types/InstanceCapacity/InstanceCapacityForecast";
import {
  CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT,
  INSTANCE_CAPACITY_QUEUES,
  InstanceCapacityClickhouseDiskReading,
  InstanceCapacityClickhouseDiskSettings,
  InstanceCapacityFacts,
  InstanceCapacityPostgresDiskReading,
  InstanceCapacityPostgresReading,
  InstanceCapacityProbeReading,
  InstanceCapacityQueueReading,
  InstanceCapacityValkey,
  InstanceCapacityValkeyReading,
  PROBE_MONITOR_LATE_AFTER_MS,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import ObjectID from "../../../Types/ObjectID";
import { getServerInstallKind } from "../ServerSetup/ServerInstallKind";
import { readQueueJobsRunBy } from "../../../Types/InstanceCapacity/QueueWait";
import {
  QUEUES_WITH_JOB_READY_AT,
  readQueueJobReadyAt,
} from "../../../Types/Queue/QueueJobReadyAt";

/*
 * WHAT THE SERVER READS TO SAY WHAT IT IS ABOUT TO RUN OUT OF
 * (Types/InstanceCapacity holds the rules and the words).
 *
 * Each reading is cheap and bounded, so the Workers' capacity job can take
 * them every five minutes and OneUptime Health > Capacity on each look:
 *
 *   - Valkey: one INFO of each Valkey the server uses (RedisHealth);
 *   - the queues: per queue, the id of its oldest waiting job - the tail of
 *     BullMQ's wait list, where a worker takes its next job, and the head
 *     of its prioritized set - and three fields of that job's hash, never
 *     its data, which for telemetry is the whole batch. A new record's
 *     follow-up job's small data is read too: it says when the job was
 *     made ready (QueueJobReadyAt, #13072);
 *   - PostgreSQL: one aggregate over pg_stat_database and pg_settings
 *     (PostgresReadings); behind PgBouncer, SHOW POOLS twice a second
 *     apart and SHOW DATABASES on its console (PgBouncerPools, #12913);
 *   - ClickHouse's disks: one read of system.disks on every replica
 *     (getClickhouseDiskSnapshots), and the ClickHouse page's settings
 *     for them from the server's one GlobalConfig row; and when each
 *     fills, from one grouped read of system.parts and the disks' hourly
 *     samples (ClickhouseDiskForecasts, #12799);
 *   - the global probes: their rows, then one count a connected probe over
 *     the claim's own index (MonitorProbeService.countMonitorProbesLate).
 *
 * Every read fails open: a datastore that does not answer, or not within
 * READ_TIMEOUT_MS, is "could not be read" (null), never an empty answer
 * and never a thrown error, so the checks say Unknown rather than raise a
 * false alarm or clear a real one. BullMQ's connection retries a command
 * for as long as Valkey is away (maxRetriesPerRequest: null), so the
 * queues are read only while it is ready, and every read is raced against
 * the timeout as well.
 */

export const READ_TIMEOUT_MS: number = 10 * 1000;

// The fields of a waiting job's hash its wait is worked out from.
export interface WaitingJobFields {
  timestamp: string | null;
  opts: string | null;
  processedOn: string | null;
  // Its data, read only for a queue whose jobs say when they were made ready.
  data?: string | null | undefined;
}

/*
 * The slice of a BullMQ Queue a queue's oldest wait is read through: the
 * ids at the ends of its waiting sets, and its connection for the job's
 * hash. Its own type, so the tests can hand a queue of their own.
 */
export interface WaitingJobsQueue {
  getRanges: (
    types: Array<"waiting" | "prioritized">,
    start?: number,
    end?: number,
    asc?: boolean,
  ) => Promise<Array<string>>;
  toKey: (type: string) => string;
  client: Promise<{
    hmget: (
      key: string,
      ...fields: Array<string>
    ) => Promise<Array<string | null>>;
  }>;
}

// `read`, or an error once it has taken `READ_TIMEOUT_MS`.
export async function withReadTimeout<T>(
  what: string,
  read: () => Promise<T>,
  timeoutMs: number = READ_TIMEOUT_MS,
): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | null = null;

  try {
    return await Promise.race([
      read(),
      new Promise<T>(
        (_resolve: (value: T) => void, reject: (error: Error) => void) => {
          timer = setTimeout(() => {
            reject(
              new Error(`${what} did not answer within ${timeoutMs}\u00A0ms.`),
            );
          }, timeoutMs);
          timer.unref?.();
        },
      ),
    ]);
  } finally {
    if (timer) {
      clearTimeout(timer);
    }
  }
}

/*
 * When a waiting job could first have run, in milliseconds since the epoch,
 * or null when its hash is gone. A job added with a delay, a cron's next
 * run among them, waits from when its delay ran out: BullMQ zeroes the
 * hash's own delay once it moves the job to the wait list, so it is read
 * from the job's options, which keep it. A job made ready before its delay
 * ran out, or after a delay that was put back, says when in its data - a
 * new record's follow-up job, promoted once its first steps are done
 * (QueueJobReadyAt, #13072) - and waits from then. A job back in the queue
 * after a failed or stalled attempt waits from that attempt at the
 * earliest.
 */
export function getWaitingSinceMs(fields: WaitingJobFields): number | null {
  const timestamp: number = Number(fields.timestamp);

  if (!fields.timestamp || !Number.isFinite(timestamp) || timestamp <= 0) {
    return null;
  }

  const processedOn: number = Number(fields.processedOn);
  const attemptedAt: number =
    fields.processedOn && Number.isFinite(processedOn) ? processedOn : 0;
  const readyAt: number | null = readQueueJobReadyAt(fields.data);

  if (readyAt !== null) {
    return Math.max(readyAt, attemptedAt);
  }

  let delay: number = 0;

  if (fields.opts) {
    try {
      const opts: unknown = JSON.parse(fields.opts);
      const optionDelay: number = Number(
        opts && typeof opts === "object"
          ? (opts as Record<string, unknown>)["delay"]
          : 0,
      );

      delay = Number.isFinite(optionDelay) && optionDelay > 0 ? optionDelay : 0;
    } catch {
      delay = 0;
    }
  }

  return Math.max(timestamp + delay, attemptedAt);
}

/*
 * How long a queue's oldest waiting job has waited, in milliseconds: 0 when
 * none waits. Null when its jobs left the queue between the two reads,
 * twice: a queue that busy is read again on the next look, rather than
 * said to have nothing waiting. `readsReadyAt` for a queue whose jobs say
 * when they were made ready (QUEUES_WITH_JOB_READY_AT): their data is read
 * as well.
 */
export async function readOldestWaitingMs(
  queue: WaitingJobsQueue,
  nowMs: number,
  options: { readsReadyAt?: boolean | undefined } = {},
): Promise<number | null> {
  const fields: Array<string> = [
    "timestamp",
    "opts",
    "processedOn",
    ...(options.readsReadyAt ? ["data"] : []),
  ];

  for (let attempt: number = 0; attempt < 2; attempt++) {
    // The tail of the wait list and the head of the prioritized set.
    const jobIds: Array<string> = await queue.getRanges(
      ["waiting", "prioritized"],
      0,
      0,
      true,
    );

    if (jobIds.length === 0) {
      return 0;
    }

    const client: Awaited<WaitingJobsQueue["client"]> = await queue.client;
    let oldestSinceMs: number | null = null;

    for (const jobId of jobIds) {
      const [timestamp, opts, processedOn, data]: Array<string | null> =
        await client.hmget(queue.toKey(jobId), ...fields);
      const sinceMs: number | null = getWaitingSinceMs({
        timestamp: timestamp ?? null,
        opts: opts ?? null,
        processedOn: processedOn ?? null,
        data: data ?? null,
      });

      if (
        sinceMs !== null &&
        (oldestSinceMs === null || sinceMs < oldestSinceMs)
      ) {
        oldestSinceMs = sinceMs;
      }
    }

    if (oldestSinceMs !== null) {
      return Math.max(0, nowMs - oldestSinceMs);
    }
  }

  return null;
}

// Whether the Valkey the queues live in answers now.
const isQueueValkeyReady: () => boolean = (): boolean => {
  if (!Redis.isQueueValkeySeparate()) {
    return Redis.isConnected();
  }

  const client: ReturnType<typeof Redis.getBullMqClient> =
    Redis.getBullMqClient();

  return Boolean(client) && client?.status === "ready";
};

// The QueueName a capacity queue names, or null for one this build lacks.
const toQueueName: (name: string) => QueueName | null = (
  name: string,
): QueueName | null => {
  return (Object.values(QueueName) as Array<string>).includes(name)
    ? (name as QueueName)
    : null;
};

/*
 * How long the oldest job of each queue the workers drain has waited: the
 * Capacity check's queues, or those named - OneUptime Health's doctor
 * reads every queue (#12931).
 */
export async function readQueueWaits(
  nowMs: number = Date.now(),
  queueNames: ReadonlyArray<string> = INSTANCE_CAPACITY_QUEUES,
): Promise<Array<InstanceCapacityQueueReading>> {
  const isReady: boolean = isQueueValkeyReady();

  return await Promise.all(
    queueNames.map(
      async (name: string): Promise<InstanceCapacityQueueReading> => {
        const queueName: QueueName | null = toQueueName(name);

        if (!isReady || !queueName) {
          return { queue: name, oldestWaitingMs: null };
        }

        try {
          return {
            queue: name,
            oldestWaitingMs: await withReadTimeout(
              `The ${name} queue`,
              (): Promise<number | null> => {
                return readOldestWaitingMs(
                  Queue.getQueue(queueName) as unknown as WaitingJobsQueue,
                  nowMs,
                  {
                    readsReadyAt: QUEUES_WITH_JOB_READY_AT.includes(queueName),
                  },
                );
              },
            ),
          };
        } catch (err) {
          logger.warn(
            `InstanceCapacity: could not read how long the ${name} queue's oldest job has waited.`,
          );
          logger.warn(err);
          return { queue: name, oldestWaitingMs: null };
        }
      },
    ),
  );
}

const toValkeyReading: (
  instance: InstanceCapacityValkey,
  snapshot: RedisInfoSnapshot | null,
) => InstanceCapacityValkeyReading = (
  instance: InstanceCapacityValkey,
  snapshot: RedisInfoSnapshot | null,
): InstanceCapacityValkeyReading => {
  return {
    instance: instance,
    usedBytes: snapshot ? snapshot.usedMemoryInBytes : null,
    maxBytes: snapshot ? snapshot.maxMemoryInBytes : null,
  };
};

const readValkeySnapshot: (
  what: string,
  read: () => Promise<RedisInfoSnapshot | null>,
) => Promise<RedisInfoSnapshot | null> = async (
  what: string,
  read: () => Promise<RedisInfoSnapshot | null>,
): Promise<RedisInfoSnapshot | null> => {
  try {
    return await withReadTimeout(what, read);
  } catch (err) {
    logger.warn(`InstanceCapacity: could not read ${what}'s memory.`);
    logger.warn(err);
    return null;
  }
};

/*
 * The memory of every Valkey the server uses: its own and, where the queues
 * live apart (VALKEY_QUEUE_HOST), theirs. One that does not answer is read
 * as such, so the check never calls the Valkey it could not see healthy.
 */
export async function readValkeyMemory(): Promise<
  Array<InstanceCapacityValkeyReading>
> {
  const readings: Array<Promise<InstanceCapacityValkeyReading>> = [
    readValkeySnapshot("Valkey", (): Promise<RedisInfoSnapshot | null> => {
      return getRedisInfoSnapshot();
    }).then((snapshot: RedisInfoSnapshot | null) => {
      return toValkeyReading(InstanceCapacityValkey.Valkey, snapshot);
    }),
  ];

  if (Redis.isQueueValkeySeparate()) {
    readings.push(
      readValkeySnapshot(
        "Queue Valkey",
        (): Promise<RedisInfoSnapshot | null> => {
          return getQueueRedisInfoSnapshot();
        },
      ).then((snapshot: RedisInfoSnapshot | null) => {
        return toValkeyReading(InstanceCapacityValkey.QueueValkey, snapshot);
      }),
    );
  }

  return await Promise.all(readings);
}

/*
 * PostgreSQL's connections in use against what OneUptime's role can open,
 * as the doctor, the master admins' alerts and the Enterprise check count
 * them (PostgresReadings, #12770): every role's backends, against
 * max_connections less the slots reserved for superusers.
 */
export async function readPostgresConnections(): Promise<InstanceCapacityPostgresReading | null> {
  try {
    const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
      PostgresAppInstance.getDataSource();

    if (!dataSource || !dataSource.isInitialized) {
      return null;
    }

    const counts: PostgresConnectionCounts = await withReadTimeout(
      "PostgreSQL",
      (): Promise<PostgresConnectionCounts> => {
        return readPostgresConnectionCounts((sql: string): Promise<unknown> => {
          return dataSource.query(sql);
        });
      },
    );

    const inUse: number | null = counts.backends;
    const max: number | null = counts.usableConnections;

    if (inUse === null || max === null || inUse < 0 || max <= 0) {
      return null;
    }

    return { inUse: inUse, max: max };
  } catch (err) {
    logger.warn(
      "InstanceCapacity: could not read PostgreSQL's connections in use.",
    );
    logger.warn(err);
    return null;
  }
}

/*
 * PostgreSQL's disk (#12766): the size of its volume, as the install tells
 * it (POSTGRES_VOLUME_SIZE_BYTES), and what its databases and WAL take of
 * it, read as the doctor reads them. WAL a role may not read counts as
 * none. A size not told is nothing to measure; null: PostgreSQL could not
 * be read.
 */
export async function readPostgresDisk(
  env: Record<string, string | undefined> = process.env,
): Promise<InstanceCapacityPostgresDiskReading | null> {
  const volume: InstallationHealthPostgresVolume | null =
    readPostgresVolume(env);

  if (!volume) {
    return { totalBytes: null, usedBytes: null };
  }

  try {
    const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
      PostgresAppInstance.getDataSource();

    if (!dataSource || !dataSource.isInitialized) {
      return null;
    }

    const query: PostgresQuery = (sql: string): Promise<unknown> => {
      return dataSource.query(sql);
    };
    const databasesBytes: number | null = await withReadTimeout(
      "PostgreSQL",
      (): Promise<number | null> => {
        return readPostgresDatabasesSize(query);
      },
    );
    const walBytes: number | null = await withReadTimeout(
      "PostgreSQL",
      (): Promise<number | null> => {
        return readPostgresWalSize(query);
      },
    ).catch((): null => {
      return null;
    });

    return {
      totalBytes: volume.sizeBytes,
      usedBytes: getPostgresDiskUsedBytes({
        ...volume,
        databasesBytes: databasesBytes,
        walBytes: walBytes,
      }),
      source: volume.source,
    };
  } catch (err) {
    logger.warn("InstanceCapacity: could not read PostgreSQL's disk.");
    logger.warn(err);
    return null;
  }
}

/*
 * PgBouncer's pools, where OneUptime reaches PostgreSQL through it
 * (#12913, PgBouncerPools): undefined where it does not, null when
 * PgBouncer could not be read, or not within READ_TIMEOUT_MS.
 */
export async function readPgBouncer(
  env: Record<string, string | undefined> = process.env,
): Promise<InstanceCapacityPgBouncerReading | null | undefined> {
  if (!isPostgresBehindPgBouncer(env)) {
    return undefined;
  }

  try {
    return await withReadTimeout(
      "PgBouncer",
      (): Promise<InstanceCapacityPgBouncerReading | null | undefined> => {
        return readPgBouncerPoolsReading({ env: env });
      },
    );
  } catch (err) {
    logger.warn("InstanceCapacity: could not read PgBouncer's pools.");
    logger.warn(err);
    return null;
  }
}

/*
 * ClickHouse's writable local disks, every shard's and replica's, or null
 * when ClickHouse could not be read: never an empty answer for a
 * ClickHouse that did not answer.
 */
export async function readClickhouseDisks(): Promise<Array<InstanceCapacityClickhouseDiskReading> | null> {
  try {
    const disks: Array<ClickhouseDiskSnapshot> = await withReadTimeout(
      "ClickHouse",
      getClickhouseDiskSnapshots,
    );

    return disks.map(
      (disk: ClickhouseDiskSnapshot): InstanceCapacityClickhouseDiskReading => {
        return {
          host: disk.host,
          diskName: disk.diskName,
          usedBytes: disk.usedInBytes,
          totalBytes: disk.totalInBytes,
        };
      },
    );
  } catch (err) {
    logger.warn("InstanceCapacity: could not read ClickHouse's disks.");
    logger.warn(err);
    return null;
  }
}

/*
 * What the ClickHouse page of OneUptime Health sets for its disk: whether
 * it notifies, on unless turned off, and from what share used. A setting
 * that could not be read is its default: the check still says how full
 * the disk is, and the job, which cannot read its log then either, tells
 * nobody anything.
 */
export async function readClickhouseDiskSettings(): Promise<InstanceCapacityClickhouseDiskSettings> {
  try {
    const config: GlobalConfig | null = await withReadTimeout(
      "The ClickHouse capacity settings",
      (): Promise<GlobalConfig | null> => {
        return GlobalConfigService.findOneById({
          id: ObjectID.getZeroObjectID(),
          select: {
            clickhouseCapacityNotificationEnabled: true,
            clickhouseCapacityNotificationThresholdPercent: true,
          },
          props: { isRoot: true },
        });
      },
    );

    return {
      isNotificationOn: config?.clickhouseCapacityNotificationEnabled !== false,
      nearLimitPercent:
        config?.clickhouseCapacityNotificationThresholdPercent ??
        CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT,
    };
  } catch (err) {
    logger.warn(
      "InstanceCapacity: could not read the ClickHouse capacity settings; the defaults apply.",
    );
    logger.warn(err);
    return {
      isNotificationOn: true,
      nearLimitPercent: CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT,
    };
  }
}

/*
 * Each connected global probe, with its monitors and how many of them are
 * more than PROBE_MONITOR_LATE_AFTER_MS past due, and whether the server
 * has a global probe at all. Global probes are few, so every one is read.
 */
export async function readGlobalProbeBacklog(
  nowMs: number = Date.now(),
): Promise<{
  probes: Array<InstanceCapacityProbeReading> | null;
  hasGlobalProbes: boolean | null;
}> {
  try {
    return await withReadTimeout(
      "The global probes",
      async (): Promise<{
        probes: Array<InstanceCapacityProbeReading>;
        hasGlobalProbes: boolean;
      }> => {
        const probes: Array<Probe> = await ProbeService.findBy({
          query: { isGlobalProbe: true },
          select: { _id: true, name: true, connectionStatus: true },
          skip: 0,
          limit: LIMIT_MAX,
          props: { isRoot: true },
        });

        const connected: Array<Probe> = probes.filter(
          (probe: Probe): boolean => {
            return (
              Boolean(probe.id) &&
              probe.connectionStatus === ProbeConnectionStatus.Connected
            );
          },
        );

        const counts: Map<string, { monitors: number; late: number }> =
          connected.length > 0
            ? await MonitorProbeService.countMonitorProbesLate({
                probeIds: connected.map((probe: Probe): ObjectID => {
                  return probe.id!;
                }),
                lateBefore: new Date(nowMs - PROBE_MONITOR_LATE_AFTER_MS),
              })
            : new Map<string, { monitors: number; late: number }>();

        return {
          hasGlobalProbes: probes.length > 0,
          probes: connected.map(
            (probe: Probe): InstanceCapacityProbeReading => {
              const count: { monitors: number; late: number } = counts.get(
                probe.id!.toString(),
              ) || { monitors: 0, late: 0 };

              return {
                probeId: probe.id!.toString(),
                probeName: (probe.name || "").trim(),
                monitors: count.monitors,
                late: count.late,
              };
            },
          ),
        };
      },
    );
  } catch (err) {
    logger.warn(
      "InstanceCapacity: could not read how far behind the global probes are.",
    );
    logger.warn(err);
    return { probes: null, hasGlobalProbes: null };
  }
}

/*
 * ClickHouse's disks, each with when it fills (#12799): read beside the
 * disks, never in place of them. A disk whose forecast could not be read
 * has none, and is judged by how full it is alone.
 */
export function withClickhouseDiskForecasts(data: {
  disks: Array<InstanceCapacityClickhouseDiskReading>;
  reads: ClickhouseDiskForecastReads | null;
  now: Date;
}): Array<InstanceCapacityClickhouseDiskReading> {
  if (!data.reads || data.disks.length === 0) {
    return data.disks;
  }

  try {
    const outlooks: Map<string, ClickhouseDiskOutlook> =
      getClickhouseDiskOutlooks({
        disks: data.disks.map(
          (
            disk: InstanceCapacityClickhouseDiskReading,
          ): {
            host: string;
            diskName: string;
            usedInBytes: number;
            totalInBytes: number;
          } => {
            return {
              host: disk.host,
              diskName: disk.diskName,
              usedInBytes: Math.min(disk.usedBytes, disk.totalBytes),
              totalInBytes: disk.totalBytes,
            };
          },
        ),
        reads: data.reads,
        now: data.now,
      });

    return data.disks.map(
      (
        disk: InstanceCapacityClickhouseDiskReading,
      ): InstanceCapacityClickhouseDiskReading => {
        const outlook: ClickhouseDiskOutlook | undefined = outlooks.get(
          getClickhouseDiskScope(disk.host, disk.diskName),
        );

        return outlook ? { ...disk, forecast: outlook.forecast } : disk;
      },
    );
  } catch (err) {
    logger.warn("InstanceCapacity: could not forecast ClickHouse's disks.");
    logger.warn(err);
    return data.disks;
  }
}

// What the disks' forecasts are read from, or nothing when that cannot be read.
export async function readClickhouseDiskForecastReadsOrNone(
  nowMs: number,
): Promise<ClickhouseDiskForecastReads | null> {
  try {
    return await readClickhouseDiskForecastReads(new Date(nowMs));
  } catch (err) {
    logger.warn(
      "InstanceCapacity: could not read what ClickHouse's disks are forecast from.",
    );
    logger.warn(err);
    return null;
  }
}

// Whether the telemetry writers turned inserts away in the last minutes.
export async function readTelemetryWriterShedding(): Promise<boolean> {
  try {
    return (await getRecentShedCount()) > 0;
  } catch {
    return false;
  }
}

/*
 * Everything the capacity checks read, each part on its own: one that
 * fails is read as could-not-be-read, and the others still are.
 */
export async function readInstanceCapacityFacts(
  nowMs: number = Date.now(),
): Promise<InstanceCapacityFacts> {
  const [
    valkey,
    queues,
    postgres,
    clickhouseDisks,
    clickhouseDiskSettings,
    probes,
    isTelemetryWriterShedding,
    clickhouseDiskForecastReads,
    postgresDisk,
    pgbouncer,
  ]: [
    Array<InstanceCapacityValkeyReading>,
    Array<InstanceCapacityQueueReading>,
    InstanceCapacityPostgresReading | null,
    Array<InstanceCapacityClickhouseDiskReading> | null,
    InstanceCapacityClickhouseDiskSettings,
    {
      probes: Array<InstanceCapacityProbeReading> | null;
      hasGlobalProbes: boolean | null;
    },
    boolean,
    ClickhouseDiskForecastReads | null,
    InstanceCapacityPostgresDiskReading | null,
    InstanceCapacityPgBouncerReading | null | undefined,
  ] = await Promise.all([
    readValkeyMemory(),
    readQueueWaits(nowMs),
    readPostgresConnections(),
    readClickhouseDisks(),
    readClickhouseDiskSettings(),
    readGlobalProbeBacklog(nowMs),
    readTelemetryWriterShedding(),
    readClickhouseDiskForecastReadsOrNone(nowMs),
    readPostgresDisk(),
    readPgBouncer(),
  ]);

  return {
    valkey: valkey,
    queues: queues,
    postgres: postgres,
    // Behind PgBouncer, its pools, which PostgreSQL connections is judged by (#12913).
    ...(pgbouncer !== undefined ? { pgbouncer: pgbouncer } : {}),
    // PostgreSQL's disk, where the install tells its size (#12766).
    postgresDisk: postgresDisk,
    clickhouseDisks: clickhouseDisks
      ? withClickhouseDiskForecasts({
          disks: clickhouseDisks,
          reads: clickhouseDiskForecastReads,
          now: new Date(nowMs),
        })
      : null,
    clickhouseDiskSettings: clickhouseDiskSettings,
    probes: probes.probes,
    hasGlobalProbes: probes.hasGlobalProbes,
    isTelemetryWriterShedding: isTelemetryWriterShedding,
    valkeyRefusePercent:
      readTelemetryIngestSheddingSettingsFromEnv().valkeyMemoryLimitPercent,
    // Each setting is named in this install's words (#12793).
    installKind: getServerInstallKind(process.env),
    // The workers' in the words of who runs the jobs (#12931).
    queueJobsRunBy: readQueueJobsRunBy(process.env),
    // The critical queues' in the critical workers' words (#12914).
    criticalWorkerQueues: WorkerQueues.getCriticalWorkerQueues(),
  };
}
