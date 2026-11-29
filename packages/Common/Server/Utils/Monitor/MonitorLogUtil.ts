import ProjectMilestoneService from "../../Services/ProjectMilestoneService";
import ActivationMilestone from "../../../Types/Analytics/ActivationMilestone";
import MonitorLogService from "../../Services/MonitorLogService";
import GlobalConfigService from "../../Services/GlobalConfigService";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import logger from "../Logger";
import GracefulShutdown, { ShutdownPriority } from "../GracefulShutdown";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import { JSONObject } from "../../../Types/JSON";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import DataToProcess from "./DataToProcess";
import MonitorRecordEvidence from "./MonitorRecordEvidence";
import MonitorStoredCheck from "./MonitorStoredCheck";
import MonitorEvaluationClock from "./MonitorEvaluationClock";

/*
 * Maximum rows held in memory before we force a flush, and the
 * maximum time we hold a row in the buffer before flushing.
 *
 * Sizing rationale: 10,000 rows at a few KB each is ~tens of MB
 * of peak heap per process, which is fine for the API/worker
 * processes that run monitor probes. 5 seconds is a tight enough
 * worst-case latency that the dashboard "last log" view feels
 * live, and loose enough that even a single very chatty monitor
 * coalesces dozens to thousands of inserts into one.
 *
 * The legacy implementation called MonitorLogService.insertJsonRows
 * with a one-element array per monitor probe, fire-and-forget.
 * ClickHouse's async_insert deduplicates these into part files,
 * but every call still pays an HTTP round-trip and the
 * @clickhouse/client pool can saturate when probe traffic spikes
 * (e.g. a 10k-monitor project running concurrent probes). Batching
 * collapses N round-trips into N / 10_000 (size-bounded) or
 * N / (5s × per-second-rate) (time-bounded), whichever comes first.
 */
const MONITOR_LOG_FLUSH_BATCH_SIZE: number = 10_000;
const MONITOR_LOG_FLUSH_INTERVAL_MS: number = 5_000;

export default class MonitorLogUtil {
  // Default retention in days if GlobalConfig is not set
  private static readonly DEFAULT_RETENTION_DAYS: number = 1;

  // Cached retention value to avoid querying GlobalConfig on every monitor check
  private static cachedRetentionDays: number | null = null;
  private static lastCacheRefresh: Date | null = null;
  private static readonly CACHE_TTL_MS: number = 5 * 60 * 1000; // 5 minutes

  /*
   * In-process write buffer for MonitorLog rows. Rows accumulate
   * here until either MONITOR_LOG_FLUSH_BATCH_SIZE rows arrive
   * (size trigger) or MONITOR_LOG_FLUSH_INTERVAL_MS elapses since
   * the first row entered an empty buffer (time trigger),
   * whichever comes first. On graceful shutdown the registered
   * GracefulShutdown handler below drains the buffer (in the
   * Buffers tier, before the datastores are torn down).
   */
  private static buffer: Array<JSONObject> = [];
  private static flushTimer: NodeJS.Timeout | null = null;
  private static shutdownHooksRegistered: boolean = false;

  /*
   * How long a monitor log is kept: the installation's setting, not any
   * project's or resource's. A monitor log created through the API is kept
   * as long (MonitorLogService).
   */
  public static async getRetentionDays(): Promise<number> {
    const now: Date = OneUptimeDate.getCurrentDate();

    // Return cached value if still fresh
    if (
      this.cachedRetentionDays !== null &&
      this.lastCacheRefresh !== null &&
      now.getTime() - this.lastCacheRefresh.getTime() < this.CACHE_TTL_MS
    ) {
      return this.cachedRetentionDays;
    }

    try {
      const globalConfig: GlobalConfig | null =
        await GlobalConfigService.findOneBy({
          query: {
            _id: ObjectID.getZeroObjectID().toString(),
          },
          props: {
            isRoot: true,
          },
          select: {
            monitorLogRetentionInDays: true,
          },
        });

      if (
        globalConfig &&
        globalConfig.monitorLogRetentionInDays !== undefined &&
        globalConfig.monitorLogRetentionInDays !== null &&
        globalConfig.monitorLogRetentionInDays > 0
      ) {
        this.cachedRetentionDays = globalConfig.monitorLogRetentionInDays;
      } else {
        this.cachedRetentionDays = this.DEFAULT_RETENTION_DAYS;
      }

      this.lastCacheRefresh = now;
    } catch (error) {
      logger.error(
        "Error fetching monitor log retention config, using default:",
      );
      logger.error(error);
      this.cachedRetentionDays = this.DEFAULT_RETENTION_DAYS;
      this.lastCacheRefresh = now;
    }

    return this.cachedRetentionDays;
  }

  public static saveMonitorLog(data: {
    monitorId: ObjectID;
    projectId: ObjectID;
    dataToProcess: DataToProcess;
    /*
     * Whether the monitor keeps response content
     * (MonitorRecordEvidence.keepsResponseContent): off, the row keeps no
     * body and no headers of the response or the request.
     */
    keepResponseContent: boolean;
    // The step the check ran: the row names the destination it configures.
    monitorStep?: MonitorStep | undefined;
    /*
     * The series of a grouped check the evaluation acted on: what the row
     * keeps first when it cannot keep every series
     * (MonitorStoredCheck.boundSeries).
     */
    seriesActedOn?: ReadonlySet<string> | undefined;
    /*
     * A result the monitor received while it was not being checked, listed
     * as not evaluated (MonitorNotEvaluated, #11141): no evaluation to time,
     * and no check result for the project's first.
     */
    isNotEvaluated?: boolean | undefined;
  }): void {
    if (!data.monitorId) {
      return;
    }

    if (!data.projectId) {
      return;
    }

    if (!data.dataToProcess) {
      return;
    }

    if (!data.isNotEvaluated) {
      /*
       * The evaluation ends here: its summary says, on this entry, how long
       * it took, how many series it judged and how often its monitor is
       * evaluated (#10317). Now, not once the row is queued below.
       */
      MonitorEvaluationClock.end(data.dataToProcess);

      /*
       * The project's first check result (issue #6830). Every stored result
       * comes through here, and only once monitorResource() has accepted it:
       * past an archived, disabled or missing monitor, a probe not assigned
       * to it and a blocked project, which are refused before any is stored.
       * After the first, a memo lookup.
       */
      ProjectMilestoneService.reachInBackground({
        projectId: data.projectId,
        milestone: ActivationMilestone.FirstCheckResultReceived,
      });
    }

    // Fire-and-forget: fetch retention config then enqueue
    this.getRetentionDays()
      .then((retentionDays: number) => {
        const logIngestionDate: Date = OneUptimeDate.getCurrentDate();
        const logTimestamp: string =
          OneUptimeDate.toClickhouseDateTime(logIngestionDate);

        const retentionDate: Date = OneUptimeDate.addRemoveDurationInDays(
          logIngestionDate,
          retentionDays,
        );

        /*
         * A grouped check keeps a bounded share of its series, the ones the
         * evaluation acted on first, and says how many it had (#10108):
         * every series of 16,000 was 73 MB of JSON to copy, redact and
         * encode on the event loop, every evaluation. Anything else is kept
         * as it is.
         */
        const check: DataToProcess = MonitorStoredCheck.boundSeries({
          check: data.dataToProcess,
          firstFingerprints: data.seriesActedOn,
        });

        /*
         * When keepResponseContent is false, shallow-strip large response/request
         * bodies, headers, and synthetic screenshots BEFORE deep-cloning with
         * JSON.parse(JSON.stringify(...)) so 512 KB bodies and multi-MB base64
         * screenshots are never serialized just to be discarded (#11745). The
         * caller's live `dataToProcess` object is never mutated.
         */
        const prepared: {
          checkForClone: DataToProcess;
          omittedContent: boolean;
        } = this.prepareCheckForLogClone(check, data.keepResponseContent);

        const logBody: JSONObject = MonitorRecordEvidence.redactCheck({
          check: JSON.parse(JSON.stringify(prepared.checkForClone)),
          keepResponseContent: data.keepResponseContent,
          monitorStep: data.monitorStep,
        });

        if (prepared.omittedContent) {
          logBody["isResponseContentOmitted"] = true;
        }

        const monitorLogRow: JSONObject = {
          _id: ObjectID.generateTimeOrdered().toString(),
          createdAt: logTimestamp,
          projectId: data.projectId.toString(),
          monitorId: data.monitorId.toString(),
          time: logTimestamp,
          logBody: logBody,
          retentionDate: OneUptimeDate.toClickhouseDateTime(retentionDate),
        };

        this.enqueueRow(monitorLogRow);
      })
      .catch((err: Error) => {
        logger.error(err);
      });
  }

  /*
   * Shallow-strips heavy response content (bodies, headers, synthetic
   * screenshots) BEFORE JSON.parse(JSON.stringify(...)) when
   * keepResponseContent is false, without mutating the caller's live check
   * object (#11745).
   */
  public static prepareCheckForLogClone(
    check: DataToProcess,
    keepResponseContent: boolean,
  ): { checkForClone: DataToProcess; omittedContent: boolean } {
    if (keepResponseContent || !check || typeof check !== "object") {
      return { checkForClone: check, omittedContent: false };
    }

    const record: Record<string, unknown> = check as unknown as Record<
      string,
      unknown
    >;
    const fieldsToStrip: ReadonlyArray<string> = [
      "responseBody",
      "requestBody",
      "responseHeaders",
      "requestHeaders",
    ];

    let hasTopLevelFieldToStrip: boolean = false;
    for (const field of fieldsToStrip) {
      if (record[field] !== undefined) {
        hasTopLevelFieldToStrip = true;
        break;
      }
    }

    const syntheticResponses: unknown = record["syntheticMonitorResponse"];
    const hasSyntheticScreenshots: boolean =
      Array.isArray(syntheticResponses) &&
      syntheticResponses.some((item: unknown): boolean => {
        return Boolean(
          item &&
            typeof item === "object" &&
            (item as Record<string, unknown>)["screenshots"] !== undefined,
        );
      });

    if (!hasTopLevelFieldToStrip && !hasSyntheticScreenshots) {
      return { checkForClone: check, omittedContent: false };
    }

    const shallow: Record<string, unknown> = { ...record };
    let omittedContent: boolean = false;

    for (const field of fieldsToStrip) {
      if (shallow[field] !== undefined) {
        delete shallow[field];
        omittedContent = true;
      }
    }

    if (hasSyntheticScreenshots && Array.isArray(syntheticResponses)) {
      shallow["syntheticMonitorResponse"] = syntheticResponses.map(
        (item: unknown): unknown => {
          if (
            !item ||
            typeof item !== "object" ||
            (item as Record<string, unknown>)["screenshots"] === undefined
          ) {
            return item;
          }

          const itemCopy: Record<string, unknown> = {
            ...(item as Record<string, unknown>),
          };
          delete itemCopy["screenshots"];
          return itemCopy;
        },
      );
      omittedContent = true;
    }

    return {
      checkForClone: shallow as unknown as DataToProcess,
      omittedContent: omittedContent,
    };
  }

  /*
   * Append a row to the buffer, then decide whether to flush
   * immediately (size threshold) or schedule the timed flush
   * (first row in an empty buffer). The timer is intentionally
   * NOT reset on every row — we want strict "at most 5 s of
   * staleness", not "at most 5 s of idle". Resetting per-row
   * could indefinitely delay flush under steady ingest.
   */
  private static enqueueRow(row: JSONObject): void {
    this.ensureShutdownHooks();

    this.buffer.push(row);

    if (this.buffer.length >= MONITOR_LOG_FLUSH_BATCH_SIZE) {
      // Size trigger — flush immediately.
      this.triggerFlush();
      return;
    }

    if (!this.flushTimer && this.buffer.length === 1) {
      // First row in an empty buffer — start the time-based flush.
      this.flushTimer = setTimeout(() => {
        this.triggerFlush();
      }, MONITOR_LOG_FLUSH_INTERVAL_MS);
    }
  }

  /*
   * Synchronous fire-and-forget flush used by the normal hot
   * path: callers must not be blocked waiting for ClickHouse.
   * Swap the buffer out first so new arrivals during the network
   * round-trip land in a fresh array and are not double-flushed.
   */
  private static triggerFlush(): void {
    if (this.flushTimer) {
      clearTimeout(this.flushTimer);
      this.flushTimer = null;
    }

    if (this.buffer.length === 0) {
      return;
    }

    const toFlush: Array<JSONObject> = this.buffer;
    this.buffer = [];

    MonitorLogService.insertJsonRows(toFlush).catch((err: Error) => {
      logger.error(
        `MonitorLog batch insert failed for ${toFlush.length} rows; batch dropped.`,
      );
      logger.error(err);
    });
  }

  /*
   * Awaitable flush used by the SIGTERM / SIGINT shutdown hook
   * so we don't lose buffered rows when Kubernetes / Docker
   * sends the process to bed. Errors are logged but swallowed —
   * a failing flush must not block the rest of the shutdown
   * chain (other handlers may still need to run).
   */
  private static async flushAndWait(): Promise<void> {
    if (this.flushTimer) {
      clearTimeout(this.flushTimer);
      this.flushTimer = null;
    }

    if (this.buffer.length === 0) {
      return;
    }

    const toFlush: Array<JSONObject> = this.buffer;
    this.buffer = [];

    try {
      await MonitorLogService.insertJsonRows(toFlush);
    } catch (err) {
      logger.error(
        `MonitorLog shutdown flush failed for ${toFlush.length} rows; batch dropped.`,
      );
      logger.error(err);
    }
  }

  /*
   * Register the shutdown flush exactly once, lazily on first ingest. We avoid
   * registering at module-load time so tooling that imports this file (e.g.
   * migration runners, CLI scripts) doesn't end up holding a stray handler.
   *
   * Runs in the Buffers tier — ahead of the DataStores tier — so the buffer is
   * drained to Clickhouse before the datastore pools are torn down.
   */
  private static ensureShutdownHooks(): void {
    if (this.shutdownHooksRegistered) {
      return;
    }
    this.shutdownHooksRegistered = true;

    GracefulShutdown.registerHandler(
      "MonitorLogUtil",
      ShutdownPriority.Buffers,
      async (): Promise<void> => {
        try {
          await this.flushAndWait();
        } catch (err) {
          logger.error("Error flushing MonitorLog buffer on shutdown:");
          logger.error(err);
        }
      },
    );
  }
}
