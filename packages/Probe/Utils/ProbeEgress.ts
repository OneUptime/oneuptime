import ProbeEgressTarget, { ProbeEgressCheckTarget } from "./ProbeEgressTarget";
import logger from "Common/Server/Utils/Logger";
import { ProbeEgress as ProbeEgressReport } from "Common/Types/Probe/ProbeEgress";
import { AsyncLocalStorage, AsyncResource } from "async_hooks";

/*
 * WHETHER THIS PROBE STILL HAS ITS WAY OUT TO THE INTERNET (#12957,
 * Common/Types/Probe/ProbeEgress).
 *
 * OneUptime Cloud's probes ask well-known sites whether they can reach them
 * before they report a failed check of a public address, and hold the
 * result when they cannot (OnlineCheck). A self-hosted probe did not ask,
 * so that one in an air-gapped network is never called offline - and one
 * that lost its uplink turned it into one incident per monitor.
 *
 * Now a self-hosted probe learns. When it starts, and every ten minutes, it
 * asks the same sites over HTTPS, through its own proxy settings
 * (OnlineCheck.checkWebsiteReferences):
 *
 *   - One that has not reached them since it started is taken to be
 *     air-gapped: its failed checks are reported as they always were.
 *   - One that reached them and then cannot has lost its internet access.
 *     It logs one line, and reports when and why with its check-ins
 *     (getReport). Until it reaches them again it holds the results of
 *     failed checks of public addresses, as Cloud's probes do, and still
 *     reports those of private ones (ProbeEgressTarget) - unless
 *     PROBE_HOLD_RESULTS_WHEN_OFFLINE is false.
 *
 * A failed check of a public address asks the sites again, sharing the
 * question with the checks failing with it (OnlineCheck), so a probe holds
 * the results from its first failed check on - not ten minutes later.
 *
 * Only the checks it was handed to run on schedule are held
 * (runForCheck): never a Test Monitor run, whose result someone is waiting
 * to read, nor the probe's own startup self-checks.
 */

export const PROBE_EGRESS_CHECK_INTERVAL_MS: number = 10 * 60 * 1000;

// The held monitors it counts; past it, the count stops.
const MAX_HELD_MONITORS_COUNTED: number = 100000;

// What the reference sites answered: whether one was reached, and if none, why.
export interface ReferenceSitesVerdict {
  isOnline: boolean;
  error: string | null;
}

export type ReferenceSitesCheck = () => Promise<ReferenceSitesVerdict>;

const scheduledCheck: AsyncLocalStorage<ProbeEgressCheckTarget> =
  new AsyncLocalStorage<ProbeEgressCheckTarget>();

/*
 * The scope the probe loaded this in, outside any check. A failed check
 * asks the reference sites from it, so what is left of the check's time
 * budget (MonitorCheckBudget) does not cut the question short: a probe
 * with its internet access must not be taken for one without.
 */
const outsideAnyCheck: AsyncResource = new AsyncResource("ProbeEgress");

export default class ProbeEgress {
  // PROBE_HOLD_RESULTS_WHEN_OFFLINE, as start is handed it.
  private static holdsResults: boolean = false;
  private static hasReached: boolean = false;
  private static reachable: boolean = false;
  private static lostAt: Date | null = null;
  private static error: string | null = null;
  private static checkedAt: Date | null = null;
  private static heldMonitorIds: Set<string> = new Set<string>();
  private static timer: ReturnType<typeof setInterval> | null = null;

  // Runs a check this probe was handed to run on schedule.
  public static runForCheck<T>(
    target: ProbeEgressCheckTarget,
    check: () => Promise<T>,
  ): Promise<T> {
    return scheduledCheck.run(target, check);
  }

  /*
   * Asks the reference sites now, and every ten minutes after. Until it is
   * started, a probe holds nothing.
   */
  public static start(data: {
    checkReferenceSites: ReferenceSitesCheck;
    holdsResults: boolean;
    intervalMs?: number | undefined;
  }): void {
    if (ProbeEgress.timer) {
      return;
    }

    ProbeEgress.holdsResults = data.holdsResults;

    const learn: () => void = (): void => {
      ProbeEgress.learn(data.checkReferenceSites).catch((err: unknown) => {
        logger.debug(
          `Could not ask the reference sites whether this probe reaches the internet: ${err instanceof Error ? err.message : String(err)}`,
        );
      });
    };

    ProbeEgress.timer = setInterval(
      learn,
      data.intervalMs ?? PROBE_EGRESS_CHECK_INTERVAL_MS,
    );
    ProbeEgress.timer.unref?.();
    learn();
  }

  public static stop(): void {
    if (ProbeEgress.timer) {
      clearInterval(ProbeEgress.timer);
      ProbeEgress.timer = null;
    }
  }

  public static async learn(
    checkReferenceSites: ReferenceSitesCheck,
  ): Promise<void> {
    ProbeEgress.record(await checkReferenceSites());
  }

  // Notes what the reference sites answered, and says so once when it changes.
  public static record(
    verdict: ReferenceSitesVerdict,
    now: Date = new Date(),
  ): void {
    ProbeEgress.checkedAt = now;
    ProbeEgress.reachable = verdict.isOnline;

    if (verdict.isOnline) {
      ProbeEgress.error = null;

      if (ProbeEgress.lostAt) {
        logger.info(
          `This probe reaches the internet again, after losing its access at ${ProbeEgress.lostAt.toISOString()}.${ProbeEgress.holdsResults ? ` The ${ProbeEgress.heldMonitorIds.size} monitors of public addresses whose failed checks it held are judged again.` : ""}`,
        );
      }

      ProbeEgress.hasReached = true;
      ProbeEgress.lostAt = null;
      ProbeEgress.heldMonitorIds.clear();
      return;
    }

    ProbeEgress.error = verdict.error;

    // Air-gapped, or not yet reached: as it always was.
    if (!ProbeEgress.hasReached || ProbeEgress.lostAt) {
      return;
    }

    ProbeEgress.lostAt = now;

    logger.warn(
      `This probe lost its internet access: it reached none of the reference sites it reached before (${verdict.error || "no answer"}). ${
        ProbeEgress.holdsResults
          ? "Until it reaches them again it holds the results of failed checks of public addresses, so their monitors keep their status, and still reports those of private addresses. Set PROBE_HOLD_RESULTS_WHEN_OFFLINE=false to report them all."
          : "Its failed checks of public addresses are reported as they are (PROBE_HOLD_RESULTS_WHEN_OFFLINE=false)."
      }`,
    );
  }

  /*
   * Whether a check that failed may be reported (OnlineCheck, on a
   * self-hosted probe): false only for a check this probe runs on schedule,
   * of a public address, while it holds results and has lost the internet
   * access it had.
   */
  public static async canReportFailedCheck(
    checkReferenceSites: ReferenceSitesCheck,
  ): Promise<boolean> {
    const target: ProbeEgressCheckTarget | undefined =
      scheduledCheck.getStore();

    if (!target || !ProbeEgress.holdsResults || !ProbeEgress.hasReached) {
      return true;
    }

    if (!(await ProbeEgressTarget.isPublic(target))) {
      return true;
    }

    let verdict: ReferenceSitesVerdict;

    try {
      verdict = await outsideAnyCheck.runInAsyncScope(
        (): Promise<ReferenceSitesVerdict> => {
          return checkReferenceSites();
        },
      );
    } catch (err) {
      // It could not ask: the failure is reported, as it would have been.
      logger.debug(
        `Could not ask the reference sites whether this probe reaches the internet: ${err instanceof Error ? err.message : String(err)}`,
      );
      return true;
    }

    ProbeEgress.record(verdict);

    if (verdict.isOnline) {
      return true;
    }

    if (ProbeEgress.heldMonitorIds.size < MAX_HELD_MONITORS_COUNTED) {
      ProbeEgress.heldMonitorIds.add(target.monitorId);
    }

    return false;
  }

  // As its check-ins report it: none until it has asked once.
  public static getReport(): ProbeEgressReport | undefined {
    if (!ProbeEgress.checkedAt) {
      return undefined;
    }

    return {
      reachable: ProbeEgress.reachable,
      hasReached: ProbeEgress.hasReached,
      lostAt: ProbeEgress.lostAt ? ProbeEgress.lostAt.toISOString() : null,
      error: ProbeEgress.error,
      holdsResults: ProbeEgress.holdsResults,
      heldMonitorCount: ProbeEgress.heldMonitorIds.size,
      checkedAt: ProbeEgress.checkedAt.toISOString(),
    };
  }

  public static resetForTests(
    options: { holdsResults?: boolean | undefined } = {},
  ): void {
    ProbeEgress.stop();
    ProbeEgress.holdsResults = options.holdsResults ?? false;
    ProbeEgress.hasReached = false;
    ProbeEgress.reachable = false;
    ProbeEgress.lostAt = null;
    ProbeEgress.error = null;
    ProbeEgress.checkedAt = null;
    ProbeEgress.heldMonitorIds.clear();
  }
}
