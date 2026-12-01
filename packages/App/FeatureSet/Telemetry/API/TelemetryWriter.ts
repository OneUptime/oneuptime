import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
  RequestHandler,
} from "Common/Server/Utils/Express";
import ClusterKeyAuthorization from "Common/Server/Middleware/ClusterKeyAuthorization";
import RequestBodyAfterAuthentication from "Common/Server/Middleware/RequestBodyAfterAuthentication";
import { REPORT_REQUEST_BODY_LIMIT } from "Common/Server/Utils/RequestBodyLimit";
import TelemetryFanInWriter, {
  FanInInsertTarget,
  FanInSubmitResult,
  type ClickHouseSettings,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import { isTelemetryWriterForwardingEnabled } from "Common/Server/Utils/Telemetry/TelemetryWriterClient";
import {
  InflightGate,
  TableTargetResolver,
  WriterInsertOutcome,
  createTableTargetResolver,
  estimateWriterRequestBytes,
  handleWriterInsert,
  readWriterMaxInflightBytesFromEnv,
  readWriterMaxInflightRequestsFromEnv,
} from "Common/Server/Utils/Telemetry/TelemetryWriterServer";
import { JSONObject } from "Common/Types/JSON";
import { AnalyticsServices } from "Common/Server/Services/Index";
import {
  getRecentShedCount,
  recordShed,
} from "Common/Server/Utils/Telemetry/TelemetryWriterShedMetrics";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import SpanUtil from "Common/Server/Utils/Telemetry/SpanUtil";
import logger from "Common/Server/Utils/Logger";

/*
 * Internal (cluster-key protected) insert endpoint served by the
 * telemetry-writer tier. Worker pods with TELEMETRY_WRITER_URL set deliver
 * every fan-in token group here instead of opening ClickHouse connections,
 * so ClickHouse concurrency is (writerReplicas × per-pod insert cap) — a
 * constant — no matter how far the worker fleet scales out. The response
 * is the acceptance ack: 200 means ClickHouse accepted the rows (durably
 * flushed by default; into its async buffer when
 * TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT or TELEMETRY_WAIT_FOR_ASYNC_INSERT is
 * false on this pod).
 */

const router: ExpressRouter = Express.getRouter();

const inflightGate: InflightGate = new InflightGate(
  readWriterMaxInflightRequestsFromEnv(),
  readWriterMaxInflightBytesFromEnv(),
);

export function getTelemetryWriterInflightGate(): InflightGate {
  return inflightGate;
}

const resolveTarget: TableTargetResolver =
  createTableTargetResolver(AnalyticsServices);

interface AdmissionReleaseHandle {
  markHandlerStarted: () => void;
  releaseFromHandler: () => void;
}

const admissionHandles: WeakMap<ExpressRequest, AdmissionReleaseHandle> =
  new WeakMap();

/*
 * Load-shed BEFORE RequestBodyAfterAuthentication.readJson reads, inflates,
 * or calls JSON.parse on up to 50 MB of rows (#11739). Checking both the
 * request-count cap and the header-estimated in-flight byte budget here lets
 * saturated writer pods return 429 in O(1) with the body unread, preventing
 * event-loop freezes and OOMs during ClickHouse slowdowns + worker retries.
 *
 * Slot + byte release is wired to response lifecycle events (`finish`,
 * `close`, `error`) and `req` `aborted` so malformed JSON (400), oversized
 * bodies (413), corrupt gzip, or premature client disconnects during body
 * streaming never leak admission capacity. Once the async insert handler
 * begins, its `finally` block owns release so an early client disconnect
 * cannot free capacity while parsed rows are still being flushed.
 */
const acquireInflightAdmission: RequestHandler = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
): void => {
  const estimatedBytes: number = estimateWriterRequestBytes(
    {
      "content-length": req.headers["content-length"],
      "content-encoding": req.headers["content-encoding"],
    },
    REPORT_REQUEST_BODY_LIMIT.bytes,
  );

  AppMetrics.registerTelemetryWriterGauges(() => {
    return {
      inflight: inflightGate.inflight,
      inflightBytes: inflightGate.inflightBytes,
    };
  });

  if (!inflightGate.tryAcquire(estimatedBytes)) {
    /*
     * Fire-and-forget: the shed counter feeds the KEDA scaling signal
     * and must never delay (or fail) the 429 itself.
     */
    recordShed().catch(() => {
      // recordShed already swallows; belt and braces.
    });
    res.status(429).json({
      message:
        "Telemetry writer is at its inflight capacity; retry with backoff.",
    });
    return;
  }

  let released: boolean = false;
  let handlerActive: boolean = false;

  const releaseIfOutsideHandler: () => void = (): void => {
    if (!handlerActive) {
      releaseOnce();
    }
  };

  const releaseOnce: () => void = (): void => {
    if (released) {
      return;
    }
    released = true;
    admissionHandles.delete(req);
    res.removeListener("finish", releaseIfOutsideHandler);
    res.removeListener("close", releaseIfOutsideHandler);
    res.removeListener("error", releaseIfOutsideHandler);
    req.removeListener("aborted", releaseIfOutsideHandler);
    inflightGate.release(estimatedBytes);
  };

  res.once("finish", releaseIfOutsideHandler);
  res.once("close", releaseIfOutsideHandler);
  res.once("error", releaseIfOutsideHandler);
  req.once("aborted", releaseIfOutsideHandler);

  admissionHandles.set(req, {
    markHandlerStarted: (): void => {
      handlerActive = true;
    },
    releaseFromHandler: (): void => {
      handlerActive = false;
      releaseOnce();
    },
  });

  next();
};

/*
 * A forwarding pod's rows are up to 30 MB of JSON a request, millions of
 * values (RequestBodyLimit). StartServer leaves the body unread, and it is
 * read and parsed here only once BOTH the cluster key (header) is checked
 * (#10222) AND the pre-parse inflight + byte admission gate admits the
 * request (#11739).
 */
router.post(
  "/telemetry-writer/insert",
  ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
  acquireInflightAdmission,
  RequestBodyAfterAuthentication.readJson(REPORT_REQUEST_BODY_LIMIT),
  async (req: ExpressRequest, res: ExpressResponse): Promise<void> => {
    const startNs: bigint = process.hrtime.bigint();
    const admission: AdmissionReleaseHandle | undefined =
      admissionHandles.get(req);
    admission?.markHandlerStarted();

    const bodyRecord: Record<string, unknown> =
      req.body && typeof req.body === "object"
        ? (req.body as Record<string, unknown>)
        : {};
    const tableName: string =
      typeof bodyRecord["tableName"] === "string"
        ? bodyRecord["tableName"]
        : "unknown";
    const rowCount: number = Array.isArray(bodyRecord["rows"])
      ? bodyRecord["rows"].length
      : 0;
    SpanUtil.addAttributesToCurrentSpan({
      "db.collection.name": tableName,
      "oneuptime.telemetry.writer.rows": rowCount,
    });

    let outcomeLabel: string = "error";

    try {
      const outcome: WriterInsertOutcome = await handleWriterInsert(req.body, {
        resolveTarget: resolveTarget,
        submit: (
          target: FanInInsertTarget,
          rows: Array<JSONObject>,
          options: {
            dedupToken: string;
            clickhouseSettings?: ClickHouseSettings | undefined;
            coalesce?: boolean | undefined;
            due?: boolean | undefined;
          },
        ): Promise<FanInSubmitResult> => {
          return TelemetryFanInWriter.submit(target, rows, options);
        },
        forwardingEnabled: isTelemetryWriterForwardingEnabled(),
      });
      outcomeLabel =
        outcome.statusCode >= 200 && outcome.statusCode < 300
          ? "accepted"
          : outcome.statusCode === 429
            ? "shed"
            : outcome.statusCode >= 400 && outcome.statusCode < 500
              ? "rejected"
              : "error";
      if (!res.headersSent && !res.writableEnded) {
        res.status(outcome.statusCode).json(outcome.body);
      }
    } catch (err) {
      logger.error("TelemetryWriter: unexpected insert handler failure:", {
        tableName,
        rowCount,
      });
      logger.error(err as Error, { tableName, rowCount });
      if (!res.headersSent && !res.writableEnded) {
        res.status(500).json({
          message: err instanceof Error ? err.message : "Internal error",
        });
      }
    } finally {
      try {
        const durationMs: number =
          Number(process.hrtime.bigint() - startNs) / 1e6;
        const attrs: Record<string, string> = {
          "db.collection.name": tableName,
          outcome: outcomeLabel,
        };
        AppMetrics.getTelemetryWriterRequestCounter().add(1, attrs);
        AppMetrics.getTelemetryWriterRequestDuration().record(
          durationMs,
          attrs,
        );
      } catch {
        // Metrics must never disrupt writer release.
      }
      admission?.releaseFromHandler();
    }
  },
);

/*
 * KEDA autoscaling metric for the telemetry-writer tier: 429s shed across
 * the WHOLE tier in roughly the last one-to-two minutes (Redis-backed, so
 * whichever pod KEDA's metrics-api scaler polls reports the fleet-wide
 * number). Unauthenticated by design, mirroring /metrics/queue-size — the
 * chart's KEDA TriggerAuthentication is currently not attached to
 * metrics-api triggers, and the value is a bare count on a ClusterIP-only
 * service.
 */
router.get(
  "/metrics/telemetry-writer-shed-rate",
  async (_req: ExpressRequest, res: ExpressResponse): Promise<void> => {
    const shedCount: number = await getRecentShedCount();
    res.setHeader("Content-Type", "application/json");
    res.status(200).json({ shedCount: shedCount });
  },
);

export default router;
