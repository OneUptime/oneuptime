import {
  PROBE_INGEST_URL,
  PROBE_MONITOR_CHECK_TIMEOUT_IN_MS,
  PROBE_MONITOR_FETCH_LIMIT,
  PROBE_MONITORING_WORKERS,
  PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
  PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE,
  PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET,
} from "../../Config";
import MonitorUtil from "../../Utils/Monitors/Monitor";
import SyntheticMemoryBudgetFitter from "../../Utils/Monitors/SyntheticRuntime/SyntheticMemoryBudget";
import MonitorCheckBudget from "../../Utils/Monitors/MonitorCheckBudget";
import MonitorCheckSlots, {
  MonitorCheckLane,
  SplitMonitorCheckSlots,
} from "../../Utils/Monitors/MonitorCheckSlots";
import ProbeAPIRequest from "../../Utils/ProbeAPIRequest";
import ProbePendingWorkGate, {
  DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS,
} from "../../Utils/ProbePendingWorkGate";
import ServerBusy from "../../Utils/ServerBusy";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import APIException from "Common/Types/Exception/ApiException";
import { JSONArray } from "Common/Types/JSON";
import API from "Common/Utils/API";
import logger from "Common/Server/Utils/Logger";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import BasicCron from "Common/Server/Utils/BasicCron";
import ProbeFetchMoments, {
  ProbeFetchMomentKeeper,
} from "Common/Utils/Probe/ProbeFetchMoments";
import ProbeSyntheticClaimLimit, {
  PROBE_SYNTHETIC_LIMIT_FIELD,
} from "Common/Types/Probe/ProbeSyntheticClaimLimit";
import ProbeMonitorsDue from "Common/Types/Probe/ProbeMonitorsDue";
import { ProbePendingWorkFeature } from "Common/Types/Probe/ProbePendingWork";
import Sleep from "Common/Types/Sleep";

// What one fetch of the monitor list hands back.
interface FetchedMonitors {
  monitors: Array<Monitor>;
  // Whether the server held its claim to the synthetic room sent (#12299).
  syntheticLimitHeld: boolean;
  /*
   * In how many milliseconds the probe's next monitor comes due, when the
   * server handed out every monitor that was due (#12311); null when none
   * comes due; undefined when the answer does not say.
   */
  dueInMs: number | null | undefined;
}

/*
 * HOW THIS PROBE GETS ITS MONITORS CHECKED (OneUptime issue #9488).
 *
 * Every minute, each of PROBE_MONITORING_WORKERS workers asks the server
 * for up to PROBE_MONITOR_FETCH_LIMIT of the monitors that are due, and
 * starts checking them. Each asks at its own moment of the minute, the same
 * every minute (ProbeFetchMoments, issue #11333). The probe's workers are
 * spread over the first MONITOR_FETCH_STAGGER_MAX_MS of the minute, so they,
 * and the probes of a server, never all ask at once. While the server hands
 * it a full batch, more may be due, so the worker asks again as soon as
 * there is room; once a batch comes back short, everything that was due has
 * been handed out, and the worker waits for the next minute.
 *
 * A worker whose moment comes before the probe's next monitor is due does
 * not ask (#12311). The answer to an ask that handed out every monitor that
 * was due says when the next one comes due (ProbeMonitorsDue), and the
 * probe's pending-work hints say whether one was made due since - added,
 * switched back on, its interval changed (ProbePendingWorkGate). So a probe
 * whose monitors run every 10 minutes asks twice in 10 minutes - when they
 * come due, and at its fallback ask (MONITOR_FETCH_FALLBACK_INTERVAL_MS) -
 * not 100 times, and one whose monitors run every minute asks at the first
 * moment after they come due. Its workers used to ask at every moment of
 * every minute, almost always for nothing. An answer that does not say - a
 * full batch, a failed ask, a server from before #12311 - keeps every
 * worker asking, as before, and so do hints the probe cannot get.
 *
 * So a monitor checked every minute is checked a minute apart. The round,
 * from a minute's first ask to its last, lasts as long as the probe takes to
 * get through what is due: a few seconds unless it is busy. The server hands
 * out the monitors due at the same moment in the order it handed them out
 * the minute before, so each keeps its place in the round (issue #11386).
 * A round that runs past the next minute brings the probe's moments earlier
 * by its overrun and a margin, so the next round ends in its minute, and
 * they go back towards the moments drawn while rounds stay short
 * (ProbeFetchMomentKeeper, issue #11508): a round past the minute had the
 * monitors it reached after the minute miss one, checked the ones it
 * handed out before the minute twice, and skipped the cron's next tick, so
 * the worker asked every other minute.
 *
 * It used to ask once a minute and wait for the whole batch to finish, so a
 * probe checked at most PROBE_MONITORING_WORKERS x PROBE_MONITOR_FETCH_LIMIT
 * monitors a minute - 50 with Docker Compose's defaults - however many were
 * due. 100 one-minute Website monitors were checked about every two minutes,
 * with nothing to say so.
 *
 * What keeps it bounded:
 *
 *   - Checks at once: never more than MONITOR_CHECKS_AT_ONCE, the
 *     PROBE_MONITORING_WORKERS batches of PROBE_MONITOR_FETCH_LIMIT the
 *     probe always ran at its busiest (MonitorCheckSlots). A worker reserves
 *     room before it asks, and each check gives its slot back when it
 *     settles, so one slow check holds one slot, not its whole batch.
 *   - What it asks for: never more monitors than it has room for, and never
 *     more than PROBE_MONITOR_FETCH_LIMIT at a time: the server's work per
 *     request is what it always was. Never more synthetic monitors than its
 *     synthetic lane has room for either (#12299): it holds that room before
 *     it asks and sends it, and the server leaves the synthetic monitors past
 *     it due, so none is handed out without room to run, and a full
 *     synthetic lane does not stop its other monitors being handed out.
 *   - When the server is busy (429) it asks again only once the answer's
 *     Retry-After has passed (ServerBusy); after any other failed fetch, at
 *     the next minute. Nothing is lost either way: the server claimed
 *     nothing, and the monitors stay due.
 *
 * The server claims what it hands out atomically and moves each claimed
 * monitor to its next check time in the same statement
 * (MonitorProbeService.claimMonitorProbesForProbing), so asking again never
 * hands a monitor out twice for one interval, from this worker, another
 * worker, another replica of the probe, or this probe after a restart.
 *
 * ONE CHECK OF A MONITOR AT A TIME (#12298). The server moves a claimed
 * monitor to its next check time whether or not its check has ended, so a
 * check that ran past its interval - a dead target, tried with a minute's
 * timeout and three retries, took about four minutes - was handed out again
 * while it ran, and four or five checks of one dead target held four or
 * five slots, and could report out of order. Now a check ends within its
 * interval (MonitorCheckBudget: each attempt, retry and traceroute fits in
 * 90% of it), and a monitor handed out while a check of it is still running
 * waits for that check: its slot goes back at once, and it starts in the
 * running check's slot when that check ends. Only the newest hand-out
 * waits - one handed out before it is superseded - so a monitor holds one
 * slot, has one check running, and is checked after every check of it
 * that ran past its interval, not an interval later. Both are counted
 * (probe.monitor.check.overlap.count) and said.
 */

// The most monitor checks this probe runs at once.
export const MONITOR_CHECKS_AT_ONCE: number =
  PROBE_MONITORING_WORKERS * PROBE_MONITOR_FETCH_LIMIT;

/*
 * A worker that has room for this much of a batch asks for monitors,
 * rather than wait for room for the whole batch: half a batch, at least one.
 */
export const MONITOR_ROOM_TO_ASK: number = Math.max(
  1,
  Math.ceil(PROBE_MONITOR_FETCH_LIMIT / 2),
);

/*
 * A worker that waits this long for room while monitors are due says so
 * (at warn, at most every MONITOR_WAIT_WARNING_EVERY_MS): the probe is
 * running every check it may, and the monitors waiting are checked late.
 */
export const MONITOR_WAIT_WARNING_AFTER_MS: number = 60 * 1000;
export const MONITOR_WAIT_WARNING_EVERY_MS: number = 10 * 60 * 1000;

// How far into the minute a worker's first fetch of it may be.
export const MONITOR_FETCH_STAGGER_MAX_MS: number = 45 * 1000;

/*
 * While no monitor is due (#12311), the probe still asks at least this
 * often: what makes a monitor due early reaches it through its hints, and
 * this is the backstop should a hint go astray.
 */
export const MONITOR_FETCH_FALLBACK_INTERVAL_MS: number =
  DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS;

/*
 * Each worker's moment of the minute, in ms from its start, worker 1 first:
 * drawn once, as the probe starts, and the same every minute after
 * (ProbeFetchMoments) - brought earlier while its rounds run past the next
 * minute (ProbeFetchMomentKeeper). A replica of a probe shares its id, so
 * the draw is the replica's own.
 */
const fetchMoments: ProbeFetchMomentKeeper = new ProbeFetchMomentKeeper(
  ProbeFetchMoments.getWorkerOffsetsMs({
    workers: PROBE_MONITORING_WORKERS,
    spreadMs: MONITOR_FETCH_STAGGER_MAX_MS,
    random: Math.random(),
  }),
);

// Exported for tests: each worker's moment of the minute now, worker 1 first.
export function getWorkerFetchOffsetsMs(): Array<number> {
  return fetchMoments.getOffsetsMs();
}

// Exported for tests: the moments as drawn, and how much earlier they are now.
export function getProbeFetchMoments(): ProbeFetchMomentKeeper {
  return fetchMoments;
}

// Worker `workerNumber`'s moment of the minute (the first's, for any other).
export function getWorkerFetchOffsetMs(workerNumber: number): number {
  return fetchMoments.getOffsetMs(workerNumber);
}

const splitMonitorCheckSlots: SplitMonitorCheckSlots =
  new SplitMonitorCheckSlots({
    lightweightCapacity: MONITOR_CHECKS_AT_ONCE,
    syntheticCapacity: PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
    syntheticMaxWaiters: PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE,
  });

const monitorCheckSlots: MonitorCheckSlots = splitMonitorCheckSlots.lightweight;
const syntheticCheckSlots: MonitorCheckSlots = splitMonitorCheckSlots.synthetic;

// The checks running now: what a test waits for.
const checksInProgress: Set<Promise<void>> = new Set<Promise<void>>();

/*
 * The check of each monitor running now - or waiting for a synthetic slot -
 * by the monitor's id (#12298), and the newest hand-out of each that waits
 * for that check to end: a monitor is never checked twice at once.
 */
const checksRunningByMonitorId: Map<string, Promise<void>> = new Map<
  string,
  Promise<void>
>();
const checksWaitingByMonitorId: Map<string, Monitor> = new Map<
  string,
  Monitor
>();

/*
 * Monitors handed out while a check of them was still running, and those
 * of them superseded by a newer hand-out while they waited (#12298).
 */
let checksDeferredForRunningCheck: number = 0;
let checksSupersededWhileWaiting: number = 0;
let lastDeferredForRunningCheckWarnAt: number | null = null;

let lastWaitWarningAt: number | null = null;
let lastSyntheticBackpressureWarnAt: number | null = null;
// Synthetic checks skipped, and asks not made, for want of room (#12027).
let syntheticRejectedCount: number = 0;
let syntheticSlotGaugesRegistered: boolean = false;

/*
 * Whether the server the last answer came from held its claim to the
 * synthetic room this probe sent (#12299). Until an answer says so - and
 * whenever one does not: a server from before #12299, which hands out
 * synthetic monitors whatever room the probe has - the probe asks for no
 * monitors while its synthetic lane is full, as it always did.
 */
let serverHoldsSyntheticLimit: boolean = false;

function ensureSyntheticSlotGaugesRegistered(): void {
  if (syntheticSlotGaugesRegistered) {
    return;
  }

  syntheticSlotGaugesRegistered = true;

  if (typeof AppMetrics.registerProbeSyntheticSlotGauges === "function") {
    try {
      AppMetrics.registerProbeSyntheticSlotGauges(() => {
        return {
          running: syntheticCheckSlots.getInUse(),
          waiting: syntheticCheckSlots.getWaiting(),
        };
      });
    } catch {
      // Ignore metrics registration errors.
    }
  }
}

/*
 * Single-flight guard, scoped to each WORKER SLOT.
 *
 * node-cron fires this job every minute and never waits for the previous
 * tick. A worker still fetching - handed full batches, or waiting for room
 * while every check slot is busy - skips the tick, so the workers never
 * stack: there are at most PROBE_MONITORING_WORKERS of them. Per slot rather
 * than one flag for the whole job: one busy slot must not silence the free
 * ones.
 *
 * It covers the fetching, not the checks: a worker's checks run on in their
 * slots (MonitorCheckSlots bounds them), and the worker asks again at the
 * next minute while they do.
 */
const workerRunsInProgress: Set<number> = new Set<number>();

// Exported for tests: lets each case start with an idle probe.
export function resetProbeWorkerRunState(): void {
  workerRunsInProgress.clear();
  splitMonitorCheckSlots.reset();
  checksInProgress.clear();
  checksRunningByMonitorId.clear();
  checksWaitingByMonitorId.clear();
  checksDeferredForRunningCheck = 0;
  checksSupersededWhileWaiting = 0;
  lastDeferredForRunningCheckWarnAt = null;
  lastWaitWarningAt = null;
  lastSyntheticBackpressureWarnAt = null;
  syntheticRejectedCount = 0;
  serverHoldsSyntheticLimit = false;
  fetchMoments.reset();
}

// Exported for tests: whether the last answer held its claim to the synthetic room sent (#12299).
export function isServerHoldingSyntheticLimit(): boolean {
  return serverHoldsSyntheticLimit;
}

// Exported for tests: the probe's lanes, with the synthetic lane's room (#12299).
export function getSplitMonitorCheckSlots(): SplitMonitorCheckSlots {
  return splitMonitorCheckSlots;
}

// Exported for tests: the probe's lightweight check slots.
export function getMonitorCheckSlots(): MonitorCheckSlots {
  return monitorCheckSlots;
}

// Exported for tests: the probe's isolated synthetic check slots (#11745).
export function getSyntheticCheckSlots(): MonitorCheckSlots {
  return syntheticCheckSlots;
}

// Exported for observability & tests: synthetic checks currently queued waiting for a slot (#12027).
export function getSyntheticWaiterCount(): number {
  return syntheticCheckSlots.getWaiting();
}

/*
 * Exported for observability & tests: synthetic checks or claims rejected by
 * backpressure (#12027). Against a server that holds its claim to the
 * synthetic room this probe sends (#12299), none: it hands out no synthetic
 * monitor the lane has no room for, and the probe asks on while it is full.
 */
export function getSyntheticRejectedCount(): number {
  return syntheticRejectedCount;
}

// Exported for tests: how many workers the cron has fetching now.
export function getWorkersFetching(): number {
  return workerRunsInProgress.size;
}

// Exported for tests: the monitors a check of which is running now (#12298).
export function getMonitorsBeingChecked(): Array<string> {
  return Array.from(checksRunningByMonitorId.keys());
}

// Exported for tests: the monitors handed out again that wait for their running check (#12298).
export function getMonitorsWaitingForTheirCheck(): Array<string> {
  return Array.from(checksWaitingByMonitorId.keys());
}

/*
 * Exported for observability & tests: monitors handed out while a check of
 * them was still running, which waited for it to end (#12298).
 */
export function getChecksDeferredForRunningCheck(): number {
  return checksDeferredForRunningCheck;
}

/*
 * Exported for observability & tests: hand-outs that waited for their
 * monitor's running check and were superseded by a newer one (#12298).
 */
export function getChecksSupersededWhileWaiting(): number {
  return checksSupersededWhileWaiting;
}

// Exported for tests: resolves once every check started so far has settled.
export async function whenMonitorChecksSettle(): Promise<void> {
  while (checksInProgress.size > 0) {
    await Promise.allSettled(Array.from(checksInProgress));
  }
}

/*
 * Exported for tests: bounds ONE monitor's full check in time.
 *
 * Promise.race subscribes to both promises, so a check that settles late is
 * still observed and can never surface as an unhandled rejection. It does
 * not — cannot — cancel the check: nothing here can reach into an arbitrary
 * monitor implementation and unwind it. The point is that the PROBE stops
 * waiting: the check's slot is released, and the wedged monitor loses
 * exactly one cycle instead of holding that slot forever.
 */
export async function probeMonitorWithDeadline(
  monitor: Monitor,
  deadlineInMs: number = PROBE_MONITOR_CHECK_TIMEOUT_IN_MS,
): Promise<void> {
  let deadlineTimer: ReturnType<typeof setTimeout> | undefined = undefined;

  const deadline: Promise<never> = new Promise<never>(
    (_resolve: (value: never) => void, reject: (err: Error) => void) => {
      deadlineTimer = setTimeout(() => {
        /*
         * Logged here, at the moment the deadline is crossed, rather than
         * left to the caller: this is the one line that turns a silently
         * skipped cycle into something an operator can grep for.
         */
        logger.error(
          `Monitor ${monitor.id?.toString()} (${monitor.monitorType}) did not finish probing within ${deadlineInMs}ms. Abandoning this check — the monitor implementation is not settling. Raise PROBE_MONITOR_CHECK_TIMEOUT_IN_MS if this monitor legitimately needs longer.`,
        );

        reject(
          new Error(
            `Probing monitor ${monitor.id?.toString()} (${monitor.monitorType}) exceeded the ${deadlineInMs}ms deadline`,
          ),
        );
      }, deadlineInMs);
    },
  );

  /*
   * Within its time budget: 90% of its interval, at most this deadline
   * (MonitorCheckBudget, #12298). Every attempt, retry and traceroute of
   * the check fits in it; the deadline stays, for a check that never
   * settles.
   */
  const budgetInMs: number | null = MonitorCheckBudget.getBudgetInMs({
    monitoringInterval: monitor.monitoringInterval,
    maxInMs: deadlineInMs,
  });

  try {
    return await Promise.race([
      MonitorCheckBudget.run(budgetInMs, () => {
        return MonitorUtil.probeMonitor(monitor);
      }),
      deadline,
    ]);
  } finally {
    /*
     * Always clear it: an un-cleared timer holds the event loop open after
     * an otherwise healthy check.
     */
    if (deadlineTimer) {
      clearTimeout(deadlineTimer);
    }
  }
}

const InitJob: VoidFunction = (): void => {
  BasicCron({
    jobName: "Probe:MonitorFetchList",
    options: {
      schedule: EVERY_MINUTE,
      runOnStartup: true,
    },
    runFunction: async () => {
      try {
        let workers: number = 0;

        while (workers < PROBE_MONITORING_WORKERS) {
          workers++;

          const currentWorker: number = workers;

          if (workerRunsInProgress.has(currentWorker)) {
            logger.debug(
              `Worker ${currentWorker} is still fetching from a previous tick. Skipping this tick for it.`,
            );
            continue;
          }

          workerRunsInProgress.add(currentWorker);

          logger.debug(`Starting worker ${currentWorker}`);

          try {
            new FetchListAndProbe("Worker " + currentWorker, currentWorker)
              .run()
              .catch((err: unknown) => {
                logger.error(`Worker ${currentWorker} failed: `);
                logger.error(err);
              })
              .finally(() => {
                // Free the slot for the next tick — failures included.
                workerRunsInProgress.delete(currentWorker);
              });
          } catch (err) {
            /*
             * Nothing above is expected to throw synchronously, but a slot
             * marked busy for a worker that never actually started would be
             * lost for the lifetime of the process — exactly the leak this
             * guard exists to prevent.
             */
            workerRunsInProgress.delete(currentWorker);
            logger.error(`Worker ${currentWorker} failed to start: `);
            logger.error(err);
          }
        }
      } catch (err) {
        logger.error("Starting workers failed");
        logger.error(err);
      }
    },
  });
};

// Exported for tests: one worker's fetching for one tick.
export class FetchListAndProbe {
  private workerName: string = "";
  // Which of the probe's workers this is, from 1: its moment of the minute.
  private workerNumber: number = 1;

  public constructor(workerName: string, workerNumber: number = 1) {
    this.workerName = workerName;
    this.workerNumber = workerNumber;
  }

  /*
   * Fetches and starts checking monitors until the server has none due for
   * this probe, then resolves. The checks it started run on in their slots.
   */
  public async run(): Promise<void> {
    logger.debug(`Running worker ${this.workerName}`);

    try {
      await this.fetchListAndProbe();

      logger.debug(`Worker ${this.workerName} has nothing more to fetch`);
    } catch (err) {
      logger.error(`Error in worker ${this.workerName}`);
      logger.error(err);
    }
  }

  private async fetchListAndProbe(): Promise<void> {
    /*
     * Each worker asks at its own moment of the minute, the same every
     * minute, so the monitors it is handed are checked a minute apart; and
     * the probes of a server, and the workers of a probe, do not all ask at
     * once (ProbeFetchMoments, issue #11333). It used to wait a new random
     * moment every minute, which put a one-minute monitor's checks 15 to 105
     * seconds apart.
     */
    const offsetMs: number = getWorkerFetchOffsetMs(this.workerNumber);
    const tickMs: number = Date.now();
    const minuteStartMs: number = Math.floor(tickMs / 60000) * 60000;
    const waitMs: number = ProbeFetchMoments.getWaitMs({
      offsetMs: offsetMs,
      nowMs: tickMs,
    });
    logger.debug(
      `${this.workerName} waits ${waitMs} ms for its moment of the minute.`,
    );
    await Sleep.sleep(waitMs);

    /*
     * No monitor is due yet: the answer to the probe's last ask said when
     * the next one comes due, and the hints say none was made due since
     * (ProbePendingWorkGate, #12311). The worker asks at its first moment
     * on or after that, or at the fallback poll.
     */
    if (
      !ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.Monitors, {
        fallbackIntervalMs: MONITOR_FETCH_FALLBACK_INTERVAL_MS,
      })
    ) {
      logger.debug(
        `${this.workerName} does not ask: no monitor of this probe is due yet.`,
      );
      return;
    }

    const askedAt: number = Date.now();
    let handedOut: number = 0;
    let isMoreDue: boolean = false;

    for (;;) {
      // The server asked this probe to wait (ServerBusy): it asks later.
      if (ServerBusy.isBackingOff("monitors")) {
        return;
      }

      /*
       * Backpressure (#12027), against a server that does not hold its
       * claim to the synthetic room this probe sends: with the synthetic
       * lane full - no free slot and its queue full - every synthetic
       * monitor it handed out would be skipped, so the probe asks for
       * nothing, and leaves the work to replicas with room. A server that
       * holds its claim to that room (#12299) is asked on with none: it
       * hands out the probe's other monitors and leaves its synthetic ones
       * due, so a full synthetic lane no longer holds up the probe's
       * Website, API, Ping and Port checks.
       */
      if (splitMonitorCheckSlots.isSyntheticSaturated()) {
        if (!serverHoldsSyntheticLimit) {
          FetchListAndProbe.noteSyntheticBackpressure("claim_backpressure");
          return;
        }

        FetchListAndProbe.warnSyntheticLaneFull();
      }

      const room: number = await this.reserveRoom({ isMoreDue });

      if (room <= 0) {
        return;
      }

      /*
       * Room in the synthetic lane for this batch - free slots and free
       * places in its queue - held while the fetch is out, so workers
       * asking at once never take more than the lane has (#12299).
       */
      const syntheticRoom: number =
        splitMonitorCheckSlots.holdSyntheticRoom(room);

      let fetched: FetchedMonitors | null = null;
      const fetchSentAt: number = Date.now();

      ProbePendingWorkGate.markPolled(
        ProbePendingWorkFeature.Monitors,
        fetchSentAt,
      );

      try {
        fetched = await this.fetchMonitors({
          limit: room,
          syntheticLimit: syntheticRoom,
        });
      } finally {
        if (!fetched) {
          monitorCheckSlots.release(room);
          splitMonitorCheckSlots.releaseSyntheticRoom(syntheticRoom);
        }
      }

      /*
       * What the answer said of the monitors it left (#12311): a failed or
       * busy ask says nothing, so the probe's workers ask on.
       */
      ProbePendingWorkGate.noteAnswer(ProbePendingWorkFeature.Monitors, {
        askedAtMs: fetchSentAt,
        dueInMs: fetched ? fetched.dueInMs : undefined,
      });

      if (!fetched) {
        return;
      }

      serverHoldsSyntheticLimit = fetched.syntheticLimitHeld;

      const monitors: Array<Monitor> = fetched.monitors;

      this.startChecks(monitors, room, syntheticRoom);
      handedOut += monitors.length;

      /*
       * A short batch: the server handed out every monitor that was due for
       * this probe, so nothing waits for this worker until the next minute.
       * How long the round took moves the probe's moments: earlier when it
       * ran past the next minute (ProbeFetchMomentKeeper, issue #11508).
       */
      if (monitors.length < room) {
        this.noteRound({
          minuteStartMs: minuteStartMs,
          offsetMs: offsetMs,
          roundMs: Date.now() - askedAt,
          handedOut: handedOut,
        });
        return;
      }

      isMoreDue = true;

      logger.debug(
        `${this.workerName} was handed a full batch of ${monitors.length} monitors; more may be due, so it asks again.`,
      );
    }
  }

  /*
   * A round that ended with a short batch, for the probe's moments. Says so
   * when it brings them earlier: once a round, and only while they move.
   */
  private noteRound(data: {
    minuteStartMs: number;
    offsetMs: number;
    roundMs: number;
    handedOut: number;
  }): void {
    const moved: { earlierByMs: number; hasMovedEarlier: boolean } =
      fetchMoments.noteRound({
        workerNumber: this.workerNumber,
        minuteStartMs: data.minuteStartMs,
        offsetMs: data.offsetMs,
        roundMs: data.roundMs,
        handedOut: data.handedOut,
      });

    if (moved.hasMovedEarlier) {
      logger.info(
        `${this.workerName}'s round took ${Math.round(data.roundMs / 1000)} s from ${Math.round(data.offsetMs / 1000)} s into the minute, so it ran into the next one: this probe's workers now ask for their monitors ${Math.round(moved.earlierByMs / 1000)} s earlier in the minute, so a round ends before the next minute begins and no monitor misses one.`,
      );
    }
  }

  /*
   * Room for the next fetch. When the last batch was full, monitors are
   * waiting for it: a wait of MONITOR_WAIT_WARNING_AFTER_MS or more means
   * the probe is checking all it may at once and they are checked late.
   */
  private async reserveRoom(data: { isMoreDue: boolean }): Promise<number> {
    const startedAt: number = Date.now();

    const room: number = await monitorCheckSlots.reserve(
      PROBE_MONITOR_FETCH_LIMIT,
      MONITOR_ROOM_TO_ASK,
    );

    const waitedInMs: number = Date.now() - startedAt;

    if (data.isMoreDue && waitedInMs >= MONITOR_WAIT_WARNING_AFTER_MS) {
      FetchListAndProbe.warnAboutWaiting(waitedInMs);
    }

    return room;
  }

  private static warnAboutWaiting(waitedInMs: number): void {
    const now: number = Date.now();

    if (
      lastWaitWarningAt !== null &&
      now - lastWaitWarningAt < MONITOR_WAIT_WARNING_EVERY_MS
    ) {
      return;
    }

    lastWaitWarningAt = now;

    logger.warn(
      `This probe is running all ${MONITOR_CHECKS_AT_ONCE} monitor checks it may run at once, and more monitors are due: they waited ${Math.round(waitedInMs / 1000)} s for room, so they are checked later than their interval. Raise PROBE_MONITORING_WORKERS (now ${PROBE_MONITORING_WORKERS}) or PROBE_MONITOR_FETCH_LIMIT (now ${PROBE_MONITOR_FETCH_LIMIT}) to check more at once, give the probe more CPU, or run another probe.`,
    );
  }

  private static noteSyntheticBackpressure(
    reason: "waiter_queue_full" | "claim_backpressure",
  ): void {
    syntheticRejectedCount++;

    if (
      typeof Telemetry.isMetricsEnabled === "function" &&
      Telemetry.isMetricsEnabled() &&
      typeof AppMetrics.getProbeSyntheticRejectedCounter === "function"
    ) {
      try {
        AppMetrics.getProbeSyntheticRejectedCounter().add(1, { reason });
      } catch {
        // Ignore metrics errors.
      }
    }

    if (!FetchListAndProbe.isTimeToWarnAboutSyntheticLane()) {
      return;
    }

    logger.warn(
      `Synthetic monitor queue is full (${syntheticCheckSlots.getInUse()}/${syntheticCheckSlots.getCapacity()} running, ${syntheticCheckSlots.getWaiting()}/${syntheticCheckSlots.getMaxWaiters()} waiting); applying backpressure (${reason}) so probe memory stays bounded. ${SyntheticMemoryBudgetFitter.laneFullAdvice(PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET.memoryLimitBytes)}`,
    );
  }

  /*
   * The synthetic lane is full, and the server holds its claim to the room
   * this probe sends (#12299): nothing is skipped - the synthetic monitors
   * due for this probe wait at the server until the lane has room - but
   * they are checked late, so the probe says so, as often as it warns of
   * skipped ones.
   */
  private static warnSyntheticLaneFull(): void {
    if (!FetchListAndProbe.isTimeToWarnAboutSyntheticLane()) {
      return;
    }

    logger.warn(
      `Synthetic monitor queue is full (${syntheticCheckSlots.getInUse()}/${syntheticCheckSlots.getCapacity()} running, ${syntheticCheckSlots.getWaiting()}/${syntheticCheckSlots.getMaxWaiters()} waiting): synthetic monitors due for this probe wait at the server until it has room, so they are checked later than their interval. This probe's other monitors are still checked. ${SyntheticMemoryBudgetFitter.laneFullAdvice(PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET.memoryLimitBytes)}`,
    );
  }

  // At most one synthetic lane warning every MONITOR_WAIT_WARNING_EVERY_MS.
  private static isTimeToWarnAboutSyntheticLane(): boolean {
    const now: number = Date.now();

    if (
      lastSyntheticBackpressureWarnAt !== null &&
      now - lastSyntheticBackpressureWarnAt < MONITOR_WAIT_WARNING_EVERY_MS
    ) {
      return false;
    }

    lastSyntheticBackpressureWarnAt = now;

    return true;
  }

  /*
   * Up to `limit` of this probe's due monitors, at most `syntheticLimit` of
   * them synthetic, claimed for it by the server; null when there are none
   * to be had now - the server was busy, or the fetch failed - and the
   * worker stops until its next tick.
   */
  private async fetchMonitors(data: {
    limit: number;
    syntheticLimit: number;
  }): Promise<FetchedMonitors | null> {
    try {
      logger.debug("Fetching monitor list");

      const monitorListUrl: URL = URL.fromString(
        PROBE_INGEST_URL.toString(),
      ).addRoute("/monitor/list");

      const result: HTTPResponse<JSONArray> | HTTPErrorResponse =
        await API.fetch<JSONArray>({
          method: HTTPMethod.POST,
          url: monitorListUrl,
          data: {
            ...ProbeAPIRequest.getDefaultRequestBody(),
            limit: data.limit,
            [PROBE_SYNTHETIC_LIMIT_FIELD]: data.syntheticLimit,
          },
          headers: {},
          options: ProbeAPIRequest.getDefaultRequestOptions(monitorListUrl),
        });

      /*
       * Not the list itself: the monitors in it hold their secrets' values,
       * filled in by the server, which the logger's redaction (by field
       * name) cannot all tell apart.
       */
      logger.debug("Fetched monitor list");

      /*
       * The server is too busy to hand out monitors now: nothing was
       * claimed, they stay due, and this probe asks again once the wait it
       * was given has passed.
       */
      if (ServerBusy.isBusyAnswer(result)) {
        ServerBusy.note("monitors", result);
        return null;
      }

      if (result instanceof HTTPErrorResponse) {
        logger.error(
          `Fetching the monitor list failed: the server answered ${result.statusCode}. This probe asks again at its next tick.`,
        );
        logger.error(result.data);
        return null;
      }

      return {
        monitors: BaseModel.fromJSONArray(
          Array.isArray(result.data) ? (result.data as JSONArray) : [],
          Monitor,
        ),
        syntheticLimitHeld: ProbeSyntheticClaimLimit.wasApplied(result.headers),
        dueInMs: ProbeMonitorsDue.readDueInMs(result.headers),
      };
    } catch (err) {
      logger.error("Error in fetching monitor list");
      logger.error(err);

      if (err instanceof APIException) {
        logger.error("API Exception Error");
        logger.error(JSON.stringify((err as APIException).error, null, 2));
      }

      return null;
    }
  }

  /*
   * Starts every monitor the server handed out, each in a slot of its own.
   * `room` slots were reserved for them: the ones not needed go back, and
   * any monitor past them - a server that handed out more than it was asked
   * for - takes a slot anyway, since the server claimed it. `syntheticRoom`
   * places in the synthetic lane were held for the synthetic ones (#12299):
   * each takes one, and the rest go back.
   */
  private startChecks(
    monitors: Array<Monitor>,
    room: number,
    syntheticRoom: number = 0,
  ): void {
    if (monitors.length > room) {
      monitorCheckSlots.take(monitors.length - room);
    } else {
      monitorCheckSlots.release(room - monitors.length);
    }

    // The synthetic room held for this batch that no synthetic monitor has taken.
    let heldSyntheticRoom: number = Math.max(0, syntheticRoom);

    for (const monitor of monitors) {
      const monitorId: string | null = monitor.id
        ? monitor.id.toString()
        : null;

      /*
       * A check of this monitor is still running (#12298): this one waits
       * for it, and starts in its slot when it ends (endCheck). Its own slot
       * goes back now - and a synthetic one's place in the lane with the
       * rest of the batch's, below.
       */
      if (monitorId && checksRunningByMonitorId.has(monitorId)) {
        monitorCheckSlots.release(1);
        FetchListAndProbe.deferUntilRunningCheckEnds(monitorId, monitor);
        continue;
      }

      const lane: MonitorCheckLane = SplitMonitorCheckSlots.laneForMonitorType(
        monitor.monitorType,
      );

      if (lane === MonitorCheckLane.Synthetic) {
        ensureSyntheticSlotGaugesRegistered();

        /*
         * Synthetic (Playwright) checks move immediately to their own isolated
         * slot lane so slow browser executions never starve lightweight
         * HTTP/API/Ping/TCP/DNS workers (#11745). The waiter queue is strictly
         * bounded (#12027) so synthetic backlogs never OOM the probe.
         */
        monitorCheckSlots.release(1);

        /*
         * Its place in the lane: one held for this batch. Past those - a
         * server from before #12299, which hands out synthetic monitors
         * whatever room it was sent - it takes a place if the lane has one,
         * as before #12299 (startSyntheticCheck).
         */
        if (heldSyntheticRoom > 0) {
          heldSyntheticRoom--;
        } else {
          splitMonitorCheckSlots.takeSyntheticRoom(1);
        }

        this.startSyntheticCheck(monitor);
        continue;
      }

      this.startLightweightCheck(monitor);
    }

    // The room held for synthetic monitors the server did not hand out.
    splitMonitorCheckSlots.releaseSyntheticRoom(heldSyntheticRoom);
  }

  /*
   * A lightweight check that has its slot: it runs, and gives the slot to
   * the next check of its monitor, or back (endCheck). Every check carries
   * its own deadline (probeMonitorWithDeadline): without one, a single
   * monitor implementation that never settles holds its slot forever.
   */
  private startLightweightCheck(monitor: Monitor): void {
    const monitorId: string | null = FetchListAndProbe.idOf(monitor);

    const check: Promise<void> = this.probeAndLogMonitor(monitor)
      .catch((err: unknown) => {
        logger.error(err);
      })
      .finally(() => {
        checksInProgress.delete(check);
        this.endCheck({
          monitorId: monitorId,
          check: check,
          lane: MonitorCheckLane.Lightweight,
        });
      });

    checksInProgress.add(check);

    if (monitorId) {
      checksRunningByMonitorId.set(monitorId, check);
    }
  }

  /*
   * A synthetic check that has its place in the lane: it waits for a
   * synthetic slot, runs, and gives back the slot and its place.
   */
  private startSyntheticCheck(monitor: Monitor): void {
    const reservation: Promise<number> | null = syntheticCheckSlots.tryReserve(
      1,
      1,
    );

    if (!reservation) {
      /*
       * No free slot and no place in the queue. Not while the servers this
       * probe asks hold their claims to the room it sends: every synthetic
       * monitor then comes with the place held for it. A server from before
       * #12299 hands them out past that room - during an upgrade, into
       * places held for another worker's fetch - and one past the lane's
       * last place is skipped, as it always was, and counted: the server
       * has moved it on, so it goes unchecked for this interval.
       */
      splitMonitorCheckSlots.releaseSyntheticRoom(1);
      FetchListAndProbe.noteSyntheticBackpressure("waiter_queue_full");
      return;
    }

    const syntheticCheck: Promise<void> = reservation
      .then(async (taken: number): Promise<void> => {
        if (taken <= 0) {
          return;
        }
        try {
          await this.probeAndLogMonitor(monitor);
        } finally {
          syntheticCheckSlots.release(taken);
        }
      })
      .catch((err: unknown) => {
        logger.error(err);
      })
      .finally(() => {
        checksInProgress.delete(syntheticCheck);
        this.endCheck({
          monitorId: FetchListAndProbe.idOf(monitor),
          check: syntheticCheck,
          lane: MonitorCheckLane.Synthetic,
        });
      });

    checksInProgress.add(syntheticCheck);

    const monitorId: string | null = FetchListAndProbe.idOf(monitor);

    if (monitorId) {
      checksRunningByMonitorId.set(monitorId, syntheticCheck);
    }
  }

  /*
   * A check has ended (#12298). The newest hand-out of its monitor that
   * waited for it starts now, in its slot - a synthetic one in its place in
   * the synthetic lane; otherwise the slot, or the place, goes back.
   */
  private endCheck(data: {
    monitorId: string | null;
    check: Promise<void>;
    lane: MonitorCheckLane;
  }): void {
    let next: Monitor | undefined = undefined;

    if (
      data.monitorId &&
      checksRunningByMonitorId.get(data.monitorId) === data.check
    ) {
      checksRunningByMonitorId.delete(data.monitorId);
      next = checksWaitingByMonitorId.get(data.monitorId);
      checksWaitingByMonitorId.delete(data.monitorId);
    }

    const nextLane: MonitorCheckLane | null = next
      ? SplitMonitorCheckSlots.laneForMonitorType(next.monitorType)
      : null;

    if (nextLane !== data.lane) {
      // The slot, or the place, goes back: no check of its lane follows.
      if (data.lane === MonitorCheckLane.Synthetic) {
        splitMonitorCheckSlots.releaseSyntheticRoom(1);
      } else {
        monitorCheckSlots.release(1);
      }

      // A monitor whose type changed in between takes one in its own lane.
      if (nextLane === MonitorCheckLane.Synthetic) {
        splitMonitorCheckSlots.takeSyntheticRoom(1);
      } else if (nextLane === MonitorCheckLane.Lightweight) {
        monitorCheckSlots.take(1);
      }
    }

    if (!next) {
      return;
    }

    if (nextLane === MonitorCheckLane.Synthetic) {
      ensureSyntheticSlotGaugesRegistered();
      this.startSyntheticCheck(next);
      return;
    }

    this.startLightweightCheck(next);
  }

  private static idOf(monitor: Monitor): string | null {
    return monitor.id ? monitor.id.toString() : null;
  }

  /*
   * A monitor handed out while a check of it is still running: it waits for
   * that check to end, in place of any hand-out of it that waited before -
   * the newest carries the monitor as it is now. Counted, and said at warn
   * at most every MONITOR_WAIT_WARNING_EVERY_MS: a check that runs past its
   * interval puts its monitor's next check late.
   */
  private static deferUntilRunningCheckEnds(
    monitorId: string,
    monitor: Monitor,
  ): void {
    const isSuperseding: boolean = checksWaitingByMonitorId.has(monitorId);

    checksWaitingByMonitorId.set(monitorId, monitor);
    checksDeferredForRunningCheck++;

    if (isSuperseding) {
      checksSupersededWhileWaiting++;
    }

    FetchListAndProbe.countOverlap(monitor, "deferred");

    if (isSuperseding) {
      FetchListAndProbe.countOverlap(monitor, "superseded");
    }

    const now: number = Date.now();

    if (
      lastDeferredForRunningCheckWarnAt !== null &&
      now - lastDeferredForRunningCheckWarnAt < MONITOR_WAIT_WARNING_EVERY_MS
    ) {
      logger.debug(
        `Monitor ${monitorId} (${monitor.monitorType}) was handed out while its last check is still running: it is checked once that check ends.`,
      );
      return;
    }

    lastDeferredForRunningCheckWarnAt = now;

    logger.warn(
      `Monitor ${monitorId} (${monitor.monitorType}) was handed out while its last check is still running: it is checked once that check ends, not twice at once (${checksDeferredForRunningCheck} such hand-outs on this probe so far, ${checksSupersededWhileWaiting} of them superseded by a newer one while they waited). A check that runs past its monitor's interval puts the monitor's next check late: lower the step's timeout or retries, or lengthen the interval.`,
    );
  }

  private static countOverlap(
    monitor: Monitor,
    outcome: "deferred" | "superseded",
  ): void {
    if (
      typeof Telemetry.isMetricsEnabled !== "function" ||
      !Telemetry.isMetricsEnabled() ||
      typeof AppMetrics.getProbeCheckOverlapCounter !== "function"
    ) {
      return;
    }

    try {
      AppMetrics.getProbeCheckOverlapCounter().add(1, {
        "monitor.type": monitor.monitorType?.toString() || "unknown",
        outcome: outcome,
      });
    } catch {
      // Ignore metrics errors.
    }
  }

  /*
   * Each check consumes its result or error at once and resolves void, so a
   * slow check never holds on to another check's response.
   *
   * The log names the monitor by its id, never the monitor itself: its
   * steps hold the values of its secrets, filled in by the server, and the
   * values it hands this probe to hide (#10875).
   */
  private async probeAndLogMonitor(monitor: Monitor): Promise<void> {
    try {
      await probeMonitorWithDeadline(monitor);
      logger.debug(`Probed monitor ${monitor.id?.toString()}`);
    } catch (err) {
      logger.error("Error in probing monitor:");
      logger.error(err);
    }
  }
}

export default InitJob;
