import ServiceUnavailableException from "../../Types/Exception/ServiceUnavailableException";
import logger, { OPERATOR_NOTICE } from "../Utils/Logger";
import QueueJobConnections from "./Postgres/QueueJobConnections";
import Redis, { ClientType } from "./Redis";

/*
 * A JOB THE QUEUE VALKEY CANNOT TAKE NOW, REFUSED AT ONCE (#12923).
 *
 * Every job was added through BullMQ's shared client
 * (Redis.getBullMQConnection), which never gives a command up: no command
 * timeout, ioredis' offline queue on, maxRetriesPerRequest null, as BullMQ's
 * workers need. While the queue Valkey was away, an add waited for it. A
 * request that queued a job - an OTLP export, a probe's results, a heartbeat
 * - was held open until its client gave up and sent it again, each try
 * parked one more add, with its data, in the process's memory, and when
 * Valkey came back every parked add ran: the same batch was stored once for
 * each time it had been sent.
 *
 * So a job added outside a queue job - by a request, or by work a request
 * started - goes through the fail-fast client
 * (Redis.getBullMqFailFastClient): it holds no command for later, and sends
 * none again after its connection dropped. The add is made only while that
 * client is ready. Otherwise it waits for it, at most addWaitsAtMostMs
 * from the moment the client went away (a connection being opened, a
 * failover), and is then refused with a QueueUnavailableException: a 503
 * with Retry-After, which exporters, probes and agents send again. Nothing
 * of a refused add is left to run later, and a request waits at most that
 * long, however long Valkey is away.
 *
 * What waits for the queue Valkey as before, through the shared client:
 *
 *   - a job added inside a queue job (QueueJobConnections): it waits, as its
 *     worker's own connection does;
 *   - a schedule (scheduleAt, putSchedule) and a run at startup
 *     (onceWithin): RunCron adds them as a process starts, and puts its
 *     schedules back when Valkey is back (Queue.readdRepeatableJobsForQueues).
 *
 * The queue Valkey going away is logged once, as the first add is refused,
 * and coming back once, with how many were refused meanwhile.
 */

// The Retry-After of a refused add, in seconds.
export const QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS: number = 5;

export class QueueUnavailableException extends ServiceUnavailableException {
  public constructor() {
    super(
      `The job queue is not reachable right now, so this was not queued. Try again in ${QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS} seconds.`,
      QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS,
    );
  }
}

// What is known of the fail-fast client since it was made.
interface ClientWatch {
  // When it last went away (or was made, before it was first ready); null while ready.
  awaySince: number | null;
  // The last error it reported, for the line that says it is away.
  lastError: string | null;
  // Adds refused since it went away.
  refused: number;
  // Resolves as it is next ready: one listener for every add that waits.
  nextReady: Promise<void> | null;
}

/*
 * ioredis' words for a command that failed because its connection did:
 * sent while the client was not ready, flushed as the connection dropped,
 * sent to a client that was closed, or not answered in the command timeout.
 */
const CONNECTION_LOST_MESSAGES: ReadonlyArray<string> = [
  "Stream isn't writeable and enableOfflineQueue options is false",
  "Connection is closed.",
  "Command timed out",
];

const CONNECTION_LOST_ERROR_NAMES: ReadonlyArray<string> = [
  "MaxRetriesPerRequestError",
  "AbortError",
];

export default class QueueUnavailable {
  // How long an add waits for the fail-fast client, from when it went away.
  public static addWaitsAtMostMs: number = 2_000;

  private static watches: WeakMap<ClientType, ClientWatch> = new WeakMap<
    ClientType,
    ClientWatch
  >();

  /*
   * Whether an add is refused while the queue Valkey is away, rather than
   * waiting for it: one made outside a queue job, unless its caller waits
   * for Valkey (a schedule, a run at startup).
   */
  public static isRefusedWhileAway(add: { waitsForValkey: boolean }): boolean {
    if (add.waitsForValkey) {
      return false;
    }

    return QueueJobConnections.currentQueue() === undefined;
  }

  /*
   * The fail-fast client, once it is ready, for an add refused while the
   * queue Valkey is away: it waits for the client at most addWaitsAtMostMs
   * from when it went away, then throws a QueueUnavailableException. Null
   * where there is no such client - a test, a script, a process that has not
   * connected to Valkey - and the add goes through the shared client, as
   * before.
   */
  public static async getReadyClient(): Promise<ClientType | null> {
    const client: ClientType | null =
      typeof Redis.getBullMqFailFastClient === "function"
        ? Redis.getBullMqFailFastClient()
        : null;

    if (!client) {
      return null;
    }

    const watch: ClientWatch = this.watch(client);

    if (this.isReady(client)) {
      return client;
    }

    const awaySince: number = watch.awaySince ?? Date.now();
    const waitMs: number = awaySince + this.addWaitsAtMostMs - Date.now();

    if (waitMs > 0) {
      await this.readyWithin(client, watch, waitMs);
    }

    // Read again: it may have become ready while the add waited.
    if (this.isReady(client)) {
      return client;
    }

    throw this.refusal(client, watch);
  }

  /*
   * An add's error, as the refusal it is when it says the connection to the
   * queue Valkey failed: the job may not have been added, and the request
   * that added it is answered 503 with Retry-After. Any other error as it is.
   */
  public static toRefusal(error: unknown): unknown {
    if (
      !(error instanceof Error) ||
      error instanceof QueueUnavailableException
    ) {
      return error;
    }

    if (
      CONNECTION_LOST_MESSAGES.includes(error.message) ||
      CONNECTION_LOST_ERROR_NAMES.includes(error.name)
    ) {
      logger.debug(error);
      return new QueueUnavailableException();
    }

    return error;
  }

  // For tests.
  public static reset(): void {
    this.watches = new WeakMap<ClientType, ClientWatch>();
    this.addWaitsAtMostMs = 2_000;
  }

  private static isReady(client: ClientType): boolean {
    return client.status === "ready";
  }

  // Counts a refused add, and says so as the first one is refused.
  private static refusal(
    client: ClientType,
    watch: ClientWatch,
  ): QueueUnavailableException {
    watch.refused++;

    if (watch.refused === 1) {
      logger.error(
        `Jobs added outside a queue job are refused: the queue Valkey is not reachable (${client.status}${
          watch.lastError ? `: ${watch.lastError}` : ""
        }). Each request that adds one is answered 503 with Retry-After: ${QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS} and sends it again, and nothing is held for later. Jobs added inside queue jobs, schedules and runs at startup wait for the queue Valkey to come back.`,
      );
    }

    return new QueueUnavailableException();
  }

  private static watch(client: ClientType): ClientWatch {
    const known: ClientWatch | undefined = this.watches.get(client);

    if (known) {
      return known;
    }

    const watch: ClientWatch = {
      awaySince: client.status === "ready" ? null : Date.now(),
      lastError: null,
      refused: 0,
      nextReady: null,
    };

    this.watches.set(client, watch);

    // Its own listeners below, and the one every waiting add shares.
    if (
      typeof client.getMaxListeners === "function" &&
      typeof client.setMaxListeners === "function"
    ) {
      client.setMaxListeners(client.getMaxListeners() + 4);
    }

    client.on("ready", () => {
      if (watch.refused > 0) {
        logger.info(
          `The queue Valkey is reachable again: jobs added outside a queue job are queued again. ${watch.refused} ${
            watch.refused === 1 ? "was" : "were"
          } refused while it was away.`,
          OPERATOR_NOTICE,
        );
      }

      watch.awaySince = null;
      watch.lastError = null;
      watch.refused = 0;
    });

    client.on("close", () => {
      if (watch.awaySince === null) {
        watch.awaySince = Date.now();
      }
    });

    client.on("error", (error: Error) => {
      watch.lastError = error?.message || String(error);
    });

    return watch;
  }

  private static async readyWithin(
    client: ClientType,
    watch: ClientWatch,
    waitMs: number,
  ): Promise<void> {
    if (!watch.nextReady) {
      watch.nextReady = new Promise<void>((resolve: () => void) => {
        client.once("ready", () => {
          watch.nextReady = null;
          resolve();
        });
      });
    }

    let timer: ReturnType<typeof setTimeout> | null = null;

    try {
      await Promise.race([
        watch.nextReady,
        new Promise<void>((resolve: () => void) => {
          timer = setTimeout(resolve, waitMs);
        }),
      ]);
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
    }
  }
}
