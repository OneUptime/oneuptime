import TelemetryIngest, {
  TelemetryIngestRouteOptions,
} from "Common/Server/Middleware/TelemetryIngest";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import CompatibleIngestCredential, {
  CompatibleCredentialScheme,
} from "../Utils/Compatible/CompatibleIngestCredential";
import { ingestMetricsMiddleware } from "../Middleware/IngestRequestMetrics";
import PrometheusRemoteWriteIngestService from "../Services/PrometheusRemoteWriteIngestService";

/*
 * Prometheus remote write: POST /prometheus/api/v1/write (and
 * /telemetry/prometheus/api/v1/write). The body is read raw - snappy
 * protobuf - after the key is checked: StartServer leaves this path to it
 * (isCompatibleIngestPath). Counted in OneUptime's own ingest metrics as
 * metrics, on its own surface (IngestRequestMetrics), before the key check.
 */

const router: ExpressRouter = Express.getRouter();

/*
 * While OneUptime catches up (TelemetryIngestShedding): a write request is
 * refused before its body is read, and answered 503 with a Retry-After as
 * text, which Prometheus sends again - not the guard's 429, which it drops
 * unless queue_config's retry_on_http_429 is set (#12659).
 */
const SHED_AS_BUSY: TelemetryIngestRouteOptions = {
  answerShed: PrometheusRemoteWriteIngestService.answerShed,
};

// PROMETHEUS_REMOTE_WRITE_PATH (Types/Telemetry/CompatibleIngest).
router.post(
  "/prometheus/api/v1/write",
  TelemetryIngestionDisabled.middleware,
  ingestMetricsMiddleware(
    "metrics",
    TelemetryIngestSurface.PrometheusRemoteWrite,
  ),
  CompatibleIngestCredential.middleware([
    CompatibleCredentialScheme.Bearer,
    CompatibleCredentialScheme.Basic,
  ]),
  PrometheusRemoteWriteIngestService.setProductType,
  TelemetryIngest.forSurface(
    TelemetryIngestSurface.PrometheusRemoteWrite,
    undefined,
    SHED_AS_BUSY,
  ),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    return PrometheusRemoteWriteIngestService.ingest(req, res, next);
  },
);

export default router;
