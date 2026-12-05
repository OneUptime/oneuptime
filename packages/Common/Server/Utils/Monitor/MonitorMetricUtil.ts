import logger from "../Logger";
import GracefulShutdown, { ShutdownPriority } from "../GracefulShutdown";
import CaptureSpan from "../Telemetry/CaptureSpan";
import TelemetryUtil from "../Telemetry/Telemetry";
import MetricResourceAttributeUtil from "../../../Utils/Metrics/MetricResourceAttributeUtil";
import CapturedMetricAttributeUtil, {
  SanitizedCapturedMetricAttributes,
} from "./CapturedMetricAttributeUtil";
import MetricService from "../../Services/MetricService";
import GlobalConfigService from "../../Services/GlobalConfigService";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import DataToProcess from "./DataToProcess";
import { MetricPointType } from "../../../Models/AnalyticsModels/Metric";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import MetricType from "../../../Models/DatabaseModels/MetricType";
import Label from "../../../Models/DatabaseModels/Label";
import BasicInfrastructureMetrics, {
  NetworkInterfaceMetrics,
} from "../../../Types/Infrastructure/BasicMetrics";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import CapturedMetric from "../../../Types/Monitor/CustomCodeMonitor/CapturedMetric";
import { getAllDatabaseMetrics } from "../../../Types/Monitor/DatabaseMetricCatalog";
import DatabaseMonitorResponse from "../../../Types/Monitor/DatabaseMonitor/DatabaseMonitorResponse";
import HttpPhaseTimings from "../../../Types/Monitor/HttpPhaseTimings";
import MonitorMetricType from "../../../Types/Monitor/MonitorMetricType";
import NtpMonitorResponse from "../../../Types/Monitor/NtpMonitor/NtpMonitorResponse";
import NtpMonitorUtil from "../../../Types/Monitor/NtpMonitor/NtpMonitorUtil";
import PingMonitorResponse from "../../../Types/Monitor/PingMonitor/PingMonitorResponse";
import PortMonitorTimings from "../../../Types/Monitor/PortMonitor/PortMonitorTimings";
import SnmpInterface from "../../../Types/Monitor/SnmpMonitor/SnmpInterface";
import {
  MAX_INTERFACE_METRIC_SERIES,
  MAX_OID_METRIC_SERIES,
} from "../../../Types/Monitor/SnmpMonitor/SnmpOidListUtil";
import { SnmpOidResponse } from "../../../Types/Monitor/SnmpMonitor/SnmpMonitorResponse";
import ProbeMonitorResponse from "../../../Types/Probe/ProbeMonitorResponse";
import ProbeStatusMonitorResponse from "../../../Types/Monitor/ProbeStatusMonitor/ProbeStatusMonitorResponse";
import ProbeStatusMonitorUtil from "../../../Utils/Monitor/ProbeStatusMonitorUtil";
import ServerMonitorResponse from "../../../Types/Monitor/ServerMonitor/ServerMonitorResponse";
import SslCertificateExpiry from "../../../Types/Monitor/SSLMonitor/SslCertificateExpiry";
import SyntheticMonitorResponse from "../../../Types/Monitor/SyntheticMonitors/SyntheticMonitorResponse";
import { translationKey } from "../../../Types/Translator";
import {
  CRITERIA_FILTER_KEY_ATTRIBUTE,
  CRITERIA_FILTER_MATCH_METRIC_NAME,
  CRITERIA_FILTER_MATCHED_VALUE,
  CRITERIA_FILTER_NOT_MATCHED_VALUE,
} from "../../../Types/Monitor/CriteriaFilterMatchHistory";
import { MONITOR_STEP_ID_ATTRIBUTE } from "../../../Types/Monitor/MonitorStepSeries";
import {
  DNS_ANSWER_METRIC_NAME,
  DNS_ANSWER_TEXT_ATTRIBUTE,
} from "../../../Types/Monitor/DnsMonitor/DnsAnswer";
import DnsAnswerFingerprint, { DnsAnswerReading } from "./DnsAnswerFingerprint";
import ObjectID from "../../../Types/ObjectID";
import OneUptimeDate from "../../../Types/Date";

/*
 * Process-level batcher for ClickHouse monitor metric writes (#11744).
 *
 * At 1M monitors (~50k checks/sec), synchronous per-check MetricService.insertJsonRows
 * calls while holding per-monitor Redis locks would execute 50,000 tiny ClickHouse
 * HTTP INSERTs/sec. Matching MonitorLogUtil's pattern, MonitorMetricBuffer accumulates
 * rows in memory and flushes on 5,000 rows or 2,000ms (whichever comes first), applies
 * backpressure at maxBufferSize (50,000 rows) so heap never grows unbounded, and drains
 * on GracefulShutdown (ShutdownPriority.Buffers).
 *
 * Callers that require immediate read-after-write visibility (waitUntilReadable=true,
 * used by CheckWindowCounts) bypass the buffer and write directly with
 * wait_for_async_insert=1.
 */
export const MONITOR_METRIC_FLUSH_BATCH_SIZE: number = 5_000;
export const MONITOR_METRIC_FLUSH_INTERVAL_MS: number = 2_000;
export const MONITOR_METRIC_MAX_BUFFER_SIZE: number = 50_000;

export interface MonitorMetricBufferOptions {
  enabled?: boolean | undefined;
  flushBatchSize?: number | undefined;
  flushIntervalMs?: number | undefined;
  maxBufferSize?: number | undefined;
  insertRows?: ((rows: Array<JSONObject>) => Promise<void>) | undefined;
  registerShutdownHook?: boolean | undefined;
}

export class MonitorMetricBuffer {
  private buffer: Array<JSONObject> = [];
  private flushTimer: ReturnType<typeof setTimeout> | null = null;
  private inFlightFlush: Promise<void> | null = null;
  private shutdownHooksRegistered: boolean = false;

  private enabled: boolean;
  private flushBatchSize: number;
  private flushIntervalMs: number;
  private maxBufferSize: number;
  private insertRows: (rows: Array<JSONObject>) => Promise<void>;
  private shouldRegisterShutdownHook: boolean;

  public constructor(options: MonitorMetricBufferOptions = {}) {
    this.enabled =
      options.enabled ?? process.env["JEST_WORKER_ID"] === undefined;
    this.flushBatchSize = Math.max(
      1,
      options.flushBatchSize ?? MONITOR_METRIC_FLUSH_BATCH_SIZE,
    );
    this.flushIntervalMs = Math.max(
      0,
      options.flushIntervalMs ?? MONITOR_METRIC_FLUSH_INTERVAL_MS,
    );
    this.maxBufferSize = Math.max(
      this.flushBatchSize,
      options.maxBufferSize ?? MONITOR_METRIC_MAX_BUFFER_SIZE,
    );
    this.insertRows =
      options.insertRows ??
      ((rows: Array<JSONObject>): Promise<void> => {
        return MetricService.insertJsonRows(rows);
      });
    this.shouldRegisterShutdownHook = options.registerShutdownHook ?? true;
  }

  public configure(options: MonitorMetricBufferOptions): void {
    if (options.enabled !== undefined) {
      this.enabled = options.enabled;
    }

    if (options.flushBatchSize !== undefined) {
      this.flushBatchSize = Math.max(1, options.flushBatchSize);
    }

    if (options.flushIntervalMs !== undefined) {
      this.flushIntervalMs = Math.max(0, options.flushIntervalMs);
    }

    if (options.maxBufferSize !== undefined) {
      this.maxBufferSize = Math.max(this.flushBatchSize, options.maxBufferSize);
    }

    if (options.insertRows !== undefined) {
      this.insertRows = options.insertRows;
    }

    if (options.registerShutdownHook !== undefined) {
      this.shouldRegisterShutdownHook = options.registerShutdownHook;
    }
  }

  public reset(): void {
    if (this.flushTimer) {
      clearTimeout(this.flushTimer);
      this.flushTimer = null;
    }

    this.buffer = [];
    this.inFlightFlush = null;
    this.shutdownHooksRegistered = false;
    this.enabled = process.env["JEST_WORKER_ID"] === undefined;
    this.flushBatchSize = MONITOR_METRIC_FLUSH_BATCH_SIZE;
    this.flushIntervalMs = MONITOR_METRIC_FLUSH_INTERVAL_MS;
    this.maxBufferSize = MONITOR_METRIC_MAX_BUFFER_SIZE;
    this.insertRows = (rows: Array<JSONObject>): Promise<void> => {
      return MetricService.insertJsonRows(rows);
    };
    this.shouldRegisterShutdownHook = true;
  }

  public getPendingCount(): number {
    return this.buffer.length;
  }

  public isEnabled(): boolean {
    return this.enabled;
  }

  public async addRows(rows: Array<JSONObject>): Promise<void> {
    if (rows.length === 0) {
      return;
    }

    if (!this.enabled) {
      await this.insertRows(rows);
      return;
    }

    this.ensureShutdownHooks();

    /*
     * Backpressure: if appending these rows would breach maxBufferSize, wait
     * for a flush to drain existing rows before accepting more so memory stays
     * bounded under a ClickHouse stall.
     */
    if (
      this.buffer.length > 0 &&
      this.buffer.length + rows.length > this.maxBufferSize
    ) {
      await this.flush();
    }

    this.buffer.push(...rows);

    if (this.buffer.length >= this.flushBatchSize) {
      // Size trigger: kick off an asynchronous flush without blocking the lock.
      void this.triggerFlush();
      return;
    }

    if (!this.flushTimer) {
      /*
       * First rows in an empty buffer start the strict staleness timer (not
       * reset on subsequent arrivals so steady ingest never delays flush).
       */
      this.flushTimer = setTimeout(() => {
        void this.triggerFlush();
      }, this.flushIntervalMs);
      this.flushTimer.unref?.();
    }
  }

  private triggerFlush(): Promise<void> {
    if (this.flushTimer) {
      clearTimeout(this.flushTimer);
      this.flushTimer = null;
    }

    if (this.buffer.length === 0) {
      return this.inFlightFlush ?? Promise.resolve();
    }

    const toFlush: Array<JSONObject> = this.buffer;
    this.buffer = [];

    const previous: Promise<void> = this.inFlightFlush ?? Promise.resolve();

    const current: Promise<void> = previous
      .catch(() => {
        // Prior batch errors were already logged; proceed with the next batch.
      })
      .then(async (): Promise<void> => {
        await this.writeInChunks(toFlush, "batch");
      });

    this.inFlightFlush = current.finally(() => {
      if (this.inFlightFlush === current) {
        this.inFlightFlush = null;
      }
    });

    return this.inFlightFlush;
  }

  public async flush(): Promise<void> {
    if (this.flushTimer) {
      clearTimeout(this.flushTimer);
      this.flushTimer = null;
    }

    if (this.inFlightFlush) {
      await this.inFlightFlush;
    }

    while (this.buffer.length > 0) {
      const toFlush: Array<JSONObject> = this.buffer;
      this.buffer = [];

      await this.writeInChunks(toFlush, "flush");
    }
  }

  private async writeInChunks(
    rows: Array<JSONObject>,
    context: "batch" | "flush",
  ): Promise<void> {
    for (
      let offset: number = 0;
      offset < rows.length;
      offset += this.flushBatchSize
    ) {
      const chunk: Array<JSONObject> = rows.slice(
        offset,
        offset + this.flushBatchSize,
      );

      try {
        await this.insertRows(chunk);
      } catch (err) {
        logger.error(
          `MonitorMetricBuffer ${context} insert failed for ${chunk.length} rows; batch dropped.`,
        );
        logger.error(err);
      }
    }
  }

  private ensureShutdownHooks(): void {
    if (!this.shouldRegisterShutdownHook || this.shutdownHooksRegistered) {
      return;
    }

    this.shutdownHooksRegistered = true;

    GracefulShutdown.registerHandler(
      "MonitorMetricUtil",
      ShutdownPriority.Buffers,
      async (): Promise<void> => {
        try {
          await this.flush();
        } catch (err) {
          logger.error("Error flushing MonitorMetric buffer on shutdown:");
          logger.error(err);
        }
      },
    );
  }
}

export default class MonitorMetricUtil {
  private static readonly metricBuffer: MonitorMetricBuffer =
    new MonitorMetricBuffer();

  public static async flushMetricBuffer(): Promise<void> {
    await this.metricBuffer.flush();
  }

  public static configureMetricBuffer(
    options: MonitorMetricBufferOptions,
  ): void {
    this.metricBuffer.configure(options);
  }

  public static resetMetricBuffer(): void {
    this.metricBuffer.reset();
  }

  /*
   * How many processes a server's agent found: the count its host facts
   * carry, or, from an agent that does not report one, the length of its
   * process list. Undefined when the report has neither.
   */
  public static reportedProcessCount(
    response: ServerMonitorResponse,
  ): number | undefined {
    const counted: unknown =
      response.basicInfrastructureMetrics?.hostMetrics?.numProcesses;

    if (
      typeof counted === "number" &&
      Number.isFinite(counted) &&
      counted > 0
    ) {
      return counted;
    }

    return Array.isArray(response.processes)
      ? response.processes.length
      : undefined;
  }

  public static getPendingMetricRowCount(): number {
    return this.metricBuffer.getPendingCount();
  }

  /*
   * Default retention in days if GlobalConfig is not set. 30 days keeps
   * enough history for trend analysis and evaluate-over-time criteria;
   * one day made week-over-week charts impossible out of the box.
   */
  private static readonly DEFAULT_RETENTION_DAYS: number = 30;

  // Cached retention value to avoid querying GlobalConfig on every monitor check
  private static cachedRetentionDays: number | null = null;
  private static lastCacheRefresh: Date | null = null;
  private static readonly CACHE_TTL_MS: number = 5 * 60 * 1000; // 5 minutes

  // How long OneUptime's own metric rows are kept; Data Observability's table health uses it too.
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
            monitorMetricRetentionInDays: true,
          },
        });

      if (
        globalConfig &&
        globalConfig.monitorMetricRetentionInDays !== undefined &&
        globalConfig.monitorMetricRetentionInDays !== null &&
        globalConfig.monitorMetricRetentionInDays > 0
      ) {
        this.cachedRetentionDays = globalConfig.monitorMetricRetentionInDays;
      } else {
        this.cachedRetentionDays = this.DEFAULT_RETENTION_DAYS;
      }

      this.lastCacheRefresh = now;
    } catch (error) {
      logger.error(
        "Error fetching monitor metric retention config, using default:",
      );
      logger.error(error);
      this.cachedRetentionDays = this.DEFAULT_RETENTION_DAYS;
      this.lastCacheRefresh = now;
    }

    return this.cachedRetentionDays;
  }
  private static buildMonitorMetricAttributes(data: {
    monitorId: ObjectID;
    projectId: ObjectID;
    monitorName?: string | undefined;
    probeName?: string | undefined;
    extraAttributes?: JSONObject;
  }): JSONObject {
    const attributes: JSONObject = {
      monitorId: data.monitorId.toString(),
      projectId: data.projectId.toString(),
    };

    if (data.extraAttributes) {
      Object.assign(attributes, data.extraAttributes);
    }

    if (data.monitorName) {
      attributes["monitorName"] = data.monitorName;
    }

    if (data.probeName) {
      attributes["probeName"] = data.probeName;
    }

    return attributes;
  }

  private static async buildMonitorMetricRow(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    metricName: string;
    value: number | null | undefined;
    attributes: JSONObject;
    metricPointType?: MetricPointType;
  }): Promise<JSONObject> {
    const ingestionDate: Date = OneUptimeDate.getCurrentDate();
    const ingestionTimestamp: string =
      OneUptimeDate.toClickhouseDateTime(ingestionDate);
    const timeUnixNano: string =
      OneUptimeDate.toUnixNano(ingestionDate).toString();

    const attributes: JSONObject = { ...data.attributes };
    const attributeKeys: Array<string> =
      TelemetryUtil.getAttributeKeys(attributes);

    const retentionDays: number = await this.getRetentionDays();
    const retentionDate: Date = OneUptimeDate.addRemoveDurationInDays(
      ingestionDate,
      retentionDays,
    );

    return {
      _id: ObjectID.generateTimeOrdered().toString(),
      createdAt: ingestionTimestamp,
      projectId: data.projectId.toString(),
      primaryEntityId: data.monitorId.toString(),
      primaryEntityType: ServiceType.Monitor,
      name: data.metricName,
      aggregationTemporality: null,
      metricPointType: data.metricPointType || MetricPointType.Sum,
      time: ingestionTimestamp,
      startTime: null,
      timeUnixNano: timeUnixNano,
      startTimeUnixNano: null,
      attributes: attributes,
      attributeKeys: attributeKeys,
      isMonotonic: null,
      count: null,
      sum: null,
      min: null,
      max: null,
      bucketCounts: [],
      explicitBounds: [],
      value: data.value ?? null,
      retentionDate: OneUptimeDate.toClickhouseDateTime(retentionDate),
    } as JSONObject;
  }

  /*
   * Helper that collapses the "build attributes → build row → push → register MetricType"
   * pattern used repeatedly below. Silently skips emission when value is missing/non-finite
   * so callers can pass optional agent fields directly.
   */
  private static async pushMonitorMetric(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    monitorName: string | undefined;
    probeName: string | undefined;
    metricName: string;
    value: number | null | undefined;
    description: string;
    unit: string;
    extraAttributes?: JSONObject;
    metricPointType?: MetricPointType;
    metricRows: Array<JSONObject>;
    metricNameServiceNameMap: Dictionary<MetricType>;
  }): Promise<void> {
    if (
      data.value === undefined ||
      data.value === null ||
      typeof data.value !== "number" ||
      !isFinite(data.value)
    ) {
      return;
    }

    const attributeInput: {
      monitorId: ObjectID;
      projectId: ObjectID;
      monitorName?: string | undefined;
      probeName?: string | undefined;
      extraAttributes?: JSONObject;
    } = {
      monitorId: data.monitorId,
      projectId: data.projectId,
      monitorName: data.monitorName,
      probeName: data.probeName,
    };

    if (data.extraAttributes) {
      attributeInput.extraAttributes = data.extraAttributes;
    }

    const attributes: JSONObject =
      this.buildMonitorMetricAttributes(attributeInput);

    const metricRow: JSONObject = await this.buildMonitorMetricRow({
      projectId: data.projectId,
      monitorId: data.monitorId,
      metricName: data.metricName,
      value: data.value,
      attributes: attributes,
      metricPointType: data.metricPointType || MetricPointType.Sum,
    });

    data.metricRows.push(metricRow);

    const metricType: MetricType = new MetricType();
    metricType.name = data.metricName;
    metricType.description = data.description;
    metricType.unit = data.unit;

    data.metricNameServiceNameMap[data.metricName] = metricType;
  }

  /**
   * Stamp every metric row produced by one monitor check with the monitor's
   * label and custom field attributes.
   *
   * Done as a single pass over the finished rows rather than threaded through
   * the ~30 emission sites below: every metric from one check describes the
   * same monitor, so there is nothing per-metric to decide, and one pass is
   * far easier to keep correct than thirty call sites.
   *
   * Resource attributes are merged LAST, so a resource attribute wins any
   * collision. That merge is NOT what keeps the oneuptime.* namespace safe
   * from a monitor script, though — it only ever writes the handful of keys
   * this monitor's own labels and custom fields produce, and it does not run
   * at all for a monitor that has neither. Script-supplied attribute keys are
   * refused at the point they are read instead, by
   * CapturedMetricAttributeUtil, which rejects the whole oneuptime.* and
   * resource.* namespaces rather than the keys that happen to collide today.
   */
  public static applyResourceAttributesToMetricRows(data: {
    metricRows: Array<JSONObject>;
    labels?: Array<Label> | undefined;
    customFields?: JSONObject | undefined;
  }): void {
    const resourceAttributes: JSONObject =
      MetricResourceAttributeUtil.getResourceAttributes({
        labels: data.labels,
        customFields: data.customFields,
      });

    if (Object.keys(resourceAttributes).length === 0) {
      // Nothing to stamp; leave the rows (and their attributeKeys) untouched.
      return;
    }

    for (const metricRow of data.metricRows) {
      const attributes: JSONObject =
        MetricResourceAttributeUtil.mergeResourceAttributes(
          (metricRow["attributes"] as JSONObject) || {},
          resourceAttributes,
        );

      metricRow["attributes"] = attributes;
      metricRow["attributeKeys"] = TelemetryUtil.getAttributeKeys(attributes);
    }
  }

  /**
   * Stamp every row one check wrote with the step it came from (#10906), so a
   * window of one step reads that step's checks alone (MonitorStepSeries).
   * Done as one pass over the finished rows, as the resource attributes are,
   * so no row a check writes can miss it - and last, so it wins over an
   * attribute of the same name a monitor script wrote (which
   * CapturedMetricAttributeUtil refuses anyway).
   */
  public static applyMonitorStepToMetricRows(data: {
    metricRows: Array<JSONObject>;
    monitorStepId: ObjectID | string | undefined;
  }): void {
    const monitorStepId: string = data.monitorStepId
      ? data.monitorStepId.toString()
      : "";

    if (!monitorStepId) {
      return;
    }

    for (const metricRow of data.metricRows) {
      const attributes: JSONObject = {
        ...((metricRow["attributes"] as JSONObject) || {}),
        [MONITOR_STEP_ID_ATTRIBUTE]: monitorStepId,
      };

      metricRow["attributes"] = attributes;
      metricRow["attributeKeys"] = TelemetryUtil.getAttributeKeys(attributes);
    }
  }

  /**
   * Write one check's results for the filters that keep a match history
   * (CriteriaFilterMatchHistory): 1 when a filter matched this check, 0 when
   * it did not, one row per filter.
   *
   * Written like every other monitor metric - same row shape, same
   * retention - so the rows expire with the monitor's other metrics instead
   * of costing their partition a rewrite of its own (RetentionTtl). Unlike
   * them they are not indexed as a metric type: they are the evaluator's
   * record, not a chart anyone picks.
   *
   * Each row names its step like every other row a check writes, though a
   * filter's key already holds the step: one filter's history is one step's.
   */
  @CaptureSpan()
  public static async saveCriteriaFilterMatches(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    probeId?: ObjectID | undefined;
    monitorStepId?: ObjectID | string | undefined;
    matches: Array<{ filterKey: string; matched: boolean }>;
  }): Promise<void> {
    if (data.matches.length === 0) {
      return;
    }

    const metricRows: Array<JSONObject> = [];

    for (const match of data.matches) {
      const extraAttributes: JSONObject = {
        [CRITERIA_FILTER_KEY_ATTRIBUTE]: match.filterKey,
      };

      if (data.probeId) {
        extraAttributes["probeId"] = data.probeId.toString();
      }

      metricRows.push(
        await this.buildMonitorMetricRow({
          projectId: data.projectId,
          monitorId: data.monitorId,
          metricName: CRITERIA_FILTER_MATCH_METRIC_NAME,
          value: match.matched
            ? CRITERIA_FILTER_MATCHED_VALUE
            : CRITERIA_FILTER_NOT_MATCHED_VALUE,
          attributes: this.buildMonitorMetricAttributes({
            monitorId: data.monitorId,
            projectId: data.projectId,
            extraAttributes: extraAttributes,
          }),
          metricPointType: MetricPointType.Gauge,
        }),
      );
    }

    this.applyMonitorStepToMetricRows({
      metricRows: metricRows,
      monitorStepId: data.monitorStepId,
    });

    await this.metricBuffer.addRows(metricRows);
  }

  @CaptureSpan()
  public static async saveMonitorMetrics(data: {
    monitorId: ObjectID;
    projectId: ObjectID;
    dataToProcess: DataToProcess;
    probeName: string | undefined;
    monitorName: string | undefined;
    /*
     * The monitor's own taxonomy, passed in by the caller which has already
     * loaded the monitor — this is the hottest Postgres path in the product,
     * so nothing here re-reads it. Both are optional: callers that do not
     * select them simply record no oneuptime.label.* / oneuptime.customField.*
     * attributes.
     */
    monitorLabels?: Array<Label> | undefined;
    monitorCustomFields?: JSONObject | undefined;
    /*
     * The step the check was judged as (MonitorResource.findStepToJudge):
     * every row it writes names it, so a window of one step of a monitor
     * with several reads that step's checks alone (#10906).
     */
    monitorStepId?: ObjectID | string | undefined;
    /*
     * Wait until the rows can be read before returning: a monitor whose
     * criteria count a window's checks of a series counts this check too,
     * read right after (CheckWindowCounts, #10355). Rows are otherwise
     * acknowledged once the database has them in its insert buffer, which
     * it writes out a moment later.
     */
    waitUntilReadable?: boolean | undefined;
  }): Promise<void> {
    if (!data.monitorId) {
      return;
    }

    if (!data.projectId) {
      return;
    }

    if (!data.dataToProcess) {
      return;
    }

    const metricRows: Array<JSONObject> = [];

    /*
     * Metric name to serviceId map
     * example: "cpu.usage" -> [serviceId1, serviceId2]
     * since these are monitor metrics. They dont belong to any service so we can keep the array empty.
     */
    const metricNameServiceNameMap: Dictionary<MetricType> = {};

    if (
      (data.dataToProcess as ServerMonitorResponse).basicInfrastructureMetrics
    ) {
      // store cpu, memory, disk metrics.

      if ((data.dataToProcess as ServerMonitorResponse).requestReceivedAt) {
        let isOnline: boolean = true;

        const differenceInMinutes: number =
          OneUptimeDate.getDifferenceInMinutes(
            (data.dataToProcess as ServerMonitorResponse).requestReceivedAt,
            OneUptimeDate.getCurrentDate(),
          );

        if (differenceInMinutes > 2) {
          isOnline = false;
        }

        const attributes: JSONObject = this.buildMonitorMetricAttributes({
          monitorId: data.monitorId,
          projectId: data.projectId,
          monitorName: data.monitorName,
          probeName: data.probeName,
        });

        const metricRow: JSONObject = await this.buildMonitorMetricRow({
          projectId: data.projectId,
          monitorId: data.monitorId,
          metricName: MonitorMetricType.IsOnline,
          value: isOnline ? 1 : 0,
          attributes: attributes,
          metricPointType: MetricPointType.Sum,
        });

        metricRows.push(metricRow);

        // add MetricType
        const metricType: MetricType = new MetricType();
        metricType.name = MonitorMetricType.IsOnline;
        metricType.description = translationKey("Is Online status for monitor");
        metricType.unit = "";

        // add to map
        metricNameServiceNameMap[MonitorMetricType.IsOnline] = metricType;
      }

      const basicMetrics: BasicInfrastructureMetrics | undefined = (
        data.dataToProcess as ServerMonitorResponse
      ).basicInfrastructureMetrics;

      if (!basicMetrics) {
        return;
      }

      if (basicMetrics.cpuMetrics) {
        const attributes: JSONObject = this.buildMonitorMetricAttributes({
          monitorId: data.monitorId,
          projectId: data.projectId,
          monitorName: data.monitorName,
          probeName: data.probeName,
        });

        const metricRow: JSONObject = await this.buildMonitorMetricRow({
          projectId: data.projectId,
          monitorId: data.monitorId,
          metricName: MonitorMetricType.CPUUsagePercent,
          value: basicMetrics.cpuMetrics.percentUsed ?? null,
          attributes: attributes,
          metricPointType: MetricPointType.Sum,
        });

        metricRows.push(metricRow);

        const metricType: MetricType = new MetricType();
        metricType.name = MonitorMetricType.CPUUsagePercent;
        metricType.description = translationKey(
          "CPU Usage (in %) of Server/VM",
        );
        metricType.unit = "%";

        metricNameServiceNameMap[MonitorMetricType.CPUUsagePercent] =
          metricType;
      }

      if (basicMetrics.memoryMetrics) {
        const attributes: JSONObject = this.buildMonitorMetricAttributes({
          monitorId: data.monitorId,
          projectId: data.projectId,
          monitorName: data.monitorName,
          probeName: data.probeName,
        });

        const metricRow: JSONObject = await this.buildMonitorMetricRow({
          projectId: data.projectId,
          monitorId: data.monitorId,
          metricName: MonitorMetricType.MemoryUsagePercent,
          value: basicMetrics.memoryMetrics.percentUsed ?? null,
          attributes: attributes,
          metricPointType: MetricPointType.Sum,
        });

        metricRows.push(metricRow);

        const metricType: MetricType = new MetricType();
        metricType.name = MonitorMetricType.MemoryUsagePercent;
        metricType.description = translationKey(
          "Memory Usage (in %) of Server/VM",
        );
        metricType.unit = "%";

        metricNameServiceNameMap[MonitorMetricType.MemoryUsagePercent] =
          metricType;
      }

      if (basicMetrics.diskMetrics && basicMetrics.diskMetrics.length > 0) {
        for (const diskMetric of basicMetrics.diskMetrics) {
          const extraAttributes: JSONObject = {};

          if (diskMetric.diskPath) {
            extraAttributes["diskPath"] = diskMetric.diskPath;
          }

          const attributes: JSONObject = this.buildMonitorMetricAttributes({
            monitorId: data.monitorId,
            projectId: data.projectId,
            monitorName: data.monitorName,
            probeName: data.probeName,
            extraAttributes: extraAttributes,
          });

          const metricRow: JSONObject = await this.buildMonitorMetricRow({
            projectId: data.projectId,
            monitorId: data.monitorId,
            metricName: MonitorMetricType.DiskUsagePercent,
            value: diskMetric.percentUsed ?? null,
            attributes: attributes,
            metricPointType: MetricPointType.Sum,
          });

          metricRows.push(metricRow);

          const metricType: MetricType = new MetricType();
          metricType.name = MonitorMetricType.DiskUsagePercent;
          metricType.description = translationKey(
            "Disk Usage (in %) of Server/VM",
          );
          metricType.unit = "%";

          metricNameServiceNameMap[MonitorMetricType.DiskUsagePercent] =
            metricType;
        }

        // Per-disk I/O counters (cumulative since boot).
        for (const diskMetric of basicMetrics.diskMetrics) {
          const diskAttrs: JSONObject = {};
          if (diskMetric.diskPath) {
            diskAttrs["diskPath"] = diskMetric.diskPath;
          }
          if (diskMetric.device) {
            diskAttrs["device"] = diskMetric.device;
          }
          if (diskMetric.fstype) {
            diskAttrs["fstype"] = diskMetric.fstype;
          }

          await this.pushMonitorMetric({
            projectId: data.projectId,
            monitorId: data.monitorId,
            monitorName: data.monitorName,
            probeName: data.probeName,
            metricName: MonitorMetricType.DiskReadBytesTotal,
            value: diskMetric.readBytes,
            description: translationKey(
              "Total bytes read from disk since boot",
            ),
            unit: "bytes",
            extraAttributes: diskAttrs,
            metricRows,
            metricNameServiceNameMap,
          });

          await this.pushMonitorMetric({
            projectId: data.projectId,
            monitorId: data.monitorId,
            monitorName: data.monitorName,
            probeName: data.probeName,
            metricName: MonitorMetricType.DiskWriteBytesTotal,
            value: diskMetric.writeBytes,
            description: translationKey(
              "Total bytes written to disk since boot",
            ),
            unit: "bytes",
            extraAttributes: diskAttrs,
            metricRows,
            metricNameServiceNameMap,
          });

          await this.pushMonitorMetric({
            projectId: data.projectId,
            monitorId: data.monitorId,
            monitorName: data.monitorName,
            probeName: data.probeName,
            metricName: MonitorMetricType.DiskReadOpsTotal,
            value: diskMetric.readCount,
            description: translationKey(
              "Total disk read operations since boot",
            ),
            unit: "ops",
            extraAttributes: diskAttrs,
            metricRows,
            metricNameServiceNameMap,
          });

          await this.pushMonitorMetric({
            projectId: data.projectId,
            monitorId: data.monitorId,
            monitorName: data.monitorName,
            probeName: data.probeName,
            metricName: MonitorMetricType.DiskWriteOpsTotal,
            value: diskMetric.writeCount,
            description: translationKey(
              "Total disk write operations since boot",
            ),
            unit: "ops",
            extraAttributes: diskAttrs,
            metricRows,
            metricNameServiceNameMap,
          });
        }
      }

      // Load average (1/5/15 min). Emitted only when the agent provides it.
      if (basicMetrics.loadMetrics) {
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.LoadAverage1Min,
          value: basicMetrics.loadMetrics.load1,
          description: translationKey("1-minute load average"),
          unit: "",
          metricRows,
          metricNameServiceNameMap,
        });
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.LoadAverage5Min,
          value: basicMetrics.loadMetrics.load5,
          description: translationKey("5-minute load average"),
          unit: "",
          metricRows,
          metricNameServiceNameMap,
        });
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.LoadAverage15Min,
          value: basicMetrics.loadMetrics.load15,
          description: translationKey("15-minute load average"),
          unit: "",
          metricRows,
          metricNameServiceNameMap,
        });
      }

      // Memory extras: swap + available.
      if (basicMetrics.memoryMetrics) {
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.SwapUsagePercent,
          value: basicMetrics.memoryMetrics.swapPercentUsed,
          description: translationKey("Swap memory usage percentage"),
          unit: "%",
          metricRows,
          metricNameServiceNameMap,
        });
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.MemoryAvailableBytes,
          value: basicMetrics.memoryMetrics.available,
          description: translationKey("Memory available to new allocations"),
          unit: "bytes",
          metricRows,
          metricNameServiceNameMap,
        });
      }

      // CPU time breakdown — drills down into what the CPU was doing.
      if (basicMetrics.cpuMetrics) {
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.CPUTimeUserPercent,
          value: basicMetrics.cpuMetrics.timeUserPercent,
          description: translationKey("CPU time spent in user space"),
          unit: "%",
          metricRows,
          metricNameServiceNameMap,
        });
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.CPUTimeSystemPercent,
          value: basicMetrics.cpuMetrics.timeSystemPercent,
          description: translationKey("CPU time spent in kernel space"),
          unit: "%",
          metricRows,
          metricNameServiceNameMap,
        });
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.CPUTimeIoWaitPercent,
          value: basicMetrics.cpuMetrics.timeIoWaitPercent,
          description: translationKey("CPU time spent waiting on I/O"),
          unit: "%",
          metricRows,
          metricNameServiceNameMap,
        });
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.CPUTimeIdlePercent,
          value: basicMetrics.cpuMetrics.timeIdlePercent,
          description: translationKey("CPU time spent idle"),
          unit: "%",
          metricRows,
          metricNameServiceNameMap,
        });
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.CPUTimeStealPercent,
          value: basicMetrics.cpuMetrics.timeStealPercent,
          description: translationKey("CPU time stolen by the hypervisor"),
          unit: "%",
          metricRows,
          metricNameServiceNameMap,
        });
      }

      // Network counters — both per-interface and aggregate.
      if (basicMetrics.networkMetrics) {
        const net: typeof basicMetrics.networkMetrics =
          basicMetrics.networkMetrics;

        for (const iface of net.interfaces || []) {
          const ifaceAttrs: JSONObject = {
            interfaceName: (iface as NetworkInterfaceMetrics).interfaceName,
          };

          await this.pushMonitorMetric({
            projectId: data.projectId,
            monitorId: data.monitorId,
            monitorName: data.monitorName,
            probeName: data.probeName,
            metricName: MonitorMetricType.NetworkBytesReceivedTotal,
            value: iface.bytesReceived,
            description: translationKey(
              "Network bytes received since boot (per-interface)",
            ),
            unit: "bytes",
            extraAttributes: ifaceAttrs,
            metricRows,
            metricNameServiceNameMap,
          });
          await this.pushMonitorMetric({
            projectId: data.projectId,
            monitorId: data.monitorId,
            monitorName: data.monitorName,
            probeName: data.probeName,
            metricName: MonitorMetricType.NetworkBytesSentTotal,
            value: iface.bytesSent,
            description: translationKey(
              "Network bytes sent since boot (per-interface)",
            ),
            unit: "bytes",
            extraAttributes: ifaceAttrs,
            metricRows,
            metricNameServiceNameMap,
          });
          await this.pushMonitorMetric({
            projectId: data.projectId,
            monitorId: data.monitorId,
            monitorName: data.monitorName,
            probeName: data.probeName,
            metricName: MonitorMetricType.NetworkPacketsReceivedTotal,
            value: iface.packetsReceived,
            description: translationKey(
              "Network packets received since boot (per-interface)",
            ),
            unit: "packets",
            extraAttributes: ifaceAttrs,
            metricRows,
            metricNameServiceNameMap,
          });
          await this.pushMonitorMetric({
            projectId: data.projectId,
            monitorId: data.monitorId,
            monitorName: data.monitorName,
            probeName: data.probeName,
            metricName: MonitorMetricType.NetworkPacketsSentTotal,
            value: iface.packetsSent,
            description: translationKey(
              "Network packets sent since boot (per-interface)",
            ),
            unit: "packets",
            extraAttributes: ifaceAttrs,
            metricRows,
            metricNameServiceNameMap,
          });
          await this.pushMonitorMetric({
            projectId: data.projectId,
            monitorId: data.monitorId,
            monitorName: data.monitorName,
            probeName: data.probeName,
            metricName: MonitorMetricType.NetworkErrorsIn,
            value: iface.errorsIn,
            description: translationKey(
              "Network receive errors since boot (per-interface)",
            ),
            unit: "errors",
            extraAttributes: ifaceAttrs,
            metricRows,
            metricNameServiceNameMap,
          });
          await this.pushMonitorMetric({
            projectId: data.projectId,
            monitorId: data.monitorId,
            monitorName: data.monitorName,
            probeName: data.probeName,
            metricName: MonitorMetricType.NetworkErrorsOut,
            value: iface.errorsOut,
            description: translationKey(
              "Network transmit errors since boot (per-interface)",
            ),
            unit: "errors",
            extraAttributes: ifaceAttrs,
            metricRows,
            metricNameServiceNameMap,
          });
        }

        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.NetworkConnectionsEstablished,
          value: net.connectionsEstablished,
          description: translationKey(
            "Count of ESTABLISHED network connections",
          ),
          unit: "connections",
          metricRows,
          metricNameServiceNameMap,
        });
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.NetworkConnectionsListen,
          value: net.connectionsListen,
          description: translationKey("Count of LISTENing network sockets"),
          unit: "connections",
          metricRows,
          metricNameServiceNameMap,
        });
      }

      // Host uptime.
      if (basicMetrics.hostMetrics) {
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.HostUptimeSeconds,
          value: basicMetrics.hostMetrics.uptimeSeconds,
          description: translationKey("Host uptime in seconds"),
          unit: "seconds",
          metricRows,
          metricNameServiceNameMap,
        });
      }

      /*
       * Process count: how many processes the agent found, which its host
       * facts say. Not the length of the process list, which holds at most
       * the 100 the agent details (and any its monitor's filters name):
       * on a busy host that read 100, whatever ran (#12655). An agent that
       * does not say has its list's length, as before.
       */
      const processCount: number | undefined =
        MonitorMetricUtil.reportedProcessCount(
          data.dataToProcess as ServerMonitorResponse,
        );
      if (processCount !== undefined) {
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.ProcessCountTotal,
          value: processCount,
          description: translationKey("Total running processes on the server"),
          unit: "processes",
          metricRows,
          metricNameServiceNameMap,
        });
      }
    }

    if (
      (data.dataToProcess as ProbeMonitorResponse).customCodeMonitorResponse
        ?.executionTimeInMS
    ) {
      const extraAttributes: JSONObject = {
        probeId: (
          data.dataToProcess as ProbeMonitorResponse
        ).probeId.toString(),
      };

      const attributes: JSONObject = this.buildMonitorMetricAttributes({
        monitorId: data.monitorId,
        projectId: data.projectId,
        extraAttributes: extraAttributes,
      });

      const metricRow: JSONObject = await this.buildMonitorMetricRow({
        projectId: data.projectId,
        monitorId: data.monitorId,
        metricName: MonitorMetricType.ExecutionTime,
        value:
          (data.dataToProcess as ProbeMonitorResponse).customCodeMonitorResponse
            ?.executionTimeInMS ?? null,
        attributes: attributes,
        metricPointType: MetricPointType.Sum,
      });

      metricRows.push(metricRow);

      const metricType: MetricType = new MetricType();
      metricType.name = MonitorMetricType.ExecutionTime;
      metricType.description = translationKey(
        "Execution Time (in ms) of this monitor",
      );
      metricType.unit = "ms";

      metricNameServiceNameMap[MonitorMetricType.ExecutionTime] = metricType;
    }

    if (
      (data.dataToProcess as ProbeMonitorResponse) &&
      (data.dataToProcess as ProbeMonitorResponse).syntheticMonitorResponse &&
      (
        (data.dataToProcess as ProbeMonitorResponse).syntheticMonitorResponse ||
        []
      ).length > 0
    ) {
      const syntheticResponses: Array<SyntheticMonitorResponse> =
        (data.dataToProcess as ProbeMonitorResponse).syntheticMonitorResponse ||
        [];

      for (const syntheticMonitorResponse of syntheticResponses) {
        const extraAttributes: JSONObject = {
          probeId: (
            data.dataToProcess as ProbeMonitorResponse
          ).probeId.toString(),
        };

        if (syntheticMonitorResponse.browserType) {
          extraAttributes["browserType"] = syntheticMonitorResponse.browserType;
        }

        if (syntheticMonitorResponse.screenSizeType) {
          extraAttributes["screenSizeType"] =
            syntheticMonitorResponse.screenSizeType;
        }

        const attributes: JSONObject = this.buildMonitorMetricAttributes({
          monitorId: data.monitorId,
          projectId: data.projectId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          extraAttributes: extraAttributes,
        });

        const metricRow: JSONObject = await this.buildMonitorMetricRow({
          projectId: data.projectId,
          monitorId: data.monitorId,
          metricName: MonitorMetricType.ExecutionTime,
          value: syntheticMonitorResponse.executionTimeInMS ?? null,
          attributes: attributes,
          metricPointType: MetricPointType.Sum,
        });

        metricRows.push(metricRow);

        const metricType: MetricType = new MetricType();
        metricType.name = MonitorMetricType.ExecutionTime;
        metricType.description = translationKey(
          "Execution Time (in ms) of this monitor",
        );
        metricType.unit = "ms";

        metricNameServiceNameMap[MonitorMetricType.ExecutionTime] = metricType;
      }
    }

    if ((data.dataToProcess as ProbeMonitorResponse).responseTimeInMs) {
      const extraAttributes: JSONObject = {
        probeId: (
          data.dataToProcess as ProbeMonitorResponse
        ).probeId.toString(),
      };

      const attributes: JSONObject = this.buildMonitorMetricAttributes({
        monitorId: data.monitorId,
        projectId: data.projectId,
        monitorName: data.monitorName,
        probeName: data.probeName,
        extraAttributes: extraAttributes,
      });

      const metricRow: JSONObject = await this.buildMonitorMetricRow({
        projectId: data.projectId,
        monitorId: data.monitorId,
        metricName: MonitorMetricType.ResponseTime,
        value:
          (data.dataToProcess as ProbeMonitorResponse).responseTimeInMs ?? null,
        attributes: attributes,
        metricPointType: MetricPointType.Sum,
      });

      metricRows.push(metricRow);

      const metricType: MetricType = new MetricType();
      metricType.name = MonitorMetricType.ResponseTime;
      metricType.description = translationKey(
        "Response Time (in ms) of this monitor",
      );
      metricType.unit = "ms";

      metricNameServiceNameMap[MonitorMetricType.ResponseTime] = metricType;
    }

    const databaseResponse: DatabaseMonitorResponse | undefined = (
      data.dataToProcess as ProbeMonitorResponse
    ).databaseMonitorResponse;

    if (databaseResponse) {
      const extraAttributes: JSONObject = {
        probeId: (
          data.dataToProcess as ProbeMonitorResponse
        ).probeId.toString(),
      };

      /*
       * Driven off the catalog rather than a list here so a metric is wired
       * end to end the moment it is added there. Every database series is
       * single-valued per check, so there is no per-series fan-out to cap
       * and probeId is the only attribute worth carrying.
       *
       * A metric the engine could not report, or whose group was skipped,
       * is simply absent from the map and pushMonitorMetric writes no row
       * for it. Absent must never become zero: a replication lag that was
       * not measured and a replication lag of zero mean opposite things.
       */
      for (const definition of getAllDatabaseMetrics()) {
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: definition.metricType,
          value: databaseResponse.metrics[definition.metricType],
          description: definition.description,
          unit: definition.unit,
          extraAttributes: extraAttributes,
          metricRows: metricRows,
          metricNameServiceNameMap: metricNameServiceNameMap,
        });
      }
    }

    const snmpInterfaces: Array<SnmpInterface> | undefined = (
      data.dataToProcess as ProbeMonitorResponse
    ).snmpResponse?.interfaces;

    if (snmpInterfaces && snmpInterfaces.length > 0) {
      /*
       * Cap per-check interface series to keep a single check from writing
       * unbounded rows (large routers can expose thousands of
       * subinterfaces). Same approach as the custom-metric cap below.
       */
      const interfacesToEmit: Array<SnmpInterface> = snmpInterfaces.slice(
        0,
        MAX_INTERFACE_METRIC_SERIES,
      );

      if (interfacesToEmit.length < snmpInterfaces.length) {
        logger.warn(
          `Monitor ${data.monitorId.toString()}: emitting metrics for first ${interfacesToEmit.length} of ${snmpInterfaces.length} SNMP interfaces`,
        );
      }

      for (const snmpInterface of interfacesToEmit) {
        const extraAttributes: JSONObject = {
          probeId: (
            data.dataToProcess as ProbeMonitorResponse
          ).probeId.toString(),
          interfaceName: snmpInterface.name,
          interfaceIndex: snmpInterface.interfaceIndex.toString(),
        };

        const interfaceMetrics: Array<{
          metricName: MonitorMetricType;
          value: number | undefined;
          description: string;
          unit: string;
        }> = [
          {
            metricName: MonitorMetricType.SnmpInterfaceOperStatus,
            value: snmpInterface.isOperationallyUp ? 1 : 0,
            description: translationKey(
              "SNMP interface operational status (1 up, 0 down)",
            ),
            unit: "",
          },
          {
            metricName: MonitorMetricType.SnmpInterfaceInBitsPerSecond,
            value: snmpInterface.inBitsPerSecond,
            description: translationKey("SNMP interface inbound bandwidth"),
            unit: "bps",
          },
          {
            metricName: MonitorMetricType.SnmpInterfaceOutBitsPerSecond,
            value: snmpInterface.outBitsPerSecond,
            description: translationKey("SNMP interface outbound bandwidth"),
            unit: "bps",
          },
          {
            metricName: MonitorMetricType.SnmpInterfaceUtilizationPercent,
            value: snmpInterface.utilizationPercent,
            description: translationKey("SNMP interface utilization"),
            unit: "%",
          },
          {
            metricName: MonitorMetricType.SnmpInterfaceErrorsPerSecond,
            value: snmpInterface.errorsPerSecond,
            description: translationKey("SNMP interface errors per second"),
            unit: "errors/s",
          },
        ];

        for (const interfaceMetric of interfaceMetrics) {
          await this.pushMonitorMetric({
            projectId: data.projectId,
            monitorId: data.monitorId,
            monitorName: data.monitorName,
            probeName: data.probeName,
            metricName: interfaceMetric.metricName,
            value: interfaceMetric.value,
            description: interfaceMetric.description,
            unit: interfaceMetric.unit,
            extraAttributes: extraAttributes,
            metricRows: metricRows,
            metricNameServiceNameMap: metricNameServiceNameMap,
          });
        }
      }
    }

    /*
     * Polled OID values (vendor-template CPU/memory/temperature and custom
     * OIDs). Without this the values users poll every check can gate
     * criteria but can never be charted or evaluated over time. One series
     * per OID, keyed by the oid/oidName attributes; non-numeric values
     * (strings, OIDs, MACs) are skipped — they carry no chartable signal.
     */
    const snmpOidResponses: Array<SnmpOidResponse> | undefined = (
      data.dataToProcess as ProbeMonitorResponse
    ).snmpResponse?.oidResponses;

    if (snmpOidResponses && snmpOidResponses.length > 0) {
      /*
       * Same unbounded-write cap rationale as the interface block above.
       *
       * Shared with NetworkDeviceMetricUtil rather than repeated as a
       * literal: this is the monitor-scoped copy of the same emit, and the
       * two caps have to move together or a device charts a different number
       * of OIDs than the monitors watching it.
       */
      const oidResponsesToEmit: Array<SnmpOidResponse> = snmpOidResponses.slice(
        0,
        MAX_OID_METRIC_SERIES,
      );

      if (oidResponsesToEmit.length < snmpOidResponses.length) {
        logger.warn(
          `Monitor ${data.monitorId.toString()}: emitting metrics for first ${oidResponsesToEmit.length} of ${snmpOidResponses.length} SNMP OID responses`,
        );
      }

      for (const oidResponse of oidResponsesToEmit) {
        const numericValue: number | undefined =
          typeof oidResponse.value === "number" && isFinite(oidResponse.value)
            ? oidResponse.value
            : undefined;

        if (numericValue === undefined) {
          continue;
        }

        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.SnmpOidValue,
          value: numericValue,
          description: translationKey("Value of a polled SNMP OID"),
          unit: "",
          extraAttributes: {
            probeId: (
              data.dataToProcess as ProbeMonitorResponse
            ).probeId.toString(),
            oid: oidResponse.oid,
            oidName: oidResponse.name || oidResponse.oid,
          },
          metricRows: metricRows,
          metricNameServiceNameMap: metricNameServiceNameMap,
        });
      }
    }

    if ((data.dataToProcess as ProbeMonitorResponse).httpTimings) {
      const httpTimings: HttpPhaseTimings = (
        data.dataToProcess as ProbeMonitorResponse
      ).httpTimings!;

      const extraAttributes: JSONObject = {
        probeId: (
          data.dataToProcess as ProbeMonitorResponse
        ).probeId.toString(),
      };

      const phaseMetrics: Array<{
        metricName: MonitorMetricType;
        value: number | undefined;
        description: string;
      }> = [
        {
          metricName: MonitorMetricType.DnsLookupTime,
          value: httpTimings.dnsLookupInMs,
          description: translationKey("DNS lookup time for this monitor"),
        },
        {
          metricName: MonitorMetricType.TcpConnectTime,
          value: httpTimings.tcpConnectInMs,
          description: translationKey("TCP connect time for this monitor"),
        },
        {
          metricName: MonitorMetricType.TlsHandshakeTime,
          value: httpTimings.tlsHandshakeInMs,
          description: translationKey("TLS handshake time for this monitor"),
        },
        {
          metricName: MonitorMetricType.TimeToFirstByte,
          value: httpTimings.timeToFirstByteInMs,
          description: translationKey("Time to first byte for this monitor"),
        },
        {
          metricName: MonitorMetricType.DownloadTime,
          value: httpTimings.downloadInMs,
          description: translationKey(
            "Response download time for this monitor",
          ),
        },
      ];

      for (const phaseMetric of phaseMetrics) {
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: phaseMetric.metricName,
          value: phaseMetric.value,
          description: phaseMetric.description,
          unit: "ms",
          extraAttributes: extraAttributes,
          metricRows: metricRows,
          metricNameServiceNameMap: metricNameServiceNameMap,
        });
      }
    }

    const portTimings: PortMonitorTimings | undefined = (
      data.dataToProcess as ProbeMonitorResponse
    ).portTimings;

    if (portTimings) {
      const extraAttributes: JSONObject = {
        probeId: (
          data.dataToProcess as ProbeMonitorResponse
        ).probeId.toString(),
      };

      const phaseMetrics: Array<{
        metricName: MonitorMetricType;
        value: number | undefined;
        description: string;
      }> = [
        {
          metricName: MonitorMetricType.PortDnsLookupTime,
          value: portTimings.dnsLookupInMs,
          description: translationKey("DNS lookup time for this Port monitor"),
        },
        {
          metricName: MonitorMetricType.PortTcpConnectTime,
          value: portTimings.tcpConnectInMs,
          description: translationKey("TCP connect time for this Port monitor"),
        },
      ];

      for (const phaseMetric of phaseMetrics) {
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: phaseMetric.metricName,
          value: phaseMetric.value,
          description: phaseMetric.description,
          unit: "ms",
          extraAttributes: extraAttributes,
          metricRows: metricRows,
          metricNameServiceNameMap: metricNameServiceNameMap,
        });
      }
    }

    const ntpResponse: NtpMonitorResponse | undefined = (
      data.dataToProcess as ProbeMonitorResponse
    ).ntpResponse;

    /*
     * Only an answer has a clock, a stratum and a synchronized state, so a
     * check that got no reply writes none of them: a gap in the chart,
     * and "no data" for an over-time criteria, rather than a zero offset
     * that would read as a perfect clock.
     */
    if (ntpResponse && ntpResponse.isOnline) {
      const extraAttributes: JSONObject = {
        probeId: (
          data.dataToProcess as ProbeMonitorResponse
        ).probeId.toString(),
      };

      const ntpMetrics: Array<{
        metricName: MonitorMetricType;
        value: number | undefined;
        description: string;
        unit: string;
      }> = [
        {
          metricName: MonitorMetricType.NtpClockOffset,
          value: NtpMonitorUtil.getAbsoluteClockOffsetInMs(ntpResponse),
          description: translationKey(
            "NTP Clock Offset (in ms) of this time server",
          ),
          unit: "ms",
        },
        {
          metricName: MonitorMetricType.NtpStratum,
          value: NtpMonitorUtil.getEffectiveStratum(ntpResponse.stratum),
          description: translationKey("NTP Stratum of this time server"),
          unit: "",
        },
        {
          metricName: MonitorMetricType.NtpIsSynchronized,
          value: ntpResponse.isSynchronized ? 1 : 0,
          description: translationKey(
            "NTP Is Synchronized status of this time server",
          ),
          unit: "",
        },
        {
          metricName: MonitorMetricType.NtpRootDispersion,
          value: ntpResponse.rootDispersionInMs,
          description: translationKey(
            "NTP Root Dispersion (in ms) of this time server",
          ),
          unit: "ms",
        },
      ];

      for (const ntpMetric of ntpMetrics) {
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: ntpMetric.metricName,
          value: ntpMetric.value,
          description: ntpMetric.description,
          unit: ntpMetric.unit,
          extraAttributes: extraAttributes,
          metricRows: metricRows,
          metricNameServiceNameMap: metricNameServiceNameMap,
        });
      }
    }

    if ((data.dataToProcess as ProbeMonitorResponse).pingResponse) {
      const pingResponse: PingMonitorResponse = (
        data.dataToProcess as ProbeMonitorResponse
      ).pingResponse!;

      const extraAttributes: JSONObject = {
        probeId: (
          data.dataToProcess as ProbeMonitorResponse
        ).probeId.toString(),
      };

      await this.pushMonitorMetric({
        projectId: data.projectId,
        monitorId: data.monitorId,
        monitorName: data.monitorName,
        probeName: data.probeName,
        metricName: MonitorMetricType.PacketLossPercent,
        value: pingResponse.packetLossPercent,
        description: translationKey("Packet Loss (in %) for this monitor"),
        unit: "%",
        extraAttributes: extraAttributes,
        metricRows: metricRows,
        metricNameServiceNameMap: metricNameServiceNameMap,
      });

      await this.pushMonitorMetric({
        projectId: data.projectId,
        monitorId: data.monitorId,
        monitorName: data.monitorName,
        probeName: data.probeName,
        metricName: MonitorMetricType.Jitter,
        value: pingResponse.jitterInMs,
        description: translationKey("Jitter (in ms) for this monitor"),
        unit: "ms",
        extraAttributes: extraAttributes,
        metricRows: metricRows,
        metricNameServiceNameMap: metricNameServiceNameMap,
      });

      /*
       * A network device's ping on its own (issue #11071): only its poll
       * says whether the ping answered (isReachable), because its IsOnline
       * is the device's verdict - ping OR the SNMP walk. A Ping monitor's
       * verdict is its IsOnline, and writes neither series.
       */
      if (typeof pingResponse.isReachable === "boolean") {
        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.IcmpIsReachable,
          value: pingResponse.isReachable ? 1 : 0,
          description: translationKey(
            "Whether the device answered its probe's ping (1 yes, 0 no)",
          ),
          unit: "",
          extraAttributes: extraAttributes,
          metricRows: metricRows,
          metricNameServiceNameMap: metricNameServiceNameMap,
        });

        await this.pushMonitorMetric({
          projectId: data.projectId,
          monitorId: data.monitorId,
          monitorName: data.monitorName,
          probeName: data.probeName,
          metricName: MonitorMetricType.IcmpResponseTime,
          // No echo, no round trip: a gap, never a zero.
          value: pingResponse.isReachable
            ? pingResponse.avgRoundTripTimeInMs
            : undefined,
          description: translationKey(
            "ICMP Response Time (in ms) of the device's ping",
          ),
          unit: "ms",
          extraAttributes: extraAttributes,
          metricRows: metricRows,
          metricNameServiceNameMap: metricNameServiceNameMap,
        });
      }
    }

    if ((data.dataToProcess as ProbeMonitorResponse).isOnline !== undefined) {
      const extraAttributes: JSONObject = {
        probeId: (
          data.dataToProcess as ProbeMonitorResponse
        ).probeId.toString(),
      };

      const attributes: JSONObject = this.buildMonitorMetricAttributes({
        monitorId: data.monitorId,
        projectId: data.projectId,
        monitorName: data.monitorName,
        probeName: data.probeName,
        extraAttributes: extraAttributes,
      });

      const metricRow: JSONObject = await this.buildMonitorMetricRow({
        projectId: data.projectId,
        monitorId: data.monitorId,
        metricName: MonitorMetricType.IsOnline,
        value: (data.dataToProcess as ProbeMonitorResponse).isOnline ? 1 : 0,
        attributes: attributes,
        metricPointType: MetricPointType.Sum,
      });

      metricRows.push(metricRow);

      const metricType: MetricType = new MetricType();
      metricType.name = MonitorMetricType.IsOnline;
      metricType.description = translationKey("Is Online status for monitor");
      metricType.unit = "";

      metricNameServiceNameMap[MonitorMetricType.IsOnline] = metricType;
    }

    if ((data.dataToProcess as ProbeMonitorResponse).responseCode) {
      const extraAttributes: JSONObject = {
        probeId: (
          data.dataToProcess as ProbeMonitorResponse
        ).probeId.toString(),
      };

      const attributes: JSONObject = this.buildMonitorMetricAttributes({
        monitorId: data.monitorId,
        projectId: data.projectId,
        monitorName: data.monitorName,
        probeName: data.probeName,
        extraAttributes: extraAttributes,
      });

      const metricRow: JSONObject = await this.buildMonitorMetricRow({
        projectId: data.projectId,
        monitorId: data.monitorId,
        metricName: MonitorMetricType.ResponseStatusCode,
        value:
          (data.dataToProcess as ProbeMonitorResponse).responseCode ?? null,
        attributes: attributes,
        metricPointType: MetricPointType.Sum,
      });

      metricRows.push(metricRow);

      const metricType: MetricType = new MetricType();
      metricType.name = MonitorMetricType.ResponseStatusCode;
      metricType.description = translationKey(
        "Response Status Code for this monitor",
      );
      metricType.unit = "Status Code";

      metricNameServiceNameMap[MonitorMetricType.ResponseStatusCode] =
        metricType;
    }

    /*
     * An SSL certificate's days left, once per check that read its expiry
     * (#10905): what Expires In Days judges, read the way it reads it
     * (SslCertificateExpiry), so the filter can be judged over a window and
     * compared with the previous check - "the days left dropped by more than
     * one", a certificate replaced by one that expires sooner. A check that
     * read no certificate writes none: a gap, never a 0 that would read as a
     * certificate expiring today.
     */
    const sslDaysLeft: number | null = SslCertificateExpiry.getDaysLeft({
      sslResponse: (data.dataToProcess as ProbeMonitorResponse).sslResponse,
      at: OneUptimeDate.getCurrentDate(),
    });

    if (sslDaysLeft !== null) {
      await this.pushMonitorMetric({
        projectId: data.projectId,
        monitorId: data.monitorId,
        monitorName: data.monitorName,
        probeName: data.probeName,
        metricName: MonitorMetricType.SslCertificateExpiresInDays,
        value: sslDaysLeft,
        description: translationKey(
          "How many whole days the SSL certificate the probe was served has left before it expires. It drops by one a day, and jumps up when the certificate is renewed.",
        ),
        unit: "days",
        extraAttributes: {
          probeId: (
            data.dataToProcess as ProbeMonitorResponse
          ).probeId.toString(),
        },
        metricRows: metricRows,
        metricNameServiceNameMap: metricNameServiceNameMap,
      });
    }

    /*
     * The DNS answer this check got (#10905): its fingerprint, the answer in
     * words beside it, so "DNS Record Value is different from the previous
     * check" can compare it with the probe's previous answer of the step
     * (PreviousCheckComparison). The evaluator's record, like a match
     * history's, never a chart anyone picks: it is not indexed as a metric
     * type. A check that got no answer writes none (DnsAnswer).
     */
    const dnsAnswer: DnsAnswerReading | null = DnsAnswerFingerprint.read(
      (data.dataToProcess as ProbeMonitorResponse).dnsResponse,
    );

    if (dnsAnswer) {
      const probeId: ObjectID | undefined = (
        data.dataToProcess as ProbeMonitorResponse
      ).probeId;

      metricRows.push(
        await this.buildMonitorMetricRow({
          projectId: data.projectId,
          monitorId: data.monitorId,
          metricName: DNS_ANSWER_METRIC_NAME,
          value: dnsAnswer.fingerprint,
          attributes: this.buildMonitorMetricAttributes({
            monitorId: data.monitorId,
            projectId: data.projectId,
            monitorName: data.monitorName,
            probeName: data.probeName,
            extraAttributes: {
              ...(probeId ? { probeId: probeId.toString() } : {}),
              [DNS_ANSWER_TEXT_ATTRIBUTE]: dnsAnswer.text,
            },
          }),
          metricPointType: MetricPointType.Gauge,
        }),
      );
    }

    /*
     * A Probe Status monitor's two counts, once per evaluation (every
     * minute): the "online probes" series issue #2733 asked for, kept by
     * the monitor that watches the probes, so a project pays for the
     * series only by creating one. It charts on the monitor's Metrics page
     * and can feed a dashboard or a Metrics monitor like any other series.
     */
    const probeStatusResponse: ProbeStatusMonitorResponse =
      data.dataToProcess as ProbeStatusMonitorResponse;

    if (
      Array.isArray(probeStatusResponse.probes) &&
      typeof probeStatusResponse.connectedProbeCount === "number" &&
      typeof probeStatusResponse.disconnectedProbeCount === "number"
    ) {
      await this.pushMonitorMetric({
        projectId: data.projectId,
        monitorId: data.monitorId,
        monitorName: data.monitorName,
        probeName: undefined,
        metricName: MonitorMetricType.ConnectedProbes,
        value: probeStatusResponse.connectedProbeCount,
        description: translationKey(
          "How many of the probes this monitor watches are connected",
        ),
        unit: "probes",
        metricPointType: MetricPointType.Gauge,
        metricRows: metricRows,
        metricNameServiceNameMap: metricNameServiceNameMap,
      });

      await this.pushMonitorMetric({
        projectId: data.projectId,
        monitorId: data.monitorId,
        monitorName: data.monitorName,
        probeName: undefined,
        metricName: MonitorMetricType.DisconnectedProbes,
        value: probeStatusResponse.disconnectedProbeCount,
        description: translationKey(
          "How many of the probes this monitor watches are disconnected",
        ),
        unit: "probes",
        metricPointType: MetricPointType.Gauge,
        metricRows: metricRows,
        metricNameServiceNameMap: metricNameServiceNameMap,
      });

      /*
       * And how many of them are connected but behind (#9501), so "Probes
       * Behind is greater than 0 for 10 minutes" can be judged over a
       * window as the other two are.
       */
      await this.pushMonitorMetric({
        projectId: data.projectId,
        monitorId: data.monitorId,
        monitorName: data.monitorName,
        probeName: undefined,
        metricName: MonitorMetricType.ProbesBehind,
        value: ProbeStatusMonitorUtil.getBehindProbeCount(probeStatusResponse),
        description: translationKey(
          "How many of the probes this monitor watches are behind",
        ),
        unit: "probes",
        metricPointType: MetricPointType.Gauge,
        metricRows: metricRows,
        metricNameServiceNameMap: metricNameServiceNameMap,
      });
    }

    // Process custom metrics from Custom Code and Synthetic Monitor responses
    const customCodeMetrics: CapturedMetric[] =
      (data.dataToProcess as ProbeMonitorResponse).customCodeMonitorResponse
        ?.capturedMetrics || [];

    const syntheticCustomMetrics: CapturedMetric[] = [];
    const syntheticResponsesForMetrics: Array<SyntheticMonitorResponse> =
      (data.dataToProcess as ProbeMonitorResponse).syntheticMonitorResponse ||
      [];
    for (const resp of syntheticResponsesForMetrics) {
      if (resp.capturedMetrics) {
        syntheticCustomMetrics.push(...resp.capturedMetrics);
      }
    }

    const allCustomMetrics: CapturedMetric[] = [
      ...customCodeMetrics,
      ...syntheticCustomMetrics,
    ].slice(0, 100);

    if (allCustomMetrics.length > 0) {
      logger.debug(
        `${data.monitorId.toString()} - Processing ${allCustomMetrics.length} custom metrics`,
      );
    }

    /*
     * Keys a script tried to write but is not allowed to own, collected
     * across the whole check so the operator gets one line naming them
     * rather than one per datapoint. Without it, an attribute that silently
     * never reaches a chart is indistinguishable from a bug in the script.
     */
    const droppedReservedAttributeKeys: Set<string> = new Set<string>();

    for (const customMetric of allCustomMetrics) {
      if (
        !customMetric.name ||
        typeof customMetric.name !== "string" ||
        typeof customMetric.value !== "number" ||
        isNaN(customMetric.value)
      ) {
        continue;
      }

      const prefixedName: string = `custom.monitor.${customMetric.name}`;

      /*
       * Script-supplied attributes first, OneUptime's own stamps after, so
       * the stamps are written onto a set the guard has already cleared of
       * every key OneUptime owns.
       */
      const sanitized: SanitizedCapturedMetricAttributes =
        CapturedMetricAttributeUtil.sanitize(customMetric.attributes);

      for (const droppedKey of sanitized.droppedReservedKeys) {
        droppedReservedAttributeKeys.add(droppedKey);
      }

      const extraAttributes: JSONObject = {
        ...sanitized.attributes,
        isCustomMetric: "true",
      };

      if ((data.dataToProcess as ProbeMonitorResponse).probeId) {
        extraAttributes["probeId"] = (
          data.dataToProcess as ProbeMonitorResponse
        ).probeId.toString();
      }

      const attributes: JSONObject = this.buildMonitorMetricAttributes({
        monitorId: data.monitorId,
        projectId: data.projectId,
        monitorName: data.monitorName,
        probeName: data.probeName,
        extraAttributes: extraAttributes,
      });

      const metricRow: JSONObject = await this.buildMonitorMetricRow({
        projectId: data.projectId,
        monitorId: data.monitorId,
        metricName: prefixedName,
        value: customMetric.value,
        attributes: attributes,
        metricPointType: MetricPointType.Gauge,
      });

      metricRows.push(metricRow);

      const metricType: MetricType = new MetricType();
      metricType.name = prefixedName;
      metricType.description = `Custom metric: ${customMetric.name}`;
      metricType.unit = "";

      metricNameServiceNameMap[prefixedName] = metricType;
    }

    if (droppedReservedAttributeKeys.size > 0) {
      logger.warn(
        `${data.monitorId.toString()} - Custom metric attributes dropped, these keys are reserved by OneUptime: ${Array.from(
          droppedReservedAttributeKeys,
        )
          .sort()
          .join(", ")}`,
      );
    }

    this.applyResourceAttributesToMetricRows({
      metricRows: metricRows,
      labels: data.monitorLabels,
      customFields: data.monitorCustomFields,
    });

    this.applyMonitorStepToMetricRows({
      metricRows: metricRows,
      monitorStepId: data.monitorStepId,
    });

    if (metricRows.length > 0) {
      if (data.waitUntilReadable) {
        await MetricService.insertJsonRows(metricRows, {
          clickhouseSettings: { wait_for_async_insert: 1 },
        });
      } else {
        await this.metricBuffer.addRows(metricRows);
      }
    }

    // index metrics
    TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: data.projectId,
      metricNameServiceNameMap: metricNameServiceNameMap,
    }).catch((err: Error) => {
      logger.error(err);
    });
  }
}
