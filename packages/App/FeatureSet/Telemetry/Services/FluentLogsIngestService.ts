import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import { TelemetryBatch } from "Common/Server/Utils/PatternWorkScope";
import BadRequestException from "Common/Types/Exception/BadRequestException";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  headerValueToString,
} from "Common/Server/Utils/Express";
import { isTextContentType } from "Common/Server/Middleware/RequestBodyAfterAuthentication";
import Response from "Common/Server/Utils/Response";
import { QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS } from "Common/Server/Infrastructure/QueueUnavailable";
import { EventLoopBudget } from "Common/Server/Utils/EventLoop";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import LogSeverity, {
  logSeverityFromNumber,
  logSeverityNumberFromText,
} from "Common/Types/Log/LogSeverity";
import { resolveTelemetryRetentionInDays } from "Common/Types/Telemetry/TelemetryRetentionConfig";
import TelemetryUtil, {
  AttributeType,
} from "Common/Server/Utils/Telemetry/Telemetry";
import { JSONObject } from "Common/Types/JSON";
import Dictionary from "Common/Types/Dictionary";
import logger, {
  getLogAttributesFromRequest,
  type RequestLike,
} from "Common/Server/Utils/Logger";
import OTelIngestService, {
  TelemetryServiceMetadata,
  getScalarEntityKeyColumns,
} from "Common/Server/Services/OpenTelemetryIngestService";
import LogService from "Common/Server/Services/LogService";
import OtelIngestBaseService from "./OtelIngestBaseService";
import FluentLogsQueueService from "./Queue/FluentLogsQueueService";
import LogPipelineService, { LoadedPipeline } from "./LogPipelineService";
import LogDropFilterService, {
  LoadedLogDropFilter,
} from "./LogDropFilterService";
import LogScrubRuleService from "./LogScrubRuleService";
import { loadProjectConfigOrNone } from "../Utils/ProjectConfigLoad";
import { isScrubRulesUnreadable } from "../Utils/ScrubRulesUnreadable";
import SecurityAddressVaultWriter, {
  SecurityAddressVaultBatch,
} from "Common/Server/Utils/SecurityEvent/AddressVault/SecurityAddressVaultWriter";
import SecurityUserVaultWriter, {
  SecurityUserVaultBatch,
} from "Common/Server/Utils/SecurityEvent/UserVault/SecurityUserVaultWriter";
import { TELEMETRY_LOG_FLUSH_BATCH_SIZE } from "../Config";
import TelemetryFanInWriter, {
  FanInSubmitResult,
  pushObservedAck,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import FluentRecordTimeUtil, {
  FluentRecordTime,
} from "../Utils/FluentRecordTime";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import TelemetryIngestAttribution from "Common/Server/Utils/Telemetry/TelemetryIngestAttribution";
import TelemetryIngestionBudgetBatchMeter from "Common/Server/Utils/Telemetry/TelemetryIngestionBudgetBatchMeter";
import {
  measureTelemetryIngestRequest,
  sendTelemetryIngestionBudgetRefusal,
} from "Common/Server/Utils/Telemetry/TelemetryIngestionBudgetHttp";
import { TelemetryIngestShedError } from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";

class FluentLogStorageFlushError extends Error {
  public constructor(error: unknown) {
    const message: string =
      error instanceof Error ? error.message : String(error);
    super(`Failed to flush fluent logs to ClickHouse: ${message}`);
    this.name = "FluentLogStorageFlushError";

    if (error instanceof Error && error.stack) {
      this.stack = `${this.stack}\nCaused by: ${error.stack}`;
    }
  }
}

export default class FluentLogsIngestService extends OtelIngestBaseService {
  private static readonly DEFAULT_SERVICE_NAME: string = "Fluentd";

  // Fields to check for the log body (in priority order)
  private static readonly BODY_FIELDS: Array<string> = [
    "message",
    "log",
    "msg",
    "body",
    "text",
  ];

  // Fields to check for severity
  private static readonly SEVERITY_FIELDS: Array<string> = [
    "level",
    "severity",
    "loglevel",
    "log_level",
    "priority",
    "severityText",
    "severity_text",
  ];

  // Fields to check for trace ID
  private static readonly TRACE_ID_FIELDS: Array<string> = [
    "trace_id",
    "traceId",
    "traceid",
  ];

  // Fields to check for span ID
  private static readonly SPAN_ID_FIELDS: Array<string> = [
    "span_id",
    "spanId",
    "spanid",
  ];

  // Fields that are extracted separately and should not be duplicated as attributes
  private static readonly EXCLUDED_ATTRIBUTE_FIELDS: Set<string> = new Set([
    "message",
    "log",
    "msg",
    "body",
    "text",
    "level",
    "severity",
    "loglevel",
    "log_level",
    "priority",
    "severityText",
    "severity_text",
    "trace_id",
    "traceId",
    "traceid",
    "span_id",
    "spanId",
    "spanid",
  ]);

  @CaptureSpan()
  public static async ingestFluentLogs(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      if (!(req as TelemetryRequest).projectId) {
        throw new BadRequestException(
          "Invalid request - projectId not found in request.",
        );
      }

      /*
       * The size the worker shares the batch out at over its teams' and
       * labels' budgets and the usage metrics (#10102): what the request
       * path counted, read before the body is reshaped below. Only for a
       * project that needs it; two set lookups for any other.
       */
      const ingestBytes: number | undefined =
        await TelemetryIngestAttribution.getRequestBytesToShare({
          projectId: (req as TelemetryRequest).projectId,
          charge: (req as TelemetryRequest).telemetryIngestionBudgetCharge,
          measure: () => {
            return measureTelemetryIngestRequest({
              req: req,
              surface: TelemetryIngestSurface.Fluent,
            });
          },
        });

      /*
       * A text body - plain lines, gzip-compressed or not - is its bytes:
       * read as its lines (normalizeLogEntries). Newline-delimited JSON
       * comes as the values of its lines, read by the route (#10769). A
       * Buffer never goes through toJSON - { type: "Buffer", data: [...] },
       * stored as one log of its bytes as numbers.
       */
      if (
        req.body?.toJSON &&
        !Buffer.isBuffer(req.body) &&
        !(req.body instanceof Uint8Array)
      ) {
        req.body = req.body.toJSON();
      }

      /*
       * A body of a type the route reads none of - Fluent Bit's default,
       * msgpack - holds no records: left unread, it is an empty object, and
       * it was stored as one log of "{}", answered 200, the records lost;
       * gzip-compressed, its bytes were stored as lines of binary. A body
       * kept as its bytes is read as its lines only when it is text.
       */
      const isBytes: boolean =
        Buffer.isBuffer(req.body) || req.body instanceof Uint8Array;
      const entries: Array<JSONObject> =
        isBytes &&
        !isTextContentType(headerValueToString(req.headers["content-type"]))
          ? []
          : this.normalizeLogEntries(req.body);

      if (entries.length === 0) {
        throw new BadRequestException(
          "The request holds no log records OneUptime reads. Send them as JSON, newline-delimited JSON or lines of text: set Fluent Bit's format to json_lines or json.",
        );
      }

      if (ingestBytes !== undefined) {
        (req as TelemetryRequest).telemetryIngestBytes = ingestBytes;
      }

      req.body = {
        entries,
      } satisfies JSONObject;

      /*
       * Acknowledge only after queue admission, as the OTLP endpoints do.
       * This answered 200 first and queued after, so a batch the queue then
       * refused was lost behind a success: Fluentd drops a chunk it was
       * answered 200 for, and it retries a 503. The queue service logs the
       * failure; the sender is told nothing of the backend or its payload.
       */
      try {
        await FluentLogsQueueService.addFluentLogIngestJob(
          req as TelemetryRequest,
        );
      } catch (enqueueError) {
        /*
         * Preserve 429 + Retry-After when TelemetryIngestShedding rejects at
         * enqueue time instead of downgrading it to a bare 503 (#12030).
         */
        if (enqueueError instanceof TelemetryIngestShedError) {
          return sendTelemetryIngestionBudgetRefusal({
            req: req,
            res: res,
            refusal: enqueueError.refusal,
            surface: TelemetryIngestSurface.Fluent,
          });
        }

        return Response.sendCustomResponse(
          req,
          res,
          503,
          { message: "Telemetry queue unavailable. Please retry." },
          // When to send it again (QueueUnavailable, #12923).
          { "Retry-After": String(QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS) },
        );
      }

      Response.sendEmptySuccessResponse(req, res);

      return;
    } catch (error) {
      return next(error);
    }
  }

  @CaptureSpan()
  public static async processFluentLogsFromQueue(
    req: ExpressRequest,
  ): Promise<void> {
    await this.processFluentLogsAsync(req);
  }

  @CaptureSpan()
  @TelemetryBatch()
  private static async processFluentLogsAsync(
    req: ExpressRequest,
  ): Promise<void> {
    /*
     * Durability acks from the fan-in writer, one per submitted batch. The
     * job only completes once every ack has resolved (ack-after-flush), so
     * a payload whose rows never landed fails and is retried by BullMQ.
     * Declared outside the try so the catch can settle them — an error
     * thrown mid-processing must not leave rejected acks unobserved.
     */
    const pendingAcks: Array<Promise<void>> = [];

    try {
      const projectId: ObjectID = (req as TelemetryRequest).projectId;
      const entries: Array<JSONObject> = this.extractEntriesFromRequest(
        req.body,
      );

      if (entries.length === 0) {
        logger.warn("Fluent logs ingest: no entries to process.");
        return;
      }

      const serviceName: string = this.getServiceNameFromHeaders(
        req,
        this.DEFAULT_SERVICE_NAME,
      );

      const serviceMetadata: TelemetryServiceMetadata =
        await OTelIngestService.telemetryServiceFromName({
          serviceName,
          projectId,
        });

      /*
       * Whose logs these are (TelemetryIngestAttribution, #10102): every
       * entry is the one service's, so it is offered once with all of
       * them. A used-up budget of its team or a label drops the batch, as
       * it drops an OTLP resource's records; it is counted all the same.
       */
      const attribution: TelemetryIngestAttribution | null =
        (req as TelemetryRequest).telemetryIngestAttribution || null;
      const budgetMeter: TelemetryIngestionBudgetBatchMeter | null =
        (req as TelemetryRequest).telemetryIngestionBudgetMeter || null;

      if (
        attribution &&
        !(await attribution.admitResource({
          primaryEntityId: serviceMetadata.primaryEntityId,
          primaryEntityType: serviceMetadata.primaryEntityType,
          name: serviceName,
          records: entries.length,
        }))
      ) {
        budgetMeter?.recordDroppedRows();
        await attribution.settle();
        logger.debug(
          `Fluent logs ingest: dropped ${entries.length} entries for project ${projectId.toString()}: a team or label budget of ${serviceName} is used up.`,
        );
        return;
      }

      const baseAttributes: Dictionary<AttributeType | Array<AttributeType>> =
        TelemetryUtil.getAttributesForServiceIdAndServiceName({
          serviceId: serviceMetadata.primaryEntityId,
          serviceName,
        });

      /*
       * Load pipelines, drop filters, and scrub rules once per batch so
       * Fluentd-ingested logs go through the same processing stage as the
       * OTLP path (OtelLogsIngestService.processLogsAsync). Without this,
       * configured LogPipelines / drop filters / scrub rules are silently
       * bypassed for the dedicated /fluentd/v1/logs endpoint. (Fluent Bit
       * ships the OpenTelemetry output and lands on the OTLP path, which
       * already applies these.) A load failure is logged and swallowed so a
       * config lookup error can never fail ingest - but for scrub rules the
       * project is known to have: the batch is not stored without them, and
       * is tried again (#12550).
       */
      // All at once, each on its own (#12281).
      const [loadedPipelines, loadedDropFilters, loadedScrubRules]: [
        Array<LoadedPipeline>,
        Array<LoadedLogDropFilter>,
        Awaited<ReturnType<typeof LogScrubRuleService.loadScrubRules>>,
      ] = await Promise.all([
        loadProjectConfigOrNone({
          surface: "Fluent logs ingest",
          what: "log pipelines",
          projectId: projectId,
          load: (): Promise<Array<LoadedPipeline>> => {
            return LogPipelineService.loadPipelines(projectId);
          },
          none: [],
        }),
        loadProjectConfigOrNone({
          surface: "Fluent logs ingest",
          what: "log drop filters",
          projectId: projectId,
          load: (): Promise<Array<LoadedLogDropFilter>> => {
            return LogDropFilterService.loadDropFilters(projectId);
          },
          none: [],
        }),
        loadProjectConfigOrNone({
          surface: "Fluent logs ingest",
          what: "log scrub rules",
          projectId: projectId,
          load: (): Promise<
            Awaited<ReturnType<typeof LogScrubRuleService.loadScrubRules>>
          > => {
            return LogScrubRuleService.loadScrubRules(projectId);
          },
          none: [],
        }),
      ]);

      /*
       * The addresses this batch's IP Address Hash rules hide, kept for
       * Security Events' address vault when Security Events reads the
       * project's logs (#10395), and written after the batch's logs.
       */
      const addressVault: SecurityAddressVaultBatch | null =
        await SecurityAddressVaultWriter.startBatch({
          projectId: projectId,
          signal: "log",
          scrubRules: loadedScrubRules,
        });

      /*
       * The users this batch's Hash rules hide where Security Events reads a
       * user, kept for its user vault when Security Events reads the
       * project's logs (#10632): null - and nothing kept - otherwise. Written
       * after the batch's logs, never awaited, as the address vault is.
       */
      const userVault: SecurityUserVaultBatch | null =
        await SecurityUserVaultWriter.startBatch({
          projectId: projectId,
          signal: "log",
          scrubRules: loadedScrubRules,
        });

      const dbLogs: Array<JSONObject> = [];
      let processed: number = 0;
      /*
       * Handed back by the time the work took, not every so many entries,
       * so a large batch doesn't starve the health probes: an entry's work
       * grows with what it carries - a record can be a map of thousands of
       * values, each read by every scrub rule (Common/Server/Utils/EventLoop.ts).
       */
      const eventLoopBudget: EventLoopBudget = new EventLoopBudget();

      for (const entry of entries) {
        try {
          if (eventLoopBudget.isSpent()) {
            await eventLoopBudget.handBack();
          }
          const ingestionDate: Date = OneUptimeDate.getCurrentDate();
          const ingestionDateTime: string =
            OneUptimeDate.toClickhouseDateTime(ingestionDate);
          /*
           * When the log happened: the record's own time, else the time
           * Fluentd gave the event (the guide's fluentd_time), else now
           * (FluentRecordTime, issue #8010). Fluentd's HTTP output sends
           * only the record, so before every log was stored at the time it
           * was processed here: a backlog, or a batch sent again after an
           * outage, all at the time it arrived.
           */
          const recordTime: FluentRecordTime = FluentRecordTimeUtil.read(
            entry,
            ingestionDate,
          );

          const body: string = this.extractBodyFromEntry(entry);
          const severityInfo: { number: number; text: LogSeverity } =
            this.extractSeverityFromEntry(entry);
          const traceId: string =
            this.extractStringField(entry, this.TRACE_ID_FIELDS) || "";
          const spanId: string =
            this.extractStringField(entry, this.SPAN_ID_FIELDS) || "";

          const entryAttributes: Dictionary<
            AttributeType | Array<AttributeType>
          > = this.buildFluentAttributes(entry, recordTime.field);

          const attributes: Dictionary<AttributeType | Array<AttributeType>> = {
            ...baseAttributes,
            ...entryAttributes,
          };

          const retentionDays: number = resolveTelemetryRetentionInDays({
            pillar: "logs",
            bucketKey: severityInfo.text,
            serviceConfig: serviceMetadata.serviceRetentionConfig,
            serviceRetentionInDays: serviceMetadata.serviceRetentionInDays,
            projectConfig: serviceMetadata.projectRetentionConfig,
            projectRetentionInDays: serviceMetadata.projectRetentionInDays,
          });
          const retentionDate: Date = OneUptimeDate.addRemoveDurationInDays(
            ingestionDate,
            retentionDays,
          );

          let logRow: JSONObject = {
            _id: ObjectID.generateTimeOrdered().toString(),
            createdAt: ingestionDateTime,
            projectId: projectId.toString(),
            primaryEntityId: serviceMetadata.primaryEntityId.toString(),
            primaryEntityType: serviceMetadata.primaryEntityType,
            entityKeys: serviceMetadata.entityKeys || [],
            // serviceEntityKey from the resolved service; '' for the rest.
            ...getScalarEntityKeyColumns(serviceMetadata),
            time: OneUptimeDate.toClickhouseDateTime64(
              recordTime.timeDate,
              recordTime.timeUnixNano,
            ),
            timeUnixNano: recordTime.timeUnixNano,
            severityNumber: severityInfo.number,
            severityText: severityInfo.text,
            attributes,
            attributeKeys: TelemetryUtil.getAttributeKeys(attributes),
            traceId,
            spanId,
            body,
            retentionDate: OneUptimeDate.toClickhouseDateTime(retentionDate),
          } satisfies JSONObject;

          /*
           * Apply the same log-processing stage as the OTLP path, in the
           * same order: drop filter (skip the row entirely), then sensitive
           * data scrubbing, then pipeline processors. Each guarded on a
           * non-empty rule set so projects with none configured pay no cost.
           */
          if (
            loadedDropFilters.length > 0 &&
            LogDropFilterService.shouldDropLog(logRow, loadedDropFilters)
          ) {
            budgetMeter?.recordDroppedRows();
            continue;
          }

          if (loadedScrubRules.length > 0) {
            logRow = LogScrubRuleService.scrubLog(
              logRow,
              loadedScrubRules,
              addressVault,
              { hashedUsers: userVault },
            );
          }

          if (loadedPipelines.length > 0) {
            logRow = LogPipelineService.processLog(logRow, loadedPipelines);
          }

          dbLogs.push(logRow);
          budgetMeter?.recordRow({
            tableName: AnalyticsTableName.Log,
            row: logRow,
          });
          processed++;

          if (dbLogs.length >= TELEMETRY_LOG_FLUSH_BATCH_SIZE) {
            await this.submitLogsBuffer(dbLogs, pendingAcks);
          }
        } catch (processingError) {
          if (processingError instanceof FluentLogStorageFlushError) {
            throw processingError;
          }

          logger.error("Fluent logs ingest: error processing entry");
          logger.error(processingError);
        }
      }

      // The batch's attribution, counted in one round trip (#10102).
      await attribution?.settle();

      await this.submitLogsBuffer(dbLogs, pendingAcks, true);

      /*
       * Ack-after-flush: wait for every fan-in batch containing this
       * job's rows to durably land in ClickHouse before the job is
       * allowed to succeed. A rejected ack (batch definitively failed
       * after the writer's own retries) fails the job so BullMQ
       * re-processes the payload.
       */
      await Promise.all(pendingAcks);

      // The logs are stored: their hashed addresses and users go to the vaults, on their own.
      addressVault?.write();
      userVault?.write();

      if (processed === 0) {
        logger.warn("Fluent logs ingest: no valid entries processed");
      } else {
        logger.debug(
          `Fluent logs ingest: processed ${processed} entries for project ${projectId.toString()}`,
        );
      }

      dbLogs.length = 0;

      try {
        if (req.body) {
          req.body = null;
        }
      } catch (cleanupError) {
        logger.error("Fluent logs ingest: error during memory cleanup");
        logger.error(cleanupError);
      }
    } catch (error) {
      /*
       * Settle all outstanding write acks before rethrowing: an error
       * thrown mid-processing (entry parse failure, lost body, ...) must
       * not leave still-pending ack promises to reject unobserved later.
       * The original error stays the one reported to BullMQ.
       */
      await Promise.allSettled(pendingAcks);

      // Logged where its scrub rules failed to load, once a minute (#12550).
      if (!isScrubRulesUnreadable(error)) {
        logger.error(
          "Fluent logs ingest: critical error",
          getLogAttributesFromRequest(req as RequestLike),
        );
        logger.error(error, getLogAttributesFromRequest(req as RequestLike));
      }
      throw error;
    }
  }

  private static extractEntriesFromRequest(body: unknown): Array<JSONObject> {
    if (!body || typeof body !== "object") {
      return [];
    }

    const payload: JSONObject = body as JSONObject;
    const entries: unknown = payload["entries"];

    if (!entries) {
      return [];
    }

    if (Array.isArray(entries)) {
      return entries
        .map((item: unknown) => {
          if (item === null || item === undefined) {
            return undefined;
          }

          if (typeof item === "object" && !Array.isArray(item)) {
            return item as JSONObject;
          }

          if (typeof item === "string") {
            return { message: item } as JSONObject;
          }

          return { message: String(item) } as JSONObject;
        })
        .filter((item: JSONObject | undefined): item is JSONObject => {
          return item !== undefined;
        });
    }

    return this.normalizeLogEntries(entries);
  }

  private static normalizeLogEntries(payload: unknown): Array<JSONObject> {
    if (payload === undefined || payload === null) {
      return [];
    }

    if (typeof payload === "string") {
      const trimmed: string = payload.trim();

      if (!trimmed) {
        return [];
      }

      if (trimmed.includes("\n")) {
        return trimmed
          .split(/\r?\n/)
          .map((line: string) => {
            return line.trim();
          })
          .filter((line: string) => {
            return line.length > 0;
          })
          .map((line: string) => {
            return { message: line } as JSONObject;
          });
      }

      return [{ message: trimmed } as JSONObject];
    }

    if (Buffer.isBuffer(payload)) {
      return this.normalizeLogEntries(payload.toString("utf-8"));
    }

    if (Array.isArray(payload)) {
      const results: Array<JSONObject> = [];

      for (const item of payload) {
        results.push(...this.normalizeLogEntries(item));
      }

      return results;
    }

    if (typeof payload === "object") {
      const obj: JSONObject = payload as JSONObject;

      // Unwrap container fields
      if (obj["json"] !== undefined) {
        return this.normalizeLogEntries(obj["json"]);
      }

      if (obj["entries"] !== undefined) {
        return this.normalizeLogEntries(obj["entries"]);
      }

      /*
       * A record with no field says nothing: no log. It is also what an
       * unread body is left as (see ingestFluentLogs).
       */
      if (Object.keys(obj).length === 0) {
        return [];
      }

      // This object IS a log entry - preserve it with all its fields
      return [obj];
    }

    return [{ message: String(payload) } as JSONObject];
  }

  private static extractBodyFromEntry(entry: JSONObject): string {
    for (const field of this.BODY_FIELDS) {
      const value: unknown = entry[field];

      if (value !== undefined && value !== null) {
        if (typeof value === "string") {
          return value;
        }

        try {
          return JSON.stringify(value);
        } catch {
          continue;
        }
      }
    }

    // Fallback: stringify the entire entry
    try {
      return JSON.stringify(entry);
    } catch {
      return "";
    }
  }

  private static extractSeverityFromEntry(entry: JSONObject): {
    number: number;
    text: LogSeverity;
  } {
    const severityValue: string | undefined = this.extractStringField(
      entry,
      this.SEVERITY_FIELDS,
    );

    if (!severityValue) {
      return { number: 0, text: LogSeverity.Unspecified };
    }

    /*
     * The level word, as every log ingest reads one: the same table OTLP
     * reads a record's severityText with (LOG_SEVERITY_NUMBER_BY_TEXT,
     * issue #8425), so `{"level": "critical"}` is stored the same way
     * whether Fluent Bit or an OTLP exporter sent it. Any other value -
     * a number included - is Unspecified.
     */
    const severityNumber: number = logSeverityNumberFromText(severityValue);

    return {
      number: severityNumber,
      text: logSeverityFromNumber(severityNumber),
    };
  }

  private static extractStringField(
    entry: JSONObject,
    fields: Array<string>,
  ): string | undefined {
    for (const field of fields) {
      const value: unknown = entry[field];

      if (value !== undefined && value !== null) {
        if (typeof value === "string" && value.trim()) {
          return value.trim();
        }

        if (typeof value === "number") {
          return value.toString();
        }
      }
    }

    return undefined;
  }

  /*
   * Every field but the ones read as the log's body, severity, trace and
   * span, and the one its time was read from (`timeField`): a time field
   * that held no time stays an attribute, as every time field did before.
   */
  private static buildFluentAttributes(
    entry: JSONObject,
    timeField: string | null = null,
  ): Dictionary<AttributeType | Array<AttributeType>> {
    const attributes: Dictionary<AttributeType | Array<AttributeType>> = {};

    for (const [key, value] of Object.entries(entry)) {
      if (this.EXCLUDED_ATTRIBUTE_FIELDS.has(key) || key === timeField) {
        continue;
      }

      if (value === null || value === undefined) {
        continue;
      }

      const attributeKey: string = `fluentd.${key}`;

      if (
        typeof value === "string" ||
        typeof value === "number" ||
        typeof value === "boolean"
      ) {
        attributes[attributeKey] = value;
      } else if (Array.isArray(value)) {
        try {
          attributes[attributeKey] = JSON.stringify(value);
        } catch {
          // skip
        }
      } else if (typeof value === "object") {
        const nested: Dictionary<AttributeType | Array<AttributeType>> =
          this.flattenToAttributes(value as JSONObject, attributeKey);
        Object.assign(attributes, nested);
      }
    }

    return attributes;
  }

  private static flattenToAttributes(
    obj: JSONObject,
    prefix: string,
  ): Dictionary<AttributeType | Array<AttributeType>> {
    const result: Dictionary<AttributeType | Array<AttributeType>> = {};

    for (const [key, value] of Object.entries(obj)) {
      if (value === null || value === undefined) {
        continue;
      }

      const fullKey: string = `${prefix}.${key}`;

      if (
        typeof value === "string" ||
        typeof value === "number" ||
        typeof value === "boolean"
      ) {
        result[fullKey] = value;
      } else if (Array.isArray(value)) {
        try {
          result[fullKey] = JSON.stringify(value);
        } catch {
          // skip
        }
      } else if (typeof value === "object") {
        Object.assign(
          result,
          this.flattenToAttributes(value as JSONObject, fullKey),
        );
      }
    }

    return result;
  }

  /*
   * Hand accumulated log rows to the shared fan-in writer, which batches
   * them ACROSS jobs and inserts through a small per-pod concurrency gate
   * (see TelemetryFanInWriter). Awaiting this method is only the writer's
   * acceptance/backpressure gate — durability acks land in `pendingAcks`
   * and MUST be awaited before the job completes (ack-after-flush).
   */
  private static async submitLogsBuffer(
    logs: Array<JSONObject>,
    pendingAcks: Array<Promise<void>>,
    force: boolean = false,
  ): Promise<void> {
    while (
      logs.length >= TELEMETRY_LOG_FLUSH_BATCH_SIZE ||
      (force && logs.length > 0)
    ) {
      const batch: Array<JSONObject> = logs.splice(
        0,
        Math.min(logs.length, TELEMETRY_LOG_FLUSH_BATCH_SIZE),
      );

      if (batch.length === 0) {
        continue;
      }

      const submission: FanInSubmitResult = await TelemetryFanInWriter.submit(
        LogService,
        batch,
      );
      pushObservedAck(pendingAcks, submission.flushed, (error: Error) => {
        return new FluentLogStorageFlushError(error);
      });
    }
  }
}
