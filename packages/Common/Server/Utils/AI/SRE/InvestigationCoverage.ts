import { createHash } from "crypto";
import ObjectID from "../../../../Types/ObjectID";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../Types/AI/AIRunType";
import Query from "../../../../Types/BaseDatabase/Query";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { Blue500 } from "../../../../Types/BrandColors";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Alert from "../../../../Models/DatabaseModels/Alert";
import { AlertFeedEventType } from "../../../../Models/DatabaseModels/AlertFeed";
import { MarkdownText } from "../../../../Utils/Markdown/FeedMarkdown";
import AIRunService from "../../../Services/AIRunService";
import AlertService from "../../../Services/AlertService";
import AlertFeedService from "../../../Services/AlertFeedService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import Semaphore, { SemaphoreMutex } from "../../../Infrastructure/Semaphore";
import ReadAudienceReader, {
  ReadNarrowingPermissions,
} from "../../ReadAudience/ReadAudienceReader";
import RemediationHandoff from "./RemediationHandoff";
import InvestigationRules from "./InvestigationRules";
import InvestigationCoveredSeries, {
  CoveredAlert,
  getAlertNumber,
  isSameSignalValue,
} from "./InvestigationCoveredSeries";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";

/*
 * AI SRE - ONE INVESTIGATION OF A SIGNAL, OR OF A STORM, AT A TIME (#12350,
 * #12573).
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
 * A storm spread over a monitor's series - a metric monitor's criteria
 * firing for 50 hosts, a Kubernetes monitor's for 50 pods - or over an alert
 * episode is one investigation too (#12573): a new alert joins an
 * investigation in flight of another series of its monitor's criteria, or of
 * another alert of its episode. That run knows the series it covers
 * (CoveredSeriesBriefing): its prompt names each one, its command tools
 * reach the clusters and infrastructure of every alert it covers when it
 * starts, an alert that joins while it works is named to the model before
 * its next step, and its report says which findings hold for which series.
 * The report posted on each covered alert opens with a line that names that
 * alert's series (InvestigationCoveredSeries.buildReportLead) - and says so
 * when the alert joined too late for the report to look at it.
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
 *     (Alert.seriesFingerprint); or another series of the same monitor and
 *     criteria; or another alert of the same alert episode
 *     (Alert.alertEpisodeId, set by grouping before the alert is
 *     investigated). Two criteria of one monitor (slow, then down) outside
 *     an episode are two investigations, and so is an alert no criteria
 *     opened and one of another series. An alert with no monitor never
 *     joins;
 *   - for another series or another alert of the episode, the same AI rules
 *     (InvestigationRules.getAlertRuleKeys): the run's external MCP
 *     servers, code repositories and AI context are its own alert's, so
 *     they must be the joining alert's too;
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
 * under a lock (Semaphore) - of the alert's episode, else of its monitor's
 * criteria whatever the series, else of its signal (getLockKey) - and every
 * alert looks for a run to join again under that lock before it starts
 * one. The lock is taken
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
 * The most runs of a monitor (and of an episode) read when looking for one
 * to join, oldest first: more than one only when the first covers as many
 * alerts as it may, another provider's run is in flight, or one of another
 * criteria.
 */
export const MAX_COVERING_RUNS_READ: number = 10;

/*
 * The most of an episode's latest alerts whose runs in flight a new alert
 * may join: as many as one run covers, so the alert whose run a storm has
 * joined is among them for as long as that run takes more.
 */
export const MAX_EPISODE_ALERTS_READ: number = MAX_ALERTS_COVERED_PER_RUN;

export const INVESTIGATION_COVERAGE_LOCK_NAMESPACE: string =
  "InvestigationCoverage";

// What makes two alerts the same signal, or one storm.
export interface AlertSignal {
  // The monitor that opened the alert.
  monitorId: ObjectID;
  // The monitor's criteria that opened it (Alert.createdCriteriaId).
  criteriaId?: string | undefined;
  // The series it is about (Alert.seriesFingerprint).
  seriesFingerprint?: string | undefined;
  // The alert episode grouping put it in (Alert.alertEpisodeId), if any.
  alertEpisodeId?: ObjectID | undefined;
}

/*
 * How a run in flight covers a new alert: as an alert of its own signal
 * (#12350), of another series of its monitor's criteria, or as another
 * alert of its episode (#12573).
 */
export type CoverageKind = "signal" | "series" | "episode";

// A run in flight that a new alert may join.
export interface CoveringRun {
  runId: ObjectID;
  // The alert the run investigates.
  alertId: ObjectID;
  // That alert's number, as the Dashboard numbers alerts (ALT-42, #42).
  alertNumber?: string | undefined;
  coverage: CoverageKind;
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

export default class InvestigationCoverage {
  /*
   * The lock of the alerts one run may cover: their project and episode;
   * else their monitor and its criteria, whatever the series (#12573); else,
   * for an alert no criteria opened, its monitor and series.
   */
  public static getLockKey(data: {
    projectId: ObjectID;
    signal: AlertSignal;
  }): string {
    if (data.signal.alertEpisodeId) {
      return `${data.projectId.toString()}-episode-${data.signal.alertEpisodeId.toString()}`;
    }

    const criteriaOrSeries: string = createHash("sha256")
      .update(
        JSON.stringify(
          data.signal.criteriaId
            ? [data.signal.criteriaId]
            : [null, data.signal.seriesFingerprint || null],
        ),
      )
      .digest("hex")
      .slice(0, 32);

    return `${data.projectId.toString()}-${data.signal.monitorId.toString()}-${criteriaOrSeries}`;
  }

  /*
   * How a run about `alert` would cover a new alert of `signal`: as one of
   * its own signal, of another series of its monitor's criteria, or of its
   * episode. Null when it would not.
   */
  public static getCoverageKind(data: {
    signal: AlertSignal;
    alert: Alert;
  }): CoverageKind | null {
    const { signal, alert } = data;

    if (
      alert.monitorId?.toString() === signal.monitorId.toString() &&
      isSameSignalValue(alert.createdCriteriaId, signal.criteriaId)
    ) {
      if (
        isSameSignalValue(alert.seriesFingerprint, signal.seriesFingerprint)
      ) {
        return "signal";
      }

      // Another series of a criteria: an alert no criteria opened is apart.
      if (signal.criteriaId) {
        return "series";
      }
    }

    if (
      signal.alertEpisodeId &&
      alert.alertEpisodeId?.toString() === signal.alertEpisodeId.toString()
    ) {
      return "episode";
    }

    return null;
  }

  /*
   * The alert investigations in flight that a new alert may join, oldest
   * first - its monitor's, then its episode's: Queued or Running, with the
   * same LLM provider pick, about another alert that is not private, of the
   * alert's signal, of another series of its monitor's criteria, or of its
   * episode (getCoverageKind).
   */
  @CaptureSpan()
  public static async findCoveringRuns(data: {
    projectId: ObjectID;
    alertId: ObjectID;
    signal: AlertSignal;
    llmProviderId?: ObjectID | undefined;
  }): Promise<Array<CoveringRun>> {
    const inFlight: Query<AIRun> = {
      projectId: data.projectId,
      runType: AIRunType.Investigation,
      status: QueryHelper.any([AIRunStatus.Queued, AIRunStatus.Running]),
      triggeredByAlertId: QueryHelper.notNull(),
      triggeredByIncidentId: QueryHelper.isNull(),
      llmProviderId: data.llmProviderId || QueryHelper.isNull(),
    };

    const runs: Array<AIRun> = await this.findRunsInFlight({
      ...inFlight,
      monitorId: data.signal.monitorId,
    });

    if (data.signal.alertEpisodeId) {
      const episodeAlertIds: Array<ObjectID> = await this.findEpisodeAlertIds({
        projectId: data.projectId,
        alertId: data.alertId,
        alertEpisodeId: data.signal.alertEpisodeId,
      });

      if (episodeAlertIds.length > 0) {
        const runIds: Set<string> = new Set<string>(
          runs.map((run: AIRun): string => {
            return run.id?.toString() || "";
          }),
        );

        for (const run of await this.findRunsInFlight({
          ...inFlight,
          triggeredByAlertId: QueryHelper.any(episodeAlertIds),
        })) {
          if (run.id && !runIds.has(run.id.toString())) {
            runIds.add(run.id.toString());
            runs.push(run);
          }
        }
      }
    }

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
        monitorId: true,
        createdCriteriaId: true,
        seriesFingerprint: true,
        alertEpisodeId: true,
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
        alert.isPrivate === true
      ) {
        continue;
      }

      const coverage: CoverageKind | null = this.getCoverageKind({
        signal: data.signal,
        alert,
      });

      if (!coverage) {
        continue;
      }

      const alertNumber: string | undefined = getAlertNumber(alert);

      coveringRuns.push({
        runId: run.id,
        alertId: alert.id,
        ...(alertNumber ? { alertNumber } : {}),
        coverage,
      });
    }

    return coveringRuns;
  }

  // The alert investigations in flight that match `query`, oldest first.
  private static async findRunsInFlight(
    query: Query<AIRun>,
  ): Promise<Array<AIRun>> {
    return await AIRunService.findBy({
      query,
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
  }

  // The latest other alerts of an episode: whose runs a new alert may join.
  private static async findEpisodeAlertIds(data: {
    projectId: ObjectID;
    alertId: ObjectID;
    alertEpisodeId: ObjectID;
  }): Promise<Array<ObjectID>> {
    const alerts: Array<Alert> = await AlertService.findBy({
      query: {
        projectId: data.projectId,
        alertEpisodeId: data.alertEpisodeId,
        _id: QueryHelper.notEquals(data.alertId),
      },
      select: {
        _id: true,
      },
      sort: {
        createdAt: SortOrder.Descending,
      },
      limit: MAX_EPISODE_ALERTS_READ,
      skip: 0,
      props: { isRoot: true },
    });

    return alerts
      .map((alert: Alert): ObjectID | null => {
        return alert.id;
      })
      .filter((id: ObjectID | null): id is ObjectID => {
        return Boolean(id);
      });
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

    /*
     * Each alert's AI rules (InvestigationRules.getAlertRuleKeys), read once
     * and only for a run of another series or alert of the episode. An alert
     * whose rules cannot be read has none: it joins no such run.
     */
    const ruleKeys: Map<string, string | null> = new Map<
      string,
      string | null
    >();

    const isInvestigatedAlike: (
      otherAlertId: ObjectID,
    ) => Promise<boolean> = async (
      otherAlertId: ObjectID,
    ): Promise<boolean> => {
      const unread: Array<ObjectID> = [data.alertId, otherAlertId].filter(
        (alertId: ObjectID): boolean => {
          return !ruleKeys.has(alertId.toString());
        },
      );

      if (unread.length > 0) {
        const keys: Map<string, string> | null =
          await InvestigationRules.getAlertRuleKeys({
            projectId: data.projectId,
            alertIds: unread,
          });

        for (const alertId of unread) {
          ruleKeys.set(
            alertId.toString(),
            keys?.get(alertId.toString()) ?? null,
          );
        }
      }

      const ownKey: string | null | undefined = ruleKeys.get(
        data.alertId.toString(),
      );

      return (
        ownKey !== null &&
        ownKey !== undefined &&
        ownKey === ruleKeys.get(otherAlertId.toString())
      );
    };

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
          /*
           * Another series, or another alert of the episode: only when the
           * same AI rules decide both investigations - the run's MCP
           * servers, code repositories and AI context are its own alert's.
           */
          if (
            coveringRun.coverage !== "signal" &&
            !(await isInvestigatedAlike(coveringRun.alertId))
          ) {
            continue;
          }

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
        `AI: alert ${data.alertId.toString()} joined run ${coveringRun.runId.toString()}, the investigation of alert ${coveringRun.alertId.toString()} (${coveringRun.coverage === "signal" ? "the same signal" : coveringRun.coverage === "series" ? "another series of the same criteria" : "the same episode"}), instead of starting its own.`,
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
   * and not to Slack or Microsoft Teams. Each alert's report opens with a
   * line that names its series (InvestigationCoveredSeries.buildReportLead)
   * when the runner can place one. Never throws.
   */
  @CaptureSpan()
  public static async postReportToCoveredAlerts(data: {
    projectId: ObjectID;
    runId: ObjectID;
    analysisMarkdown: string;
    /*
     * The report with a first line of OneUptime's own
     * (AIInvestigationEngine): what a covered alert gets, opened by the
     * line about it. Left out, each gets the report as it is.
     */
    buildReportWithLead?: ((lead: MarkdownText) => string) | undefined;
    /*
     * The covered alerts of other series whose series the model was told
     * before it wrote the report (CoveredSeriesBriefing): the others joined
     * too late for it, and their line says so.
     */
    briefedAlertIds?: ReadonlySet<string> | undefined;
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

      const alerts: Map<string, CoveredAlert> =
        await InvestigationCoveredSeries.readAlerts({
          projectId: data.projectId,
          alertIds: [coverage.coveringAlertId, ...coverage.coveredAlertIds],
        });

      const ownAlert: CoveredAlert | undefined = alerts.get(
        coverage.coveringAlertId.toString(),
      );

      // The run's own alert made private since: its report is its own.
      if (!ownAlert || ownAlert.isPrivate) {
        logger.warn(
          `AI: not posting the report of run ${data.runId.toString()} to the alerts it covers: its own alert is private now, or gone.`,
        );
        return;
      }

      for (const alertId of coverage.coveredAlertIds) {
        const coveredAlert: CoveredAlert | undefined = alerts.get(
          alertId.toString(),
        );

        // Made private since, or gone.
        if (!coveredAlert || coveredAlert.isPrivate) {
          continue;
        }

        const lead: MarkdownText | null = data.buildReportWithLead
          ? InvestigationCoveredSeries.buildReportLead({
              ownAlert,
              coveredAlert,
              isBriefed: Boolean(data.briefedAlertIds?.has(alertId.toString())),
            })
          : null;

        await AlertFeedService.createAlertFeedItem({
          alertId,
          projectId: data.projectId,
          aiRunId: data.runId,
          alertFeedEventType: AlertFeedEventType.RootCause,
          displayColor: Blue500,
          feedInfoInMarkdown:
            lead && data.buildReportWithLead
              ? data.buildReportWithLead(lead)
              : data.analysisMarkdown,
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
