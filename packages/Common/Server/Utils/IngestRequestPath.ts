import {
  CLOUD_STREAM_PATHS,
  CLOUD_STREAM_URL_PREFIX,
} from "../../Types/CloudConnection/CloudStream";
import { isCompatibleIngestPath } from "../../Types/Telemetry/CompatibleIngest";
import { readsBodyAfterAuthentication } from "./RequestBodyLimit";

/*
 * The Vercel log drain (/vercel/v1/logs, also under /telemetry) reads its
 * body raw: the signature it checks is over the bytes Vercel sent, which a
 * body parser would not give back. Matched on the path's end, so the
 * Vercel Marketplace provider API under /api/marketplace/vercel/v1/ is
 * parsed as JSON as usual.
 */
export const isVercelLogDrainPath: (path: string) => boolean = (
  path: string,
): boolean => {
  return (
    path === "/vercel/v1/logs" || path.endsWith("/telemetry/vercel/v1/logs")
  );
};

/*
 * The endpoints a cloud connection streams to - Amazon Data Firehose's
 * (/aws-firehose/v1/metrics and /logs) and Pub/Sub's (/gcp-pubsub/v1/logs),
 * also under /telemetry - read their bodies raw: each answers in its
 * sender's own contract, a body too large too, which a body parser's own
 * refusal would not keep. Matched as the router matches them - in any
 * case, with or without a trailing slash - since a path the router sends
 * there that a body parser read first would reach the endpoint with its
 * body gone.
 */
export const isCloudStreamPath: (path: string) => boolean = (
  path: string,
): boolean => {
  let normalized: string = path.toLowerCase();

  while (normalized.length > 1 && normalized.endsWith("/")) {
    normalized = normalized.slice(0, -1);
  }

  return CLOUD_STREAM_PATHS.some((streamPath: string): boolean => {
    return (
      normalized === streamPath ||
      normalized === `${CLOUD_STREAM_URL_PREFIX}${streamPath}`
    );
  });
};

/*
 * THE INGEST ROUTES: the telemetry that collectors, agents, SDKs, probes and
 * clouds send. Each reads its own body, so StartServer's body parsers leave
 * it unread (StartServer), and they are most of a busy installation's
 * requests, all alike, so OneUptime traces them at their own ratio
 * (TraceContextPropagation, TraceSampling).
 *
 * `includes`, not `startsWith`, for OTLP and session replay. Both of these
 * routers are mounted on several prefixes, so /telemetry/otlp/v1/... and
 * /telemetry/session-replay/v1/... are equally live. A prefix-anchored test
 * would let the prefixed path fall into StartServer's gzip fast-path, which
 * sets req.body to the DECOMPRESSED buffer - that in turn trips the ingest
 * middleware's "already parsed" early-out, so its own, tighter, byte cap
 * would never run at all. (The fast path has its own limits since
 * GHSA-cp58-wc9q-qv53, but they are the generic 50 MiB body-parser numbers,
 * not the 4 MiB these routes are sized for.)
 *
 * The compatible endpoints (Prometheus remote write, Loki, Splunk HEC,
 * Datadog, Sentry - Types/Telemetry/CompatibleIngest) read their own bodies
 * too: snappy protobuf, concatenated JSON objects and newline-delimited
 * envelopes are nothing a body parser can read.
 *
 * So do the routes that check their caller's key before they read the body
 * (RequestBodyLimit, readsBodyAfterAuthentication), which a parser running
 * before routing could not wait for: a probe's collection and a forwarding
 * pod's ClickHouse rows (#10222), the uploads (#10673), and the telemetry
 * that collectors, agents and CI send - Fluent Bit and Fluentd, syslog,
 * Pyroscope's push and the rest (#10702). Each reads it after the key with
 * the App's own parsers (AppBodyParsers).
 */
export const isIngestRequestPath: (path: string) => boolean = (
  path: string,
): boolean => {
  return (
    path.includes("/otlp/v1/") ||
    path.includes("/session-replay/v1/") ||
    isVercelLogDrainPath(path) ||
    isCloudStreamPath(path) ||
    isCompatibleIngestPath(path) ||
    readsBodyAfterAuthentication(path)
  );
};
