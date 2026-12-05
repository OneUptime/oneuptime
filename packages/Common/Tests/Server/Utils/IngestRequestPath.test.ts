import { describe, expect, test } from "@jest/globals";
import {
  isCloudStreamPath as cloudStreamPathFromStartServer,
  isVercelLogDrainPath as vercelLogDrainPathFromStartServer,
} from "../../../Server/Utils/StartServer";
import {
  isCloudStreamPath,
  isIngestRequestPath,
  isVercelLogDrainPath,
} from "../../../Server/Utils/IngestRequestPath";
import {
  LOKI_PUSH_PATH,
  PROMETHEUS_REMOTE_WRITE_PATH,
  SPLUNK_HEC_BASE_PATH,
} from "../../../Types/Telemetry/CompatibleIngest";
import { PROBE_COLLECTION_PATHS } from "../../../Server/Utils/RequestBodyLimit";

/*
 * The ingest routes: the telemetry collectors, agents, SDKs, probes and
 * clouds send. One test decides them for two readers - StartServer, whose
 * body parsers leave these bodies unread, and TraceContextPropagation, which
 * traces these requests at the ingest ratio (#12167) - so the two cannot
 * drift apart.
 */
describe("isIngestRequestPath", () => {
  test.each([
    // OTLP, at the root and under /telemetry.
    ["/otlp/v1/traces"],
    ["/otlp/v1/metrics"],
    ["/otlp/v1/logs"],
    ["/telemetry/otlp/v1/traces"],
    ["/telemetry/otlp/v1/logs"],
    // Session replay.
    ["/session-replay/v1/ingest"],
    ["/telemetry/session-replay/v1/ingest"],
    // The Vercel log drain.
    ["/vercel/v1/logs"],
    ["/telemetry/vercel/v1/logs"],
    // The cloud streams.
    ["/aws-firehose/v1/metrics"],
    ["/telemetry/aws-firehose/v1/logs"],
    ["/telemetry/gcp-pubsub/v1/logs"],
    // The compatible endpoints.
    [PROMETHEUS_REMOTE_WRITE_PATH],
    [`/telemetry${LOKI_PUSH_PATH}`],
    [`${SPLUNK_HEC_BASE_PATH}/event`],
    // The routes that read their body after their caller's key.
    ["/fluentd/v1/logs"],
    ["/telemetry/syslog/v1/logs"],
    ["/telemetry/pyroscope/ingest"],
    ["/source-maps/v1/upload"],
    ["/telemetry/opamp/v1"],
    ["/telemetry/security-events/v1/ingest"],
    ["/telemetry-writer/insert"],
    [PROBE_COLLECTION_PATHS[0]!],
    [`/probe-ingest${PROBE_COLLECTION_PATHS[1]!}`],
  ])("%s is an ingest route", (path: string) => {
    expect(isIngestRequestPath(path)).toBe(true);
  });

  test.each([
    // What the Dashboard, the status pages and people call.
    ["/api/monitor/get-list"],
    ["/api/incident"],
    ["/api/file"],
    ["/identity/login"],
    ["/status-page-api/overview/abc"],
    ["/realtime/socket"],
    ["/status/ready"],
    ["/workflow/manual/abc"],
    // The Vercel Marketplace provider API is the API, not the log drain.
    ["/api/marketplace/vercel/v1/installations/abc"],
    // A path that only begins like one.
    ["/otlp/v2/traces"],
    ["/"],
    [""],
  ])("%p is not", (path: string) => {
    expect(isIngestRequestPath(path)).toBe(false);
  });

  test("StartServer still offers the Vercel and cloud stream tests it moved here", () => {
    expect(vercelLogDrainPathFromStartServer).toBe(isVercelLogDrainPath);
    expect(cloudStreamPathFromStartServer).toBe(isCloudStreamPath);
  });
});
