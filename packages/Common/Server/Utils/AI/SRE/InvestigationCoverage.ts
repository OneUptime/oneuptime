import { createHash } from "crypto";
import ObjectID from "../../../../Types/ObjectID";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../Types/AI/AIRunType";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { Blue500 } from "../../../../Types/BrandColors";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Alert from "../../../../Models/DatabaseModels/Alert";
import { AlertFeedEventType } from "../../../../Models/DatabaseModels/AlertFeed";
import AIRunService from "../../../Services/AIRunService";
import AlertService from "../../../Services/AlertService";
import AlertFeedService from "../../../Services/AlertFeedService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import Semaphore, { SemaphoreMutex } from "../../../Infrastructure/Semaphore";
import ReadAudienceReader, {
  ReadNarrowingPermissions,
} from "../../ReadAudience/ReadAudienceReader";
import RemediationHandoff from "./RemediationHandoff";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";

/*
 * AI SRE - ONE INVESTIGATION OF A SIGNAL AT A TIME (#12350).
 *
 * A flapping monitor or an alert storm opens alert after alert of the same
 * signal, and every new alert used to start a full investigation of its
 * own: the same root cause analysis, written again and again, each one
 * paid for, each one holding a worker. Now a new alert of a signal
 * OneUptime AI is already investigating - an alert investigation of the
 * same monitor, from the same criteria and series, Queued or Running -
 * joins that investigation instead: the run covers it. When the run
 * completes, its report is posted on the timeline of every alert it
 * covers, and when it settles, however it settles, every one of them is
 * handed to auto remediation, as the run's own alert is. The alert's AI
 * card says which alert's investigation covers it (covered_by_investigation).
 *
 * This is no limit (#6440): nothing is left uninvestigated, and a repeat
 * signal once the investigation has settled is investigated again. The
 * opt-in cooldown (AIWorkloadLimits) is what keeps a settled one from being
 * repeated.
 *
 * Only what reads the same to the same people joins:
 *
 *   - the same signal: the same monitor, the criteria that opened the alert
 *     (Alert.createdCriteriaId) and the series it is about
 *     (Alert.seriesFingerprint). Two criteria of one monitor (slow, then
 *     down), or two hosts of one metric monitor, are two signals, each
 *     investigated. An alert with no monitor never joins;
 *   - the same LLM provider pick (an AI rule's, AIRun.llmProviderId);
 *   - the same readers: neither alert is private, and nobody's reads are
 *     narrowed in the project, by owner or by label
 *     (ReadAudienceReader.readNarrowingPermissions, #9576). Everyone who
 *     may read one of the alerts then reads the other, so the report
 *     written about one shows nobody what they may not read. A project
 *     that narrows somebody's reads investigates each alert, as before;
 *   - an alert whose investigation would start at once: one an AI rule
 *     makes wait (InvestigationRuleWait) starts its own after the wait, as
 *     before, since its auto remediation did not wait for it.
 *
 * A storm's alerts arrive together, and each would find no run of its
 * signal in flight and start one. So the first alert's run is created
 * under a lock of the signal (Semaphore), and every alert looks for a run
 * to join again under that lock before it starts one. The lock is taken
 * only when no run was found without it: once the first run exists, the
 * rest of the storm joins it without waiting on each other. A lock that
 * cannot be taken leaves the alert to start its own run, as before.
 *
 * Joining is one conditional UPDATE of the run's row (AIRunService
 * .coverAlert): it adds the alert while the run is Queued or Running, and
 * covers fewer than MAX_ALERTS_COVERED_PER_RUN alerts. The run's terminal
 * transitions are conditional UPDATEs of the same row, so an alert joins
 * before the run settles, and whoever settles it reads the alert, or does
 * not join at all and starts its own run. A run that covers as many
 * alerts as it may takes no more: the next alert of the storm starts a
 * run of its own, which the ones after it join - so one settlement posts
 * to and hands off at most that many alerts.
 *
 * The report is posted on a covered alert's timeline as its own alert's is,
 * without a second post to Slack or Microsoft Teams: the covering alert's
 * report went there already, and a storm's would repeat it once per alert.
 */

// The most alerts one run covers: what one settlement posts to and hands off.
export const MAX_ALERTS_COVERED_PER_RUN: number = 200;

/*
 * The most runs of a signal read when looking for one to join, oldest
 * first: more than one only when the first covers as many alerts as it may
 * or another provider's run is in flight.
 */
export const MAX_COVERING_RUNS_READ: number = 10;

export const INVESTIGATION_COVERAGE_LOCK_NAMESPACE: string =
  "InvestigationCoverage";

// What makes two alerts the same signal.
export interface AlertSignal {
  // The monitor that opened the alert.
  monitorId: ObjectID;
  // The monitor's criteria that opened it (Alert.createdCriteriaId).
  criteriaId?: string | undefined;
  // The series it is about (Alert.seriesFingerprint).
  seriesFingerprint?: string | undefined;
}

// A run in flight that a new alert of its signal may join.
export interface CoveringRun {
  runId: ObjectID;
  // The alert the run investigates.
  alertId: ObjectID;
  // That alert's number, as the Dashboard numbers alerts (ALT-42, #42).
  alertNumber?: string | undefined;
}

export type CoverageOutcome =
  | {
      covered: true;
      coveringRun: CoveringRun;
    }
  | {
      covered: false;
      // The run started for the alert, or null when none was.
      enqueuedRunId: ObjectID | null;
    };

// What a run covers, read once it has settled.
export interface RunCoverage {
  // The alert the run investigates.
  coveringAlertId: ObjectID | null;
  // The alerts that joined it, each once.
  coveredAlertIds: Array<ObjectID>;
}

// Two optional values of a signal are the same when both are unset, or equal.
function isSameSignalValue(
  first: string | null | undefined,
  second: string | null | undefined,
): boolean {
  return (first || null) === (second || null);
}

export default class InvestigationCoverage {
  // The lock of a signal: its project, monitor, criteria and series.
  public static getLockKey(data: {
    projectId: ObjectID;
    signal: AlertSignal;
  }): string {
    const criteriaAndSeries: string = createHash("sha256")
      .update(
        JSON.stringify([
          data.signal.criteriaId || null,
          data.signal.seriesFingerprint || null,
        ]),
      )
      .digest("hex")
      .slice(0, 32);

    return `${data.projectId.toString()}-${data.signal.monitorId.toString()}-${criteriaAndSeries}`;
  }

  /*
   * The alert investigations of the signal in flight that a new alert of
   * it may join, oldest first: Queued or Running, with the same LLM
   * provider pick, about another alert of the signal that is not private.
   */
  @CaptureSpan()
  public static async findCoveringRuns(data: {
    projectId: ObjectID;
    alertId: ObjectID;
    signal: AlertSignal;
    llmProviderId?: ObjectID | undefined;
  }): Promise<Array<CoveringRun>> {
    const runs: Array<AIRun> = await AIRunService.findBy({
      query: {
        projectId: data.projectId,
        monitorId: data.signal.monitorId,
        runType: AIRunType.Investigation,
        status: QueryHelper.any([AIRunStatus.Queued, AIRunStatus.Running]),
        triggeredByAlertId: QueryHelper.notNull(),
        triggeredByIncidentId: QueryHelper.isNull(),
        llmProviderId: data.llmProviderId || QueryHelper.isNull(),
      },
      select: {
        _id: true,
        triggeredByAlertId: true,
      },
      sort: {
        createdAt: SortOrder.Ascending,
      },
      limit: MAX_COVERING_RUNS_READ,
      skip: 0,
      props: { isRoot: true },
    });

    const alertIds: Array<ObjectID> = [];

    for (const run of runs) {
      if (
        run.triggeredByAlertId &&
        run.triggeredByAlertId.toString() !== data.alertId.toString()
      ) {
        alertIds.push(run.triggeredByAlertId);
      }
    }

    if (alertIds.length === 0) {
      return [];
    }

    const alerts: Array<Alert> = await AlertService.findBy({
      query: {
        projectId: data.projectId,
        _id: QueryHelper.any(alertIds),
      },
      select: {
        _id: true,
        createdCriteriaId: true,
        seriesFingerprint: true,
        isPrivate: true,
        alertNumber: true,
        alertNumberWithPrefix: true,
      },
      limit: alertIds.length,
      skip: 0,
      props: { isRoot: true },
    });

    const alertsById: Map<string, Alert> = new Map<string, Alert>();

    for (const alert of alerts) {
      if (alert.id) {
        alertsById.set(alert.id.toString(), alert);
      }
    }

    const coveringRuns: Array<CoveringRun> = [];

    for (const run of runs) {
      const alert: Alert | undefined = run.triggeredByAlertId
        ? alertsById.get(run.triggeredByAlertId.toString())
        : undefined;

      if (
        !run.id ||
        !alert?.id ||
        alert.id.toString() === data.alertId.toString() ||
        alert.isPrivate === true ||
        !isSameSignalValue(alert.createdCriteriaId, data.signal.criteriaId) ||
        !isSameSignalValue(
          alert.seriesFingerprint,
          data.signal.seriesFingerprint,
        )
      ) {
        continue;
      }

      const alertNumber: string | undefined =
        alert.alertNumberWithPrefix ||
        (alert.alertNumber !== undefined && alert.alertNumber !== null
          ? `#${alert.alertNumber}`
          : undefined);

      coveringRuns.push({
        runId: run.id,
        alertId: alert.id,
        ...(alertNumber ? { alertNumber } : {}),
      });
    }

    return coveringRuns;
  }

  /*
   * Whether everyone who may read one of the project's alerts that are not
   * private may read every other: nobody's reads are narrowed in the
   * project, by owner or by label (#9576).
   */
  @CaptureSpan()
  public static async isEveryAlertReadAlike(
    projectId: ObjectID,
  ): Promise<boolean> {
    const narrowing: ReadNarrowingPermissions =
      await ReadAudienceReader.readNarrowingPermissions(projectId);

    return (
      narrowing.ownedOnlyPermissions.length === 0 &&
      narrowing.labelledPermissions.length === 0
    );
  }

  /*
   * A new alert of `signal`, whose investigation would start now: it joins
   * an investigation of its signal in flight, or `enqueue` starts its own.
   * Never throws for the coverage's own reads and lock: whatever fails
   * there leaves the alert to start its own run, as before #12350.
   */
  @CaptureSpan()
  public static async coverOrEnqueue(data: {
    projectId: ObjectID;
    alertId: ObjectID;
    signal: AlertSignal;
    llmProviderId?: ObjectID | undefined;
    // Starts the alert's own run: the run's id, or null when none started.
    enqueue: () => Promise<ObjectID | null>;
  }): Promise<CoverageOutcome> {
    const startOwnRun: () => Promise<CoverageOutcome> =
      async (): Promise<CoverageOutcome> => {
        return { covered: false, enqueuedRunId: await data.enqueue() };
      };

    // Read once, and only when there is a run to join.
    const readers: { areAlike: boolean | null } = { areAlike: null };

    const join: () => Promise<CoveringRun | null> =
      async (): Promise<CoveringRun | null> => {
        const coveringRuns: Array<CoveringRun> = await this.findCoveringRuns({
          projectId: data.projectId,
          alertId: data.alertId,
          signal: data.signal,
          llmProviderId: data.llmProviderId,
        });

        if (coveringRuns.length === 0) {
          return null;
        }

        if (readers.areAlike === null) {
          readers.areAlike = await this.isEveryAlertReadAlike(data.projectId);
        }

        if (!readers.areAlike) {
          return null;
        }

        for (const coveringRun of coveringRuns) {
          if (
            await AIRunService.coverAlert({
              runId: coveringRun.runId,
              projectId: data.projectId,
              alertId: data.alertId,
              maxCoveredAlerts: MAX_ALERTS_COVERED_PER_RUN,
            })
          ) {
            return coveringRun;
          }
        }

        return null;
      };

    const covered: (coveringRun: CoveringRun) => CoverageOutcome = (
      coveringRun: CoveringRun,
    ): CoverageOutcome => {
      logger.debug(
        `AI: alert ${data.alertId.toString()} joined run ${coveringRun.runId.toString()}, the investigation of alert ${coveringRun.alertId.toString()} of the same signal, instead of starting its own.`,
      );

      return { covered: true, coveringRun };
    };

    // Without the lock first: once a run of the signal exists, a storm joins it.
    try {
      const coveringRun: CoveringRun | null = await join();

      if (coveringRun) {
        return covered(coveringRun);
      }
    } catch (error) {
      logger.error(
        `AI: could not look for an investigation of the signal of alert ${data.alertId.toString()} to join; it starts its own: ${error}`,
      );
      return startOwnRun();
    }

    // A project whose alerts do not read alike never joins one: no lock.
    if (readers.areAlike === false) {
      return startOwnRun();
    }

    let mutex: SemaphoreMutex;

    try {
      mutex = await Semaphore.lock({
        key: this.getLockKey({
          projectId: data.projectId,
          signal: data.signal,
        }),
        namespace: INVESTIGATION_COVERAGE_LOCK_NAMESPACE,
        lockTimeout: 30 * 1000,
        acquireTimeout: 10 * 1000,
      });
    } catch (error) {
      logger.warn(
        `AI: could not take the lock of the signal of alert ${data.alertId.toString()}; it starts its own investigation: ${error}`,
      );
      return startOwnRun();
    }

    try {
      let coveringRun: CoveringRun | null = null;

      try {
        coveringRun = await join();
      } catch (error) {
        logger.error(
          `AI: could not look for an investigation of the signal of alert ${data.alertId.toString()} to join; it starts its own: ${error}`,
        );
      }

      if (coveringRun) {
        return covered(coveringRun);
      }

      // Under the lock: the storm's next alerts find this run.
      return await startOwnRun();
    } finally {
      try {
        await Semaphore.release(mutex);
      } catch (error) {
        logger.error(
          `AI: could not release the lock of the signal of alert ${data.alertId.toString()}; it expires on its own: ${error}`,
        );
      }
    }
  }

  // The alert a run investigates, and the alerts that joined it.
  @CaptureSpan()
  public static async getCoverage(data: {
    projectId: ObjectID;
    runId: ObjectID;
  }): Promise<RunCoverage> {
    const run: AIRun | null = await AIRunService.findOneById({
      id: data.runId,
      select: {
        projectId: true,
        triggeredByAlertId: true,
        coveredAlertIds: true,
      },
      props: { isRoot: true },
    });

    if (!run || run.projectId?.toString() !== data.projectId.toString()) {
      return { coveringAlertId: null, coveredAlertIds: [] };
    }

    const seen: Set<string> = new Set<string>();
    const coveredAlertIds: Array<ObjectID> = [];

    for (const id of Array.isArray(run.coveredAlertIds)
      ? run.coveredAlertIds
      : []) {
      if (typeof id !== "string" || seen.has(id.toLowerCase())) {
        continue;
      }

      seen.add(id.toLowerCase());

      // Read with the rest in one query: one id Postgres refuses fails them all.
      if (!ObjectID.isValidUUID(id)) {
        logger.error(
          `AI: run ${data.runId.toString()} lists an entry among the alerts it covers that is no alert id; leaving it out.`,
        );
        continue;
      }

      coveredAlertIds.push(new ObjectID(id));
    }

    return {
      coveringAlertId: run.triggeredByAlertId || null,
      coveredAlertIds,
    };
  }

  /*
   * A completed run's report, posted on the timeline of every alert it
   * covers, once it has completed: no alert joins it any more. Posted only
   * while the alerts still read alike - none of them nor the run's own
   * alert has been made private, and the project narrows nobody's reads -
   * and not to Slack or Microsoft Teams. Never throws.
   */
  @CaptureSpan()
  public static async postReportToCoveredAlerts(data: {
    projectId: ObjectID;
    runId: ObjectID;
    analysisMarkdown: string;
  }): Promise<void> {
    try {
      const coverage: RunCoverage = await this.getCoverage({
        projectId: data.projectId,
        runId: data.runId,
      });

      if (!coverage.coveringAlertId || coverage.coveredAlertIds.length === 0) {
        return;
      }

      if (!(await this.isEveryAlertReadAlike(data.projectId))) {
        logger.warn(
          `AI: not posting the report of run ${data.runId.toString()} to the ${coverage.coveredAlertIds.length} alerts it covers: the project now narrows somebody's reads, so their readers may not be its own alert's.`,
        );
        return;
      }

      const alerts: Array<Alert> = await AlertService.findBy({
        query: {
          projectId: data.projectId,
          _id: QueryHelper.any([
            coverage.coveringAlertId,
            ...coverage.coveredAlertIds,
          ]),
        },
        select: {
          _id: true,
          isPrivate: true,
        },
        limit: coverage.coveredAlertIds.length + 1,
        skip: 0,
        props: { isRoot: true },
      });

      const privacyById: Map<string, boolean> = new Map<string, boolean>();

      for (const alert of alerts) {
        if (alert.id) {
          privacyById.set(alert.id.toString(), alert.isPrivate === true);
        }
      }

      // The run's own alert made private since: its report is its own.
      if (privacyById.get(coverage.coveringAlertId.toString()) !== false) {
        logger.warn(
          `AI: not posting the report of run ${data.runId.toString()} to the alerts it covers: its own alert is private now, or gone.`,
        );
        return;
      }

      for (const alertId of coverage.coveredAlertIds) {
        // Made private since, or gone.
        if (privacyById.get(alertId.toString()) !== false) {
          continue;
        }

        await AlertFeedService.createAlertFeedItem({
          alertId,
          projectId: data.projectId,
          aiRunId: data.runId,
          alertFeedEventType: AlertFeedEventType.RootCause,
          displayColor: Blue500,
          feedInfoInMarkdown: data.analysisMarkdown,
        });
      }
    } catch (error) {
      logger.error(
        `AI: could not post the report of run ${data.runId.toString()} to the alerts it covers: ${error}`,
      );
    }
  }

  /*
   * A settled run's covered alerts, each handed to auto remediation, as
   * its own alert is: they waited for it (RCA first), whether it completed,
   * failed, expired or went stale. Called once, by whoever won the run's
   * terminal transition. Never throws.
   */
  @CaptureSpan()
  public static async handOffCoveredAlerts(data: {
    projectId: ObjectID;
    runId: ObjectID;
  }): Promise<void> {
    try {
      const coverage: RunCoverage = await this.getCoverage(data);

      for (const alertId of coverage.coveredAlertIds) {
        await RemediationHandoff.runForSettledInvestigation({
          projectId: data.projectId,
          alertId,
        });
      }
    } catch (error) {
      logger.error(
        `AI: could not hand the alerts run ${data.runId.toString()} covers to auto remediation: ${error}`,
      );
    }
  }
}
