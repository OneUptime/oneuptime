import Queue, { QueueName } from "./Queue";
import { getQueueStateKey } from "./QueueHandover";
import Redis from "./Redis";
import logger from "../Utils/Logger";

/*
 * WHETHER ANYTHING WORKS A QUEUE (#12927).
 *
 * Sometimes no server takes jobs from the queues: the app runs with
 * DISABLE_QUEUE_WORKERS=true and no worker container or pod runs, or the
 * worker pods crash-loop while the app pods keep serving. Then every
 * scheduled job stops - on-call paging, escalations, heartbeat checks,
 * notifications - and the queues look calm: BullMQ moves a scheduled job's
 * run from its delayed set to its wait list only when a worker asks for a
 * job, so with no worker a scheduled-job queue never shows anything
 * waiting. Two facts per queue say it instead:
 *
 *   - its workers: the connections BullMQ names after the queue, read from
 *     Valkey's CLIENT LIST, once for every queue. BullMQ names only a
 *     Worker's blocking connection so (QueueGetters.getWorkers): a server
 *     that only adds jobs is not counted, so an app with
 *     DISABLE_QUEUE_WORKERS=true beside a running worker tier reads as
 *     worked. A Valkey that refuses CLIENT LIST - some managed ones, where
 *     BullMQ's getWorkers answers a made-up client named "GCP does not
 *     support client list" - or does not answer in time leaves them
 *     unknown (null), never 0, as QueueHandover.findOldWorkers does. A
 *     connection on another database of the same Valkey serves another
 *     install's queues, or the cache Valkey's (QueueHandover), and is not
 *     counted. QueueWorker names each worker by its release, so the
 *     releases of the servers that work a queue show too: a rollout stuck
 *     halfway shows two.
 *   - its overdue scheduled jobs: the jobs of its delayed set due more than
 *     OVERDUE_SCHEDULED_JOB_AFTER_MS ago (ZCOUNT, by BullMQ's score: the
 *     time a job is due, in ms, times 0x1000, plus a counter). A worker
 *     that takes jobs moves them on time; one that is connected but stuck
 *     does not.
 *
 * Read on demand by OneUptime Health (AdminHealthProbes.getQueueStats).
 * Never throws: a read that fails answers unknown.
 */

// A scheduled job this long past its time is overdue: nothing took it.
export const OVERDUE_SCHEDULED_JOB_AFTER_MS: number = 5 * 60 * 1000;

/*
 * How long one read of Valkey may take before its answer is unknown. The
 * BullMQ connection has no command timeout of its own.
 */
export const QUEUE_LIVENESS_READ_TIMEOUT_MS: number = 5000;

// BullMQ keeps a delayed job's due time, in ms, times this (getDelayedScore).
const DELAYED_SCORE_MULTIPLIER: number = 0x1000;

// BullMQ's default prefix: Queue.ts sets none.
const BULLMQ_PREFIX: string = "bull";

// What comes between a queue's connection name and its worker's own name.
const NAMED_WORKER_SEPARATOR: string = ":w:";

/*
 * What Valkey answers where CLIENT is not a command at all (BullMQ's
 * clientCommandMessageReg, behind its "GCP does not support client list").
 */
const CLIENT_COMMAND_UNKNOWN: RegExp =
  /ERR unknown command ['`]\s*client\s*['`]/i;

// A worker name holds no space or other character CLIENT SETNAME refuses.
const WORKER_NAME_UNSAFE: RegExp = /[^A-Za-z0-9._+-]/g;
const WORKER_NAME_MAX_LENGTH: number = 64;

// How many of a queue's workers run one release; null: a worker that names none.
export interface QueueWorkerRelease {
  release: string | null;
  workers: number;
}

export interface QueueLivenessAnswer {
  queueName: QueueName;
  // Workers connected to take its jobs; null when Valkey would not say.
  workers: number | null;
  // Their releases, the most workers first; empty while workers is unknown.
  releases: Array<QueueWorkerRelease>;
  // Scheduled jobs overdue by more than OVERDUE_SCHEDULED_JOB_AFTER_MS; null when not read.
  overdue: number | null;
}

// The Valkey commands the read sends: the queues' own connection's.
export interface QueueLivenessClient {
  client(subcommand: "LIST"): Promise<unknown>;
  zcount(
    key: string,
    min: string | number,
    max: string | number,
  ): Promise<number>;
}

// The release a server without APP_VERSION reports (EnvironmentConfig's AppVersion).
const UNKNOWN_RELEASE: string = "unknown";

/*
 * The name QueueWorker gives a worker of this release: CLIENT SETNAME
 * refuses a space, and ioredis drops a name it refused without a word - the
 * worker would then not be counted at all - so anything but letters,
 * digits and . _ + - becomes "-". Undefined for an empty or unknown
 * release: the worker is left unnamed, and still counted.
 */
export const getQueueWorkerName: (release: string) => string | undefined = (
  release: string,
): string | undefined => {
  const name: string = (release || "")
    .trim()
    .replace(WORKER_NAME_UNSAFE, "-")
    .slice(0, WORKER_NAME_MAX_LENGTH);

  if (name.toLowerCase() === UNKNOWN_RELEASE) {
    return undefined;
  }

  return name || undefined;
};

// The connection name BullMQ gives a queue's workers: bull:<the queue's name in base64>.
const getConnectionName: (queueName: string) => string = (
  queueName: string,
): string => {
  return `${BULLMQ_PREFIX}:${Buffer.from(queueName).toString("base64")}`;
};

/*
 * Each queue's workers, from CLIENT LIST's answer: a line a connection,
 * its fields key=value, apart by spaces. A connection on a database other
 * than `db` is not counted.
 */
export const readWorkersFromClientList: (data: {
  clientList: string;
  queueNames: Array<QueueName>;
  db?: number | undefined;
}) => Map<
  QueueName,
  { workers: number; releases: Array<QueueWorkerRelease> }
> = (data: {
  clientList: string;
  queueNames: Array<QueueName>;
  db?: number | undefined;
}): Map<
  QueueName,
  { workers: number; releases: Array<QueueWorkerRelease> }
> => {
  const byQueue: Map<QueueName, Map<string | null, number>> = new Map();
  const queueOfConnection: Map<string, QueueName> = new Map();

  for (const queueName of data.queueNames) {
    byQueue.set(queueName, new Map());
    queueOfConnection.set(getConnectionName(queueName), queueName);
  }

  for (const line of data.clientList.split(/\r?\n/)) {
    const fields: Record<string, string> = {};

    for (const field of line.trim().split(" ")) {
      const equals: number = field.indexOf("=");

      if (equals > 0) {
        fields[field.slice(0, equals)] = field.slice(equals + 1);
      }
    }

    const name: string = fields["name"] || "";

    if (!name.startsWith(`${BULLMQ_PREFIX}:`)) {
      continue;
    }

    const separator: number = name.indexOf(NAMED_WORKER_SEPARATOR);
    const connectionName: string =
      separator === -1 ? name : name.slice(0, separator);
    const queueName: QueueName | undefined =
      queueOfConnection.get(connectionName);

    if (!queueName) {
      continue;
    }

    const clientDb: number = Number(fields["db"]);

    if (
      data.db !== undefined &&
      fields["db"] !== undefined &&
      Number.isFinite(clientDb) &&
      clientDb !== data.db
    ) {
      continue;
    }

    const release: string | null =
      separator === -1
        ? null
        : name.slice(separator + NAMED_WORKER_SEPARATOR.length) || null;
    const releases: Map<string | null, number> = byQueue.get(queueName)!;

    releases.set(release, (releases.get(release) || 0) + 1);
  }

  const answer: Map<
    QueueName,
    { workers: number; releases: Array<QueueWorkerRelease> }
  > = new Map();

  for (const [queueName, releases] of byQueue.entries()) {
    const list: Array<QueueWorkerRelease> = Array.from(releases.entries())
      .map(
        ([release, workers]: [string | null, number]): QueueWorkerRelease => {
          return { release, workers };
        },
      )
      .sort((a: QueueWorkerRelease, b: QueueWorkerRelease): number => {
        return b.workers - a.workers;
      });

    answer.set(queueName, {
      workers: list.reduce((total: number, entry: QueueWorkerRelease) => {
        return total + entry.workers;
      }, 0),
      releases: list,
    });
  }

  return answer;
};

// The ZCOUNT bounds of a queue's delayed jobs due before `dueBeforeMs`.
export const getOverdueScoreRange: (dueBeforeMs: number) => {
  min: string;
  max: string;
} = (dueBeforeMs: number): { min: string; max: string } => {
  return {
    min: "-inf",
    // Exclusive: a job due at dueBeforeMs itself is not overdue yet.
    max: `(${Math.floor(dueBeforeMs) * DELAYED_SCORE_MULTIPLIER}`,
  };
};

// A promise's answer, or a rejection once `ms` have gone by.
const withTimeout: <T>(promise: Promise<T>, ms: number) => Promise<T> = <T>(
  promise: Promise<T>,
  ms: number,
): Promise<T> => {
  let timer: ReturnType<typeof setTimeout> | null = null;

  const timeout: Promise<never> = new Promise<never>(
    (_resolve: (value: never) => void, reject: (reason: Error) => void) => {
      timer = setTimeout(() => {
        reject(new Error(`Valkey did not answer within ${ms}\u00A0ms.`));
      }, ms);
      timer.unref?.();
    },
  );

  return Promise.race([promise, timeout]).finally(() => {
    if (timer) {
      clearTimeout(timer);
    }
  });
};

const unknownAnswer: (queueName: QueueName) => QueueLivenessAnswer = (
  queueName: QueueName,
): QueueLivenessAnswer => {
  return { queueName, workers: null, releases: [], overdue: null };
};

export default class QueueLiveness {
  /*
   * Each queue's workers and overdue scheduled jobs, in the order asked.
   * `client` and `db` are the queues' connection and its database (the
   * queues' own by default); `now` is when overdue is counted from.
   */
  public static async read(data: {
    queueNames: Array<QueueName>;
    now?: Date | undefined;
    client?: QueueLivenessClient | undefined;
    db?: number | undefined;
    timeoutInMs?: number | undefined;
  }): Promise<Array<QueueLivenessAnswer>> {
    const queueNames: Array<QueueName> = data.queueNames;

    if (queueNames.length === 0) {
      return [];
    }

    const timeoutInMs: number =
      data.timeoutInMs || QUEUE_LIVENESS_READ_TIMEOUT_MS;

    /*
     * With Valkey down nothing can be read, and the queues' connection
     * would only wait for it: what does not answer is said by itself.
     */
    if (!data.client && !Redis.isConnected()) {
      return queueNames.map(unknownAnswer);
    }

    let client: QueueLivenessClient;
    let db: number | undefined = data.db;

    try {
      client =
        data.client ||
        ((await withTimeout(
          Promise.resolve(Queue.getQueue(queueNames[0]!).client),
          timeoutInMs,
        )) as unknown as QueueLivenessClient);

      if (!data.client && db === undefined) {
        db = QueueLiveness.getQueueDb();
      }
    } catch (err) {
      logger.warn(
        `Could not tell whether a server works the queues: the queues' Valkey connection is not there (${QueueLiveness.reasonOf(err)}).`,
      );
      return queueNames.map(unknownAnswer);
    }

    const nowMs: number = (data.now || new Date()).getTime();

    const [workers, overdue] = await Promise.all([
      QueueLiveness.readWorkers({ client, queueNames, db, timeoutInMs }),
      Promise.all(
        queueNames.map((queueName: QueueName): Promise<number | null> => {
          return QueueLiveness.countOverdue({
            client,
            queueName,
            nowMs,
            timeoutInMs,
          });
        }),
      ),
    ]);

    return queueNames.map(
      (queueName: QueueName, index: number): QueueLivenessAnswer => {
        const read:
          | { workers: number; releases: Array<QueueWorkerRelease> }
          | undefined = workers?.get(queueName);

        return {
          queueName,
          workers: read ? read.workers : null,
          releases: read ? read.releases : [],
          overdue: overdue[index] ?? null,
        };
      },
    );
  }

  /*
   * Every queue's workers from one CLIENT LIST; null when Valkey would not
   * say - CLIENT is not a command there, or refused, or it did not answer.
   */
  private static async readWorkers(data: {
    client: QueueLivenessClient;
    queueNames: Array<QueueName>;
    db: number | undefined;
    timeoutInMs: number;
  }): Promise<Map<
    QueueName,
    { workers: number; releases: Array<QueueWorkerRelease> }
  > | null> {
    let clientList: unknown;

    try {
      clientList = await withTimeout(
        data.client.client("LIST"),
        data.timeoutInMs,
      );
    } catch (err) {
      if (CLIENT_COMMAND_UNKNOWN.test(QueueLiveness.reasonOf(err))) {
        logger.debug(
          "The queues' Valkey does not offer CLIENT LIST, so how many workers take each queue's jobs is not known.",
        );
      } else {
        logger.warn(
          `Could not read which workers take the queues' jobs (${QueueLiveness.reasonOf(err)}): their number is not known.`,
        );
      }

      return null;
    }

    const text: string = Buffer.isBuffer(clientList)
      ? clientList.toString("utf8")
      : typeof clientList === "string"
        ? clientList
        : "";

    // Our own connection is always listed: an empty answer is no answer.
    if (!text.trim()) {
      return null;
    }

    return readWorkersFromClientList({
      clientList: text,
      queueNames: data.queueNames,
      db: data.db,
    });
  }

  private static async countOverdue(data: {
    client: QueueLivenessClient;
    queueName: QueueName;
    nowMs: number;
    timeoutInMs: number;
  }): Promise<number | null> {
    const range: { min: string; max: string } = getOverdueScoreRange(
      data.nowMs - OVERDUE_SCHEDULED_JOB_AFTER_MS,
    );

    try {
      const count: number = Number(
        await withTimeout(
          data.client.zcount(
            getQueueStateKey(data.queueName, "delayed"),
            range.min,
            range.max,
          ),
          data.timeoutInMs,
        ),
      );

      return Number.isFinite(count) && count >= 0 ? count : null;
    } catch (err) {
      logger.warn(
        `Could not count the overdue scheduled jobs of queue ${data.queueName} (${QueueLiveness.reasonOf(err)}).`,
      );
      return null;
    }
  }

  // The database the queues' connection uses, when it can be told.
  private static getQueueDb(): number | undefined {
    try {
      const db: unknown = Redis.getBullMQOptions().db;
      return typeof db === "number" && Number.isFinite(db) ? db : undefined;
    } catch {
      return undefined;
    }
  }

  private static reasonOf(err: unknown): string {
    return (err as Error)?.message || String(err);
  }
}
