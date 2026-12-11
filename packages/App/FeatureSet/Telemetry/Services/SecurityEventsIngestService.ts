import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import BadRequestException from "Common/Types/Exception/BadRequestException";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import { EventLoopBudget } from "Common/Server/Utils/EventLoop";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import ObjectID from "Common/Types/ObjectID";
import { resolveTelemetryRetentionInDays } from "Common/Types/Telemetry/TelemetryRetentionConfig";
import { buildSecurityEventDbRow } from "Common/Server/Utils/SecurityEvent/SecurityEventRow";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import logger, {
  getLogAttributesFromRequest,
  type RequestLike,
} from "Common/Server/Utils/Logger";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "Common/Server/Services/OpenTelemetryIngestService";
import SecurityEventService from "Common/Server/Services/SecurityEventService";
import NormalizedSecurityEvent from "Common/Types/SecurityEvent/NormalizedSecurityEvent";
import SecurityEventFormat from "Common/Types/SecurityEvent/SecurityEventFormat";
import SecurityEventNormalizer from "Common/Utils/SecurityEvent/SecurityEventNormalizer";
import ThreatIntelEnricher from "Common/Server/Utils/SecurityEvent/ThreatIntel/ThreatIntelEnricher";
import RealTimeDetections from "Common/Server/Utils/SecurityEvent/RealTime/RealTimeDetections";
import OtelIngestBaseService from "./OtelIngestBaseService";
import SecurityEventsQueueService from "./Queue/SecurityEventsQueueService";
import { TELEMETRY_LOG_FLUSH_BATCH_SIZE } from "../Config";
import TelemetryFanInWriter, {
  FanInSubmitResult,
  pushObservedAck,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import SecurityEventConnection from "Common/Models/DatabaseModels/SecurityEventConnection";
import SecurityEventConnectorProvider from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import TelemetryIngestionBudgetBatchMeter from "Common/Server/Utils/Telemetry/TelemetryIngestionBudgetBatchMeter";
import PushedConnectionAlerts, {
  PushedAlertsResult,
} from "Common/Server/Utils/SecurityEvent/Connectors/PushedConnectionAlerts";
import {
  PUSHED_CONNECTION_HEADER,
  PUSHED_CONNECTION_QUERY_PARAM,
} from "Common/Types/SecurityEvent/Connectors/PushedConnectionAddress";

class SecurityEventStorageFlushError extends Error {
  public constructor(error: unknown) {
    const message: string =
      error instanceof Error ? error.message : String(error);
    super(`Failed to flush security events to ClickHouse: ${message}`);
    this.name = "SecurityEventStorageFlushError";

    if (error instanceof Error && error.stack) {
      this.stack = `${this.stack}\nCaused by: ${error.stack}`;
    }
  }
}

/*
 * Security events ingest: HTTPS JSON in any supported dialect (OCSF,
 * Google SecOps UDM, SecOps detection alerts, generic security JSON),
 * normalized to OCSF and written to the SecurityEvent ClickHouse table.
 *
 * Pipeline shape mirrors FluentLogsIngestService: the HTTP handler
 * validates, enqueues, then responds 200; the queue worker normalizes
 * and batch-writes through the fan-in writer with ack-after-flush.
 */
export default class SecurityEventsIngestService extends OtelIngestBaseService {
  private static readonly DEFAULT_SERVICE_NAME: string = "Security Events";

  @CaptureSpan()
  public static async ingestSecurityEvents(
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

      const entries: Array<JSONObject> = this.extractEventsFromBody(req.body);

      if (entries.length === 0) {
        throw new BadRequestException(
          'No security events found in request. Send a JSON object, an array of objects, or { "events": [...] }.',
        );
      }

      /*
       * The connection a product names its alerts with (CrowdSec's
       * notification plugin, #11158): refused here, with what to do, when
       * this project has no such connection - the sender reads why in its
       * own log.
       */
      const connectionId: string = this.getRequestedConnectionId(req);
      const connection: SecurityEventConnection | null = connectionId
        ? await PushedConnectionAlerts.findConnection({
            projectId: (req as TelemetryRequest).projectId,
            connectionId,
          })
        : null;

      const format: SecurityEventFormat | null =
        this.getRequestedFormat(req) ||
        (connection?.provider === SecurityEventConnectorProvider.CrowdSec
          ? SecurityEventFormat.CrowdSec
          : connection?.provider === SecurityEventConnectorProvider.NeuVector
            ? SecurityEventFormat.NeuVector
            : null);

      req.body = {
        events: entries,
        ...(format ? { format } : {}),
        ...(connection?.id ? { connectionId: connection.id.toString() } : {}),
      } satisfies JSONObject;

      /*
       * Enqueue BEFORE acknowledging: if the Redis enqueue fails the
       * client gets an error and retries, instead of a 200 for events
       * that were silently lost. (Session replay ingest fixed the same
       * ordering; see TelemetryQueueService.addSessionReplayIngestJob.)
       */
      await SecurityEventsQueueService.addSecurityEventsIngestJob(
        req as TelemetryRequest,
      );

      Response.sendEmptySuccessResponse(req, res);

      return;
    } catch (error) {
      return next(error);
    }
  }

  @CaptureSpan()
  public static async processSecurityEventsFromQueue(
    req: ExpressRequest,
  ): Promise<void> {
    const pendingAcks: Array<Promise<void>> = [];

    try {
      const projectId: ObjectID = (req as TelemetryRequest).projectId;
      const budgetMeter: TelemetryIngestionBudgetBatchMeter | null =
        (req as TelemetryRequest).telemetryIngestionBudgetMeter || null;
      const body: JSONObject = (req.body || {}) as JSONObject;
      const entries: Array<JSONObject> = this.extractEventsFromBody(
        body["events"],
      );

      if (entries.length === 0) {
        logger.warn("Security events ingest: no events to process.");
        return;
      }

      const format: SecurityEventFormat | null =
        SecurityEventNormalizer.parseFormat((body["format"] as string) || "");

      /*
       * Normalize first: the batch's service attribution (which security
       * "source" service these events belong to) comes from the payload
       * when no explicit service-name header was sent.
       */
      const normalizedEvents: Array<NormalizedSecurityEvent> = [];

      /*
       * The event loop is handed back by the time the work took, not every
       * 500 events: an event's work grows with what it carries - a CEF or
       * LEEF line, a cloud audit record with nested request and response
       * parameters - so a count held the loop for as long as 500 of the
       * largest took. One budget for the batch, asked before each event as
       * it is normalized and again as it is written
       * (Common/Server/Utils/EventLoop.ts, #8925).
       */
      const eventLoopBudget: EventLoopBudget = new EventLoopBudget();

      for (const entry of entries) {
        if (eventLoopBudget.isSpent()) {
          await eventLoopBudget.handBack();
        }

        try {
          const normalized: NormalizedSecurityEvent | null =
            SecurityEventNormalizer.normalize(entry, format || undefined);

          if (normalized) {
            normalizedEvents.push(normalized);
          }
        } catch (normalizeError) {
          logger.error("Security events ingest: error normalizing event");
          logger.error(normalizeError);
        }
      }

      if (normalizedEvents.length === 0) {
        logger.warn(
          "Security events ingest: no valid events after normalization",
        );
        return;
      }

      // Alerts sent through a connection are kept as its poll would keep them, and open its cases.
      const connectionId: string =
        typeof body["connectionId"] === "string" ? body["connectionId"] : "";

      if (connectionId) {
        let connection: SecurityEventConnection | null = null;

        try {
          connection = await PushedConnectionAlerts.findConnection({
            projectId,
            connectionId,
          });
        } catch (error) {
          // Deleted since the request was taken: kept as events, opening nothing.
          logger.warn(
            `Security events ingest: the connection ${connectionId} the alerts name is gone; storing them as events. ${error instanceof Error ? error.message : String(error)}`,
          );
        }

        if (connection) {
          const pushedResult: PushedAlertsResult =
            await PushedConnectionAlerts.receive({
              projectId,
              connection,
              events: normalizedEvents,
            });

          if (pushedResult.storedBytes !== undefined) {
            budgetMeter?.recordPrecomputedBytes(pushedResult.storedBytes);
          } else if (pushedResult.duplicates > 0) {
            budgetMeter?.recordDroppedRows();
          }

          return;
        }
      }

      /*
       * Threat-intel enrichment BEFORE row building: stamped threat.*
       * attributes flow into attributes/attributeKeys inside
       * buildSecurityEventDbRow. One batched, cache-guarded lookup for
       * the whole batch; a failure inside leaves events unenriched and
       * never blocks ingest.
       */
      await ThreatIntelEnricher.enrichNormalizedEvents({
        projectId,
        events: normalizedEvents,
      });

      const serviceName: string = this.getServiceNameFromHeaders(
        req,
        normalizedEvents[0]!.productName ||
          normalizedEvents[0]!.vendorName ||
          this.DEFAULT_SERVICE_NAME,
      );

      const serviceMetadata: TelemetryServiceMetadata =
        await OTelIngestService.telemetryServiceFromName({
          serviceName,
          projectId,
        });

      const retentionDays: number = resolveTelemetryRetentionInDays({
        pillar: "securityEvents",
        serviceConfig: serviceMetadata.serviceRetentionConfig,
        serviceRetentionInDays: serviceMetadata.serviceRetentionInDays,
        projectConfig: serviceMetadata.projectRetentionConfig,
        projectRetentionInDays: serviceMetadata.projectRetentionInDays,
      });

      const dbRows: Array<JSONObject> = [];
      let processed: number = 0;

      for (const normalized of normalizedEvents) {
        try {
          if (eventLoopBudget.isSpent()) {
            await eventLoopBudget.handBack();
          }

          const dbRow: JSONObject = this.toDbRow({
            normalized,
            projectId,
            serviceMetadata,
            retentionDays,
          });
          dbRows.push(dbRow);
          budgetMeter?.recordRow({
            tableName: AnalyticsTableName.SecurityEvent,
            row: dbRow,
          });
          processed++;

          if (dbRows.length >= TELEMETRY_LOG_FLUSH_BATCH_SIZE) {
            await this.submitEventsBuffer(projectId, dbRows, pendingAcks);
          }
        } catch (processingError) {
          if (processingError instanceof SecurityEventStorageFlushError) {
            throw processingError;
          }

          logger.error("Security events ingest: error processing event");
          logger.error(processingError);
        }
      }

      await this.submitEventsBuffer(projectId, dbRows, pendingAcks, true);

      await Promise.all(pendingAcks);

      logger.debug(
        `Security events ingest: processed ${processed} events for project ${projectId.toString()}`,
      );

      dbRows.length = 0;

      try {
        if (req.body) {
          req.body = null;
        }
      } catch (cleanupError) {
        logger.error("Security events ingest: error during memory cleanup");
        logger.error(cleanupError);
      }
    } catch (error) {
      await Promise.allSettled(pendingAcks);

      logger.error(
        "Security events ingest: critical error",
        getLogAttributesFromRequest(req as RequestLike),
      );
      logger.error(error, getLogAttributesFromRequest(req as RequestLike));
      throw error;
    }
  }

  /*
   * Build the ClickHouse row for one normalized event. Delegates to the
   * shared builder in Common so the detection engine's Detection Finding
   * rows can never drift from ingest's shape.
   */
  public static toDbRow(data: {
    normalized: NormalizedSecurityEvent;
    projectId: ObjectID;
    serviceMetadata: TelemetryServiceMetadata;
    retentionDays: number;
  }): JSONObject {
    return buildSecurityEventDbRow(data);
  }

  /*
   * Accept the shapes clients actually send: a bare object (one event),
   * a bare array, { events: [...] }, { entries: [...] }, or
   * { logs: [...] } (some forwarders hardcode that key).
   */
  private static extractEventsFromBody(body: unknown): Array<JSONObject> {
    if (!body) {
      return [];
    }

    /*
     * Bytes are no events (#10795): a gzip body of no JSON type, or
     * protobuf, which the route hands on as they are. Refused as plain
     * text is, which no parser reads. Their numbered keys made them one
     * event of their bytes, stored as { type: "Buffer", data: [...] }.
     */
    if (Buffer.isBuffer(body) || body instanceof Uint8Array) {
      return [];
    }

    if (Array.isArray(body)) {
      return (body as JSONArray).filter((item: unknown): boolean => {
        return (
          typeof item === "object" && item !== null && !Array.isArray(item)
        );
      }) as Array<JSONObject>;
    }

    if (typeof body !== "object") {
      return [];
    }

    const asObject: JSONObject = body as JSONObject;

    for (const key of ["events", "entries", "logs"]) {
      const nested: unknown = asObject[key];
      if (Array.isArray(nested)) {
        return this.extractEventsFromBody(nested);
      }
    }

    if (Object.keys(asObject).length > 0) {
      return [asObject];
    }

    return [];
  }

  // The connection a request's alerts belong to: ?connection=, or the header.
  private static getRequestedConnectionId(req: ExpressRequest): string {
    const fromQuery: unknown = req.query?.[PUSHED_CONNECTION_QUERY_PARAM];
    const fromHeader: unknown = req.headers?.[PUSHED_CONNECTION_HEADER];

    return String(
      (typeof fromQuery === "string" ? fromQuery : "") ||
        (typeof fromHeader === "string" ? fromHeader : "") ||
        "",
    ).trim();
  }

  private static getRequestedFormat(
    req: ExpressRequest,
  ): SecurityEventFormat | null {
    const fromQuery: string = String(req.query?.["format"] || "");
    const fromHeader: string = String(
      req.headers?.["x-oneuptime-security-event-format"] || "",
    );
    const fromBody: string =
      req.body && typeof req.body === "object" && !Array.isArray(req.body)
        ? String((req.body as JSONObject)["format"] || "")
        : "";

    return SecurityEventNormalizer.parseFormat(
      fromQuery || fromHeader || fromBody,
    );
  }

  /*
   * Each batch goes to the fan-in writer, and is then screened against the
   * project's real-time detection rules (RealTimeDetections), which never
   * throws into ingest: a rule that may match gets a job that confirms it
   * once the batch can be read.
   */
  private static async submitEventsBuffer(
    projectId: ObjectID,
    rows: Array<JSONObject>,
    pendingAcks: Array<Promise<void>>,
    force: boolean = false,
  ): Promise<void> {
    while (
      rows.length >= TELEMETRY_LOG_FLUSH_BATCH_SIZE ||
      (force && rows.length > 0)
    ) {
      const batch: Array<JSONObject> = rows.splice(
        0,
        Math.min(rows.length, TELEMETRY_LOG_FLUSH_BATCH_SIZE),
      );

      if (batch.length === 0) {
        continue;
      }

      const submission: FanInSubmitResult = await TelemetryFanInWriter.submit(
        SecurityEventService,
        batch,
      );
      pushObservedAck(pendingAcks, submission.flushed, (error: Error) => {
        return new SecurityEventStorageFlushError(error);
      });

      await RealTimeDetections.screen({ projectId, rows: batch });
    }
  }
}
