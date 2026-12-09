import ClickhouseDatabase from "./ClickhouseDatabase";
import DatastoreFailures, {
  Datastore,
  DatastoreFailure,
} from "./DatastoreFailure";
import DatastoreWait from "./DatastoreWait";
import GracefulShutdown from "../Utils/GracefulShutdown";
import logger from "../Utils/Logger";

/*
 * PODS THAT STARTED WHILE CLICKHOUSE WAS AWAY (#12925).
 *
 * The roles that keep working without ClickHouse start without it when it
 * does not answer (AppRole.isClickhouseConnectNonFatal): ingest, which queues
 * telemetry in Valkey, the status pages, and any pod with
 * CLICKHOUSE_CONNECT_NON_FATAL=true, as the chart's ingest tier has. Nothing
 * connected their pools afterwards. What read or wrote ClickHouse there, such
 * as a probe's network flows, failed until the pod was restarted, and nothing
 * restarted it: readiness leaves ClickHouse out on purpose.
 *
 * Now the pools that did not connect are tried again in the background, one
 * round every 10 seconds, until each has. The log says so once as the wait
 * begins - why, what to check, and what does not work until then - and once
 * when they have connected. Meanwhile what needs ClickHouse answers 503 with
 * Retry-After (AnalyticsDatabaseService), which probes and collectors send
 * again. A pool that has connected needs none of this: its HTTP client opens
 * new sockets when ClickHouse comes back.
 */

// How often the pools are tried again; the Retry-After of what needs them meanwhile.
export const CLICKHOUSE_RECONNECT_INTERVAL_SECONDS: number = 10;

// What a round needs of a pool (ClickhouseDatabase).
export type ClickhousePool = Pick<
  ClickhouseDatabase,
  | "isConnected"
  | "connectOnce"
  | "getDatasourceOptions"
  | "isReadReplicaDatabase"
>;

export default class ClickhouseReconnect {
  private static pools: Array<ClickhousePool> = [];
  private static targets: string = "";
  private static waitingSince: number = 0;
  private static timer: ReturnType<typeof setTimeout> | null = null;
  // Changes when it stops, so a round still running then ends quietly.
  private static generation: number = 0;

  /*
   * Where the App started without ClickHouse: says why, and what does not
   * work until it connects, then tries the pools that did not connect every
   * 10 seconds until each has.
   */
  public static start(data: {
    pools: Array<ClickhousePool>;
    // Why the App could not connect as it started.
    error: unknown;
    // This process's APP_ROLE, for the log line.
    role: string;
  }): void {
    this.stop();

    const waiting: Array<ClickhousePool> = data.pools.filter(
      (pool: ClickhousePool) => {
        return !pool.isConnected();
      },
    );

    if (waiting.length === 0) {
      return;
    }

    this.pools = waiting;
    this.targets = this.describeTargets(waiting);
    this.waitingSince = Date.now();

    const failure: DatastoreFailure = DatastoreFailures.classify(
      Datastore.ClickHouse,
      data.error,
    );
    const hint: string = DatastoreFailures.getHint(
      Datastore.ClickHouse,
      failure.kind,
      { isReadReplica: waiting[0]!.isReadReplicaDatabase() },
    );

    logger.error(
      `ClickHouse at ${this.targets} is not connected: ${DatastoreFailures.describe(failure)}.${hint ? ` ${hint}` : ""} This process (APP_ROLE=${data.role}) runs on without it: until it connects, its requests that read or write ClickHouse answer 503 with Retry-After. Trying again every ${CLICKHOUSE_RECONNECT_INTERVAL_SECONDS} s.`,
    );

    this.scheduleRound();
  }

  // Whether a pool is still to be connected.
  public static isWaiting(): boolean {
    return this.pools.length > 0;
  }

  public static stop(): void {
    this.generation++;

    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }

    this.pools = [];
  }

  private static scheduleRound(): void {
    const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
      void this.runRound();
    }, CLICKHOUSE_RECONNECT_INTERVAL_SECONDS * 1000);

    // Never what keeps the process running.
    timer.unref?.();
    this.timer = timer;
  }

  /*
   * One round: each pool that has not connected, in turn, until one cannot.
   * The next round is scheduled once this one is over, so rounds never
   * overlap, and none starts once a graceful shutdown has begun.
   */
  private static async runRound(): Promise<void> {
    this.timer = null;

    const generation: number = this.generation;

    if (GracefulShutdown.isInProgress()) {
      this.stop();
      return;
    }

    for (const pool of [...this.pools]) {
      if (pool.isConnected()) {
        continue;
      }

      try {
        await pool.connectOnce();
      } catch (error) {
        if (generation !== this.generation) {
          return;
        }

        logger.debug(
          `Could not connect to ClickHouse at ${ClickhouseDatabase.describeTarget(pool.getDatasourceOptions())}: ${DatastoreFailures.describe(DatastoreFailures.classify(Datastore.ClickHouse, error))}. Trying again in ${CLICKHOUSE_RECONNECT_INTERVAL_SECONDS} s.`,
        );

        if (GracefulShutdown.isInProgress()) {
          this.stop();
          return;
        }

        this.scheduleRound();
        return;
      }

      if (generation !== this.generation) {
        return;
      }
    }

    logger.info(
      `Connected to ClickHouse at ${this.targets} after ${DatastoreWait.describeDuration(Date.now() - this.waitingSince)}: this process's requests that read or write ClickHouse work again.`,
    );
    this.stop();
  }

  // "clickhouse:8123", or each address once: "clickhouse-read:8123 and clickhouse:8123".
  private static describeTargets(pools: Array<ClickhousePool>): string {
    const targets: Array<string> = [];

    for (const pool of pools) {
      const target: string = ClickhouseDatabase.describeTarget(
        pool.getDatasourceOptions(),
      );

      if (!targets.includes(target)) {
        targets.push(target);
      }
    }

    return targets.join(" and ");
  }
}
