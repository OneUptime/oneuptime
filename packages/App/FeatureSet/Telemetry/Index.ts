import OTelIngestAPI from "./API/OTelIngest";
import KubernetesCostIngestAPI from "./API/KubernetesCostIngest";
import MetricsAPI from "./API/Metrics";
import SyslogAPI from "./API/Syslog";
import FluentAPI from "./API/Fluent";
import VercelLogDrainAPI from "./API/VercelLogDrain";
import AwsFirehoseAPI from "./API/AwsFirehose";
import GcpPubSubAPI from "./API/GcpPubSub";
import SecurityEventsIngestAPI from "./API/SecurityEventsIngest";
import ChangeEventsIngestAPI from "./API/ChangeEventsIngest";
import OpenLineageIngestAPI from "./API/OpenLineageIngest";
import DbtArtifactsIngestAPI from "./API/DbtArtifactsIngest";
import SyncWebhooksIngestAPI from "./API/SyncWebhooksIngest";
import PyroscopeAPI from "./API/Pyroscope";
import SourceMapIngestAPI from "./API/SourceMapIngest";
import DsymIngestAPI from "./API/DsymIngest";
import SessionReplayIngestAPI from "./API/SessionReplayIngest";
import ProductAnalyticsEventIngestAPI from "./API/ProductAnalyticsEventIngest";
import TelemetryWriterAPI from "./API/TelemetryWriter";
// Compatible endpoints: other tools' protocols, turned into OTLP.
import PrometheusRemoteWriteAPI from "./API/PrometheusRemoteWrite";
import LokiAPI from "./API/Loki";
import SplunkHecAPI from "./API/SplunkHec";
import DatadogAPI from "./API/Datadog";
import SentryAPI from "./API/Sentry";
// OpAMP: the hosts OneUptime installs and configures (HostCollectorAgent)
import HostCollectorOpAmpAPI from "./API/HostCollectorOpAmp";
import AndroidAgentLogSessionsAPI from "./API/AndroidAgentLogSessions";
// ProbeIngest routes
import ProbeIngestRegisterAPI from "./API/ProbeIngest/Register";
import ProbeIngestMonitorAPI from "./API/ProbeIngest/Monitor";
import ProbeIngestDiscoveryScanAPI from "./API/ProbeIngest/DiscoveryScan";
import ProbeIngestNetworkDevicePollAPI from "./API/ProbeIngest/NetworkDevicePoll";
import ProbeIngestNetworkDeviceDiagnosticAPI from "./API/ProbeIngest/NetworkDeviceDiagnostic";
import ProbeIngestPacketCaptureAPI from "./API/ProbeIngest/PacketCapture";
import ProbeIngestSnmpTrapReceiverAPI from "./API/ProbeIngest/SnmpTrapReceiver";
import ProbeIngestAPI from "./API/ProbeIngest/Probe";
import ProbeIngestSyslogAPI from "./API/ProbeIngest/Syslog";
import ProbeIngestNetworkFlowAPI from "./API/ProbeIngest/NetworkFlow";
import ProbeIngestVMwareCollectionAPI from "./API/ProbeIngest/VMwareCollection";
import ProbeIngestXcpNgCollectionAPI from "./API/ProbeIngest/XcpNgCollection";
import ProbeIngestStorageArrayCollectionAPI from "./API/ProbeIngest/StorageArrayCollection";
import ProbeIngestOpenStackCollectionAPI from "./API/ProbeIngest/OpenStackCollection";
import ProbeIngestOpenStackChecksAPI from "./API/ProbeIngest/OpenStackChecks";
import ProbeIngestDataSecurityAPI from "./API/ProbeIngest/DataSecurity";
import ProbeIngestDataObservabilityAPI from "./API/ProbeIngest/DataObservability";
import IncomingEmailAPI from "./API/ProbeIngest/IncomingEmail";
// ServerMonitorIngest routes
import ServerMonitorAPI from "./API/ServerMonitorIngest/ServerMonitor";
// IncomingRequestIngest routes
import IncomingRequestAPI from "./API/IncomingRequestIngest/IncomingRequest";

import "./Jobs/TelemetryIngest/ProcessTelemetry";
import {
  MONITOR_INGEST_CONCURRENCY,
  SESSION_REPLAY_WORKER_CONCURRENCY,
  TELEMETRY_CONCURRENCY,
  TELEMETRY_MONITOR_EVALUATION_CONCURRENCY,
} from "./Config";
import { startGrpcServer } from "./GrpcServer";
import { startMqttServer } from "./MqttServer";
import TelemetryListeners from "./Utils/TelemetryListeners";
import { ReceivesIngressTraffic } from "Common/Server/EnvironmentConfig";

import FeatureSet from "Common/Server/Types/FeatureSet";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import TelemetryFanInWriter from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import {
  createTelemetryWriterTransport,
  getTelemetryWriterUrl,
  isTelemetryWriterForwardingEnabled,
} from "Common/Server/Utils/Telemetry/TelemetryWriterClient";

const app: ExpressApplication = Express.getExpressApp();

/*
 * Install the remote insert transport at MODULE SCOPE, not in init():
 * ProcessTelemetry registers its BullMQ consumer at module load, so jobs can
 * start processing (and inserting) before the feature-set init() runs. The
 * synchronous module graph finishes evaluating before the event loop can
 * deliver any job, so installing here guarantees no insert ever bypasses the
 * writer tier on a forwarding pod.
 */
if (isTelemetryWriterForwardingEnabled()) {
  TelemetryFanInWriter.setInsertTransport(createTelemetryWriterTransport());
}

const TELEMETRY_PREFIXES: Array<string> = ["/telemetry", "/"];
const PROBE_INGEST_PREFIXES: Array<string> = [
  "/probe-ingest",
  "/ingestor",
  "/",
];
const SERVER_MONITOR_PREFIXES: Array<string> = ["/server-monitor-ingest", "/"];
const INCOMING_REQUEST_PREFIXES: Array<string> = [
  "/incoming-request-ingest",
  "/",
];

const TelemetryFeatureSet: FeatureSet = {
  init: async (): Promise<void> => {
    try {
      /*
       * Mount telemetry routes only during feature-set init so they sit behind
       * the shared middleware stack from StartServer (body parsers, headers, etc.).
       */
      app.use(TELEMETRY_PREFIXES, OTelIngestAPI);
      app.use(TELEMETRY_PREFIXES, KubernetesCostIngestAPI);
      app.use(TELEMETRY_PREFIXES, MetricsAPI);
      app.use(TELEMETRY_PREFIXES, SyslogAPI);
      app.use(TELEMETRY_PREFIXES, FluentAPI);
      app.use(TELEMETRY_PREFIXES, VercelLogDrainAPI);
      /*
       * Amazon Data Firehose: an AWS connection's metric streams and
       * CloudWatch Logs subscriptions (/aws-firehose/v1/metrics, /logs).
       */
      app.use(TELEMETRY_PREFIXES, AwsFirehoseAPI);
      /*
       * Pub/Sub: a Google Cloud connection's log sinks, pushed by their
       * topic's push subscription (/gcp-pubsub/v1/logs).
       */
      app.use(TELEMETRY_PREFIXES, GcpPubSubAPI);
      app.use(TELEMETRY_PREFIXES, SecurityEventsIngestAPI);
      app.use(TELEMETRY_PREFIXES, ChangeEventsIngestAPI);
      app.use(TELEMETRY_PREFIXES, OpenLineageIngestAPI);
      app.use(TELEMETRY_PREFIXES, DbtArtifactsIngestAPI);
      app.use(TELEMETRY_PREFIXES, SyncWebhooksIngestAPI);
      app.use(TELEMETRY_PREFIXES, PyroscopeAPI);
      app.use(TELEMETRY_PREFIXES, SourceMapIngestAPI);
      // An iOS app's dSYMs (/dsyms/v1/upload, #9922).
      app.use(TELEMETRY_PREFIXES, DsymIngestAPI);
      /*
       * The compatible endpoints (Common/Types/Telemetry/CompatibleIngest):
       * the agents and SDKs a team already runs - Prometheus, Loki's
       * clients, Splunk forwarders, the Datadog Agent, Sentry SDKs - send
       * here unchanged, and what they send is stored as OTLP. Datadog's logs
       * route at the root (/api/v2/logs) only answers a request with a
       * DD-API-KEY header and steps aside for anything else.
       */
      app.use(TELEMETRY_PREFIXES, PrometheusRemoteWriteAPI);
      app.use(TELEMETRY_PREFIXES, LokiAPI);
      app.use(TELEMETRY_PREFIXES, SplunkHecAPI);
      app.use(TELEMETRY_PREFIXES, DatadogAPI);
      app.use(TELEMETRY_PREFIXES, SentryAPI);
      /*
       * The supervisor on every host OneUptime manages polls here for the
       * config the host runs: at /telemetry/opamp/v1, where the installers
       * point it (every OneUptime ingress sends /telemetry to the App), and
       * at /opamp/v1 from the hosts installed before they did, which the
       * ingress has a location of its own for (Nginx/default.conf.template).
       */
      app.use(TELEMETRY_PREFIXES, HostCollectorOpAmpAPI);
      /*
       * The OneUptime Android agent asks for the log sessions open for its
       * device here, every minute, beside OTLP (#9806):
       * /telemetry/android-agent/v1/log-sessions.
       */
      app.use(TELEMETRY_PREFIXES, AndroidAgentLogSessionsAPI);
      /*
       * Session replay ingest. Mounted on both prefixes like the rest, which
       * is why StartServer's body-parser bypass predicates must match with
       * `.includes("/session-replay/v1/")` rather than `.startsWith` — the
       * /telemetry-prefixed path would otherwise be swallowed by the global
       * gzip fast-path, which has no size limit and would defeat this
       * router's byte cap.
       */
      app.use(TELEMETRY_PREFIXES, SessionReplayIngestAPI);
      /*
       * Product analytics events from the same recorders (issue #6444):
       * /session-replay/v1/events, under the same body-parser bypass.
       */
      app.use(TELEMETRY_PREFIXES, ProductAnalyticsEventIngestAPI);

      /*
       * Internal cluster-key-protected insert endpoint for the
       * telemetry-writer tier (absolute path — reached service-to-service,
       * never via the public ingress). Mounted on every pod; pods that
       * forward (TELEMETRY_WRITER_URL set) refuse to serve it.
       */
      app.use("/", TelemetryWriterAPI);

      // Transport itself is installed at module scope above (boot-race note there).
      if (isTelemetryWriterForwardingEnabled()) {
        logger.info(
          `Telemetry ingest - forwarding ClickHouse inserts to telemetry-writer tier at ${getTelemetryWriterUrl()}`,
          { service: "telemetry" },
        );
      }

      /*
       * ProbeIngest routes under ["/probe-ingest", "/ingestor", "/"]
       * "/ingestor" is used for backward compatibility because probes are already deployed with this path in client environments.
       */
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestRegisterAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestMonitorAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestDiscoveryScanAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestNetworkDevicePollAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestNetworkDeviceDiagnosticAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestPacketCaptureAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestSnmpTrapReceiverAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestSyslogAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestNetworkFlowAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestVMwareCollectionAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestXcpNgCollectionAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestStorageArrayCollectionAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestOpenStackCollectionAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestOpenStackChecksAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestDataSecurityAPI);
      app.use(PROBE_INGEST_PREFIXES, ProbeIngestDataObservabilityAPI);
      app.use(["/probe-ingest", "/"], IncomingEmailAPI);

      // ServerMonitorIngest routes under ["/server-monitor-ingest", "/"]
      app.use(SERVER_MONITOR_PREFIXES, ServerMonitorAPI);

      // IncomingRequestIngest routes under ["/incoming-request-ingest", "/"]
      app.use(INCOMING_REQUEST_PREFIXES, IncomingRequestAPI);

      logger.info(
        `Telemetry ingest - Queue concurrencies: Telemetry=${TELEMETRY_CONCURRENCY}, MonitorIngest=${MONITOR_INGEST_CONCURRENCY}, TelemetryMonitorEvaluation=${TELEMETRY_MONITOR_EVALUATION_CONCURRENCY}, SessionReplay=${SESSION_REPLAY_WORKER_CONCURRENCY}`,
        { service: "telemetry" },
      );

      if (TelemetryIngestionDisabled.isDisabled()) {
        logger.warn(
          "DISABLE_TELEMETRY_INGESTION=true — telemetry ingestion endpoints will accept requests but drop all data.",
          { service: "telemetry" },
        );
      }

      /*
       * OTLP over gRPC on port 4317, and MQTT on 1883 and over WebSocket at
       * /mqtt: only where traffic from outside arrives. The telemetry writer
       * and worker pods set RECEIVES_INGRESS_TRAFFIC=false, and nothing
       * connects to them on these ports (TelemetryListeners).
       */
      await TelemetryListeners.start({
        receivesIngressTraffic: ReceivesIngressTraffic,
        startGrpcServer: startGrpcServer,
        startMqttServer: startMqttServer,
      });
    } catch (err) {
      logger.error("Telemetry FeatureSet Init Failed:", {
        service: "telemetry",
      });
      logger.error(err, { service: "telemetry" });
      throw err;
    }
  },
};

export default TelemetryFeatureSet;
