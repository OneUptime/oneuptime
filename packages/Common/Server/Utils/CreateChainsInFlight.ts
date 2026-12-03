import ObjectID from "../../Types/ObjectID";
import GracefulShutdown, { ShutdownPriority } from "./GracefulShutdown";
import logger, { LogAttributes } from "./Logger";
import AppMetrics from "./Telemetry/AppMetrics";
import {
  NotificationMetricAttribute,
  NotificationTriggerType,
} from "./Telemetry/NotificationDeliveryMetrics";

/*
 * WHAT A NEW INCIDENT'S, ALERT'S OR EPISODE'S CREATE SET OFF, WHILE IT RUNS.
 *
 * A new incident, alert or episode is written, and handed back to whoever
 * created it - a person on the dashboard, a monitor's check in a queue job -
 * before most of what its create sets off has run: its rules, its first
 * state, its on-call pages, its channels in Slack and Microsoft Teams (the
 * service's onCreateSuccess chain, which the create does not wait for). By
 * then the request has been answered and the job has finished, so a server
 * shutting down - on every rollout - stopped taking requests, let its jobs
 * finish, and closed its database pools under the chains still running. A
 * chain stopped before its pages pages nobody, and nothing pages later: the
 * monitor's next check finds its incident open already.
 *
 * So each chain is kept here while it runs (track), and a shutdown waits for
 * the ones still running (ShutdownPriority.BackgroundWork): after the HTTP
 * server has stopped taking requests and the queue workers have finished
 * their jobs, so no chain starts behind the wait's back, and before buffers
 * are flushed and Postgres, Redis and ClickHouse are closed, which the
 * chains write through. A chain started while it waits - an incident that
 * opens an episode - is waited for too.
 *
 * The wait is bounded (CREATE_CHAINS_SHUTDOWN_WAIT_MS, and never as long as
 * the shutdown's own limit for a handler), well inside the pods'
 * termination grace period: a chain still running when it ends is logged
 * with its record's id and project, and counted
 * (AppMetrics.getCreateChainsUnfinishedAtShutdownCounter) - its pages may
 * not have gone out.
 *
 * Kept in this process's memory only, and never in a chain's way: tracking
 * a chain changes nothing about how it runs, and never throws.
 */

// The record whose create set the chain off.
export interface CreateChainRecord {
  type: NotificationTriggerType;
  id: ObjectID | string;
  projectId?: ObjectID | string | undefined;
}

interface ChainInFlight {
  record: CreateChainRecord;
  startedAt: number;
  // Settles, never rejects, when the chain does.
  settled: Promise<void>;
}

/*
 * How long a shutdown waits, at most, for the chains still running. A chain
 * pages within seconds of its create; ten seconds covers a slow database
 * and leaves the tiers after it - buffers, data stores, telemetry - most of
 * the shutdown's 45 seconds, inside the pods' 60 or more.
 */
export const CREATE_CHAINS_SHUTDOWN_WAIT_MS: number = 10_000;

/*
 * The wait ends this long before the shutdown gives up on its handler, so
 * it is the wait that says which chains it left, not the shutdown's timer.
 */
const SHUTDOWN_HANDLER_MARGIN_MS: number = 1_000;

// The most chains a shutdown that gave up names one by one in its log.
const MAX_UNFINISHED_CHAINS_LOGGED: number = 50;

const SHUTDOWN_HANDLER_NAME: string = "CreateChainsInFlight";

// How a log line names a record, and the attribute that carries its id.
const RECORD_NAMES: Record<
  NotificationTriggerType,
  { noun: string; logAttribute: string }
> = {
  [NotificationTriggerType.Incident]: {
    noun: "incident",
    logAttribute: "incidentId",
  },
  [NotificationTriggerType.Alert]: { noun: "alert", logAttribute: "alertId" },
  [NotificationTriggerType.IncidentEpisode]: {
    noun: "incident episode",
    logAttribute: "incidentEpisodeId",
  },
  [NotificationTriggerType.AlertEpisode]: {
    noun: "alert episode",
    logAttribute: "alertEpisodeId",
  },
};

export default class CreateChainsInFlight {
  private static chains: Set<ChainInFlight> = new Set<ChainInFlight>();

  private static isShutdownHandlerRegistered: boolean = false;

  /*
   * Keeps `chain` - the rest of a record's create, run after the create has
   * returned - until it settles, and has a shutdown wait for it. The chain
   * runs as it would have: it is only watched. A chain that rejects is its
   * own to report; here it only ends. Never throws.
   */
  public static track(
    record: CreateChainRecord,
    chain: Promise<unknown>,
  ): void {
    try {
      const settled: Promise<void> = Promise.resolve(chain).then(
        (): void => {
          // Done.
        },
        (): void => {
          // Done too: the chain reports its own failures.
        },
      );

      const entry: ChainInFlight = {
        record: record,
        startedAt: Date.now(),
        settled: settled,
      };

      this.chains.add(entry);

      /*
       * Forgotten as it settles - before anything waiting on `settled` hears
       * of it, so a wait that wakes up finds it gone.
       */
      void settled.then((): void => {
        this.chains.delete(entry);
      });

      this.registerShutdownHandler();
    } catch (err) {
      try {
        logger.debug(
          `Could not keep a create chain in flight for the shutdown to wait for: ${err}`,
        );
      } catch {
        // Keeping it is best effort, and so is saying it could not be kept.
      }
    }
  }

  // How many chains are running in this process now.
  public static countInFlight(): number {
    return this.chains.size;
  }

  // The records whose chains are running now, the oldest first.
  public static getRecordsInFlight(): Array<CreateChainRecord> {
    return this.getChainsOldestFirst().map(
      (entry: ChainInFlight): CreateChainRecord => {
        return entry.record;
      },
    );
  }

  /*
   * Settles once no chain is running - one started meanwhile is waited for
   * too - or once `timeoutMs` has passed, whichever is first: whether they
   * had all finished. Never throws.
   */
  public static async waitForAll(timeoutMs: number): Promise<boolean> {
    const deadline: number = Date.now() + Math.max(0, timeoutMs);

    while (this.chains.size > 0) {
      const remainingMs: number = deadline - Date.now();

      if (remainingMs <= 0) {
        return false;
      }

      let endWait: () => void = (): void => {
        // Replaced as the wait below starts.
      };

      const timedOut: Promise<void> = new Promise<void>(
        (resolve: () => void): void => {
          endWait = resolve;
        },
      );

      const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
        endWait();
      }, remainingMs);

      // Only a cap on the wait: it never keeps the process alive itself.
      timer.unref?.();

      await Promise.race([
        Promise.all(
          Array.from(this.chains).map((entry: ChainInFlight): Promise<void> => {
            return entry.settled;
          }),
        ),
        timedOut,
      ]);

      clearTimeout(timer);
    }

    return true;
  }

  /*
   * What the shutdown runs (ShutdownPriority.BackgroundWork): waits for the
   * chains still running, for `waitMs` at most - by default the shorter of
   * CREATE_CHAINS_SHUTDOWN_WAIT_MS and what the shutdown allows a handler -
   * and reports the ones it left. Never throws.
   */
  public static async waitAtShutdown(
    waitMs?: number | undefined,
  ): Promise<void> {
    try {
      const running: number = this.chains.size;

      if (running === 0) {
        return;
      }

      const waitForMs: number =
        waitMs === undefined ? this.getShutdownWaitMs() : Math.max(0, waitMs);

      logger.info(
        `GracefulShutdown: waiting up to ${waitForMs}ms for ${running} incident, alert and episode create chain(s) still running, their on-call pages among them.`,
      );

      if (await this.waitForAll(waitForMs)) {
        logger.info(
          "GracefulShutdown: every incident, alert and episode create chain finished.",
        );
        return;
      }

      this.reportUnfinished(waitForMs);
    } catch (err) {
      try {
        logger.error(
          `GracefulShutdown: waiting for the create chains still running failed: ${err}`,
        );
      } catch {
        // Nothing more to say.
      }
    }
  }

  /*
   * The shorter of CREATE_CHAINS_SHUTDOWN_WAIT_MS and the shutdown's limit
   * for one handler, less a margin.
   */
  public static getShutdownWaitMs(): number {
    let perHandlerTimeoutMs: number = Number.POSITIVE_INFINITY;

    try {
      perHandlerTimeoutMs = GracefulShutdown.getPerHandlerTimeoutMs();
    } catch {
      // Without it, the wait's own cap holds.
    }

    if (!Number.isFinite(perHandlerTimeoutMs)) {
      return CREATE_CHAINS_SHUTDOWN_WAIT_MS;
    }

    return Math.max(
      0,
      Math.min(
        CREATE_CHAINS_SHUTDOWN_WAIT_MS,
        perHandlerTimeoutMs - SHUTDOWN_HANDLER_MARGIN_MS,
      ),
    );
  }

  // The chains the shutdown gave up on: logged by record, and counted.
  private static reportUnfinished(waitedMs: number): void {
    const unfinished: Array<ChainInFlight> = this.getChainsOldestFirst();
    const now: number = Date.now();

    logger.error(
      `GracefulShutdown: ${unfinished.length} incident, alert and episode create chain(s) were still running after ${waitedMs}ms and stop with this server: their on-call pages may not have been sent.`,
    );

    for (const entry of unfinished.slice(0, MAX_UNFINISHED_CHAINS_LOGGED)) {
      const names: { noun: string; logAttribute: string } = RECORD_NAMES[
        entry.record.type
      ] || {
        noun: "record",
        logAttribute: "recordId",
      };
      const recordId: string = entry.record.id.toString();

      const attributes: LogAttributes = {
        projectId: entry.record.projectId?.toString(),
        [names.logAttribute]: recordId,
      };

      logger.error(
        `GracefulShutdown: the create chain of ${names.noun} ${recordId} was still running, ${Math.round(
          (now - entry.startedAt) / 1000,
        )}s after it started: check that it paged its on-call policies.`,
        attributes,
      );
    }

    if (unfinished.length > MAX_UNFINISHED_CHAINS_LOGGED) {
      logger.error(
        `GracefulShutdown: ${unfinished.length - MAX_UNFINISHED_CHAINS_LOGGED} more create chain(s) were still running.`,
      );
    }

    const countByType: Map<NotificationTriggerType, number> = new Map();

    for (const entry of unfinished) {
      countByType.set(
        entry.record.type,
        (countByType.get(entry.record.type) || 0) + 1,
      );
    }

    try {
      for (const [type, count] of countByType) {
        AppMetrics.getCreateChainsUnfinishedAtShutdownCounter().add(count, {
          [NotificationMetricAttribute.TriggerType]: type,
        });
      }
    } catch {
      // A metric is best effort; the log above says it all.
    }
  }

  private static getChainsOldestFirst(): Array<ChainInFlight> {
    return Array.from(this.chains).sort(
      (a: ChainInFlight, b: ChainInFlight): number => {
        return a.startedAt - b.startedAt;
      },
    );
  }

  /*
   * Registered with the first chain this process runs: a process that
   * creates no record has nothing to wait for.
   */
  private static registerShutdownHandler(): void {
    if (this.isShutdownHandlerRegistered) {
      return;
    }

    GracefulShutdown.registerHandler(
      SHUTDOWN_HANDLER_NAME,
      ShutdownPriority.BackgroundWork,
      (): Promise<void> => {
        return this.waitAtShutdown();
      },
    );

    this.isShutdownHandlerRegistered = true;
  }
}
