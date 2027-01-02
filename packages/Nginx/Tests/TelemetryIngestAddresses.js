/**
 * The addresses OneUptime hands out for the App's telemetry routes, read
 * against the App's own source, for the ingress tests that check nginx sends
 * every one of them to the App.
 *
 * The Telemetry feature set mounts each router it serves on "/telemetry" and
 * on "/" (TELEMETRY_PREFIXES in App/FeatureSet/Telemetry/Index.ts), so to the
 * App /opamp/v1 and /telemetry/opamp/v1 are the same route. To this ingress
 * they are not. The primary server has a /telemetry location, which always
 * reaches the App. A root path reaches the App only through a location that
 * names it; any other falls to `location /`, which is the marketing site
 * (Home) when BILLING_ENABLED=true, as it is on oneuptime.com. Such a path
 * works on every self-hosted OneUptime and answers 404 on the hosted one.
 * That is how the host collector shipped broken: its installers pointed the
 * supervisor at <OneUptime URL>/opamp/v1, which no location named, so every
 * host installed against oneuptime.com ran and never got its config. The
 * session replay recorder and the Kubernetes cost agent had the same 404
 * before them, and both now call their /telemetry address.
 *
 * So every route those routers register is listed here with each address
 * OneUptime hands out for it - in an installer, an agent, the CLI, the
 * Dashboard or the docs - and where it does, which the tests check is still
 * so. An address clients that are already out there still call is listed
 * with who they are. A route only the cluster itself calls says where.
 * A route the App gains fails the tests until it is listed here.
 */

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const { NGINX_DIRECTORY } = require("./NginxConfigParser");

const REPOSITORY_ROOT = path.resolve(NGINX_DIRECTORY, "..", "..");
const TELEMETRY_FEATURES_SOURCE =
  "rust/crates/ou-app/src/features/core_and_notifications.rs";
const TELEMETRY_INDEX = TELEMETRY_FEATURES_SOURCE;
const RUST_TELEMETRY_ROUTERS = [
  "rust/crates/ou-telemetry/src/otlp_http.rs",
  "rust/crates/ou-ingest/src/compatible/mod.rs",
  "rust/crates/ou-ingest/src/secondary/mod.rs",
  "rust/crates/ou-ingest/src/session_replay/mod.rs",
  "rust/crates/ou-ingest/src/source_maps.rs",
];

const COMPATIBLE_INGEST_DOCS =
  "packages/App/FeatureSet/Docs/Content/en/telemetry/compatible-endpoints.md";

// The logs guide's Fluent Bit and Fluentd files (Send your first logs).
const LOG_SHIPPER_SNIPPETS =
  "packages/App/FeatureSet/Dashboard/src/Components/Telemetry/LogShipperSnippets.ts";

/*
 * The Setup Guide's OpenTelemetry SDK snippets, which give an exporter its
 * signal's URL under <YOUR_ONEUPTIME_URL>, and the guide, which fills that
 * with its OTLP endpoint (issue #7885). Each language's are a file of their
 * own (#7927); Go's names each signal's URL as it is.
 */
const OTEL_SDK_SNIPPETS =
  "packages/App/FeatureSet/Dashboard/src/Components/Telemetry/OtelSdkLanguages/Go.ts";
const TELEMETRY_SETUP_GUIDE =
  "packages/App/FeatureSet/Dashboard/src/Components/Telemetry/Documentation.tsx";

const HOST_COLLECTOR_INSTALL_SH =
  "packages/App/FeatureSet/Docs/Static/scripts/host-collector/install.sh";
const HOST_COLLECTOR_INSTALL_PS1 =
  "packages/App/FeatureSet/Docs/Static/scripts/host-collector/install.ps1";

function readRepositoryFile(relativePath) {
  return fs.readFileSync(path.join(REPOSITORY_ROOT, relativePath), "utf8");
}

/*
 * Each route the routers mounted on TELEMETRY_PREFIXES register, as METHOD
 * and path, with the addresses clients reach it at.
 *
 *   address     - what a client asks for, under the OneUptime URL. A ":name"
 *                 segment is a value the client fills in.
 *   handedOutBy - where OneUptime hands that address out: each file
 *                 (from the repository root) must still contain the text.
 *   calledBy    - instead of handedOutBy, for an address OneUptime no longer
 *                 hands out but that clients already installed still call.
 *   inCluster   - instead of addresses, for a route only the cluster itself
 *                 calls, never through the public ingress.
 */
const TELEMETRY_INGEST_ADDRESSES = [
  // OTLP over HTTP. Collectors and SDKs add /v1/<signal> to <URL>/otlp.
  ...["traces", "metrics", "logs"].map((signal) => {
    return {
      method: "POST",
      route: `/otlp/v1/${signal}`,
      addresses: [
        {
          address: `/otlp/v1/${signal}`,
          handedOutBy: [
            {
              file: "packages/App/FeatureSet/Docs/Content/en/telemetry/open-telemetry.md",
              contains: `https://oneuptime.com/otlp/v1/${signal}`,
            },
            // A host's collector: its exporter sends to the URL plus this path.
            {
              file: "packages/Common/Types/HostCollector/HostCollector.ts",
              contains: 'HOST_COLLECTOR_OTLP_PATH: string = "/otlp"',
            },
            {
              file: "packages/Common/Types/HostCollector/HostCollector.ts",
              contains:
                "HOST_COLLECTOR_EXPORTER_ENDPOINT: string = `${HOST_COLLECTOR_URL_REFERENCE}${HOST_COLLECTOR_OTLP_PATH}`",
            },
            // An SDK exporter given its signal's URL in code.
            {
              file: OTEL_SDK_SNIPPETS,
              contains: `"<YOUR_ONEUPTIME_URL>/v1/${signal}"`,
            },
            // The guide's OTLP endpoint, which <YOUR_ONEUPTIME_URL> is.
            {
              file: TELEMETRY_SETUP_GUIDE,
              contains: "`${httpProtocol}://${HOST}/otlp`",
            },
            // Fluent Bit's opentelemetry output, as its Logs_uri.
            ...(signal === "logs"
              ? [
                  {
                    file: LOG_SHIPPER_SNIPPETS,
                    contains: 'FLUENT_BIT_LOGS_URI: string = "/otlp/v1/logs"',
                  },
                ]
              : []),
          ],
        },
      ],
    };
  }),
  {
    method: "POST",
    route: "/otlp/v1/profiles",
    addresses: [
      {
        address: "/otlp/v1/profiles",
        handedOutBy: [
          {
            file: "HelmChart/Public/kubernetes-agent/templates/configmap-profiling.yaml",
            contains:
              'profiles_endpoint: "{{ .Values.oneuptime.url }}/otlp/v1/profiles"',
          },
        ],
      },
    ],
  },
  {
    method: "GET",
    route: "/otlp/v1/validate",
    addresses: [
      {
        address: "/otlp/v1/validate",
        handedOutBy: [
          {
            file: "HelmChart/Public/kubernetes-agent/templates/NOTES.txt",
            contains: "{{ .Values.oneuptime.url }}/otlp/v1/validate",
          },
        ],
      },
    ],
  },

  // What each workload costs, from the Kubernetes agent's cost poller.
  {
    method: "POST",
    route: "/kubernetes-cost/ingest",
    addresses: [
      {
        address: "/telemetry/kubernetes-cost/ingest",
        handedOutBy: [
          {
            file: "rust/crates/ou-agent/src/k8s_cost.rs",
            contains: '"{}/telemetry/kubernetes-cost/ingest"',
          },
        ],
      },
      {
        address: "/kubernetes-cost/ingest",
        calledBy:
          "cost pollers released before the agent posted under /telemetry",
      },
    ],
  },

  // KEDA reads the queue's backlog from each pod, by its Service name.
  {
    method: "GET",
    route: "/metrics/queue-size",
    inCluster: {
      file: "HelmChart/Public/oneuptime/charts/oneuptime-partials/templates/_helpers.tpl",
      contains:
        'url: http://{{ printf "%s-%s" $.Release.Name $.ServiceName }}:{{ .port }}{{ if .urlPath }}{{ .urlPath }}{{ else }}/metrics/queue-size{{ end }}',
    },
  },

  // Logs from syslog relays and Fluentd.
  {
    method: "POST",
    route: "/syslog/v1/logs",
    addresses: [
      {
        address: "/syslog/v1/logs",
        handedOutBy: [
          {
            file: "packages/App/FeatureSet/Docs/Content/en/telemetry/syslog.md",
            contains: "POST https://oneuptime.com/syslog/v1/logs",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/fluentd/v1/logs",
    addresses: [
      {
        // nginx rewrites it to the route.
        address: "/fluentd/logs",
        handedOutBy: [
          {
            file: "packages/App/FeatureSet/Docs/Content/en/telemetry/fluentd.md",
            contains: "endpoint https://oneuptime.com/fluentd/logs",
          },
          {
            file: LOG_SHIPPER_SNIPPETS,
            contains: 'FLUENTD_LOGS_PATH: string = "/fluentd/logs"',
          },
        ],
      },
    ],
  },

  /*
   * The compatible endpoints (#6797): the agents and SDKs a team already
   * runs - Prometheus, Loki's clients, Splunk HEC clients, the Datadog
   * Agent, Sentry SDKs - sent to the addresses the endpoints' docs page
   * (and the Setup Guide, from the same constants) hands out, under
   * /telemetry. Splunk's Docker logging driver and Fluent Bit post to HEC's
   * own paths at the root, which the primary server sends to the App
   * through a /services/collector location; the Datadog Agent posts logs to
   * /api/v2/logs on the host logs_dd_url names, which /api sends to the App.
   */
  {
    method: "POST",
    route: "/prometheus/api/v1/write",
    addresses: [
      {
        address: "/telemetry/prometheus/api/v1/write",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains:
              "url: https://oneuptime.com/telemetry/prometheus/api/v1/write",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/loki/api/v1/push",
    addresses: [
      {
        address: "/telemetry/loki/api/v1/push",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "url: https://oneuptime.com/telemetry/loki/api/v1/push",
          },
        ],
      },
    ],
  },
  {
    method: "GET",
    route: "/ready",
    addresses: [
      {
        // Beside the address it pushes to, where Vector looks whether Loki is
        // there. Served under /telemetry alone.
        address: "/telemetry/ready",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "Logs from Promtail, Grafana Alloy, Fluent Bit or Vector",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/services/collector",
    addresses: [
      {
        address: "/telemetry/services/collector",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "`https://oneuptime.com/telemetry/services/collector`",
          },
        ],
      },
      {
        address: "/services/collector",
        calledBy:
          "HEC clients given the host alone, which post to the collector's own path",
      },
    ],
  },
  {
    method: "POST",
    route: "/services/collector/event",
    addresses: [
      {
        address: "/telemetry/services/collector/event",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains:
              "curl https://oneuptime.com/telemetry/services/collector/event",
          },
        ],
      },
      {
        address: "/services/collector/event",
        calledBy:
          "Fluent Bit's splunk output, which posts here on the host it is given",
      },
    ],
  },
  {
    method: "POST",
    route: "/services/collector/event/1.0",
    addresses: [
      {
        address: "/services/collector/event/1.0",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "--log-opt splunk-url=https://oneuptime.com",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/services/collector/raw",
    addresses: [
      {
        address: "/services/collector/raw",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "`/services/collector/raw`",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/services/collector/raw/1.0",
    addresses: [
      {
        // Clients that write the version add it to the path the page names.
        address: "/services/collector/raw/1.0",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "`/services/collector/raw`",
          },
        ],
      },
    ],
  },
  {
    method: "GET",
    route: "/services/collector/health",
    addresses: [
      {
        address: "/services/collector/health",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "`GET /services/collector/health`",
          },
        ],
      },
    ],
  },
  {
    method: "GET",
    route: "/services/collector/health/1.0",
    addresses: [
      {
        // Where Vector looks whether the collector is there.
        address: "/services/collector/health/1.0",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "`GET /services/collector/health`",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/datadog/api/v2/logs",
    addresses: [
      {
        address: "/telemetry/datadog/api/v2/logs",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "dd_url: https://oneuptime.com/telemetry/datadog",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/datadog/api/v1/series",
    addresses: [
      {
        address: "/telemetry/datadog/api/v1/series",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "dd_url: https://oneuptime.com/telemetry/datadog",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/datadog/api/v2/series",
    addresses: [
      {
        address: "/telemetry/datadog/api/v2/series",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "dd_url: https://oneuptime.com/telemetry/datadog",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/datadog/api/beta/sketches",
    addresses: [
      {
        address: "/telemetry/datadog/api/beta/sketches",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "dd_url: https://oneuptime.com/telemetry/datadog",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/datadog/api/v1/check_run",
    addresses: [
      {
        address: "/telemetry/datadog/api/v1/check_run",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "dd_url: https://oneuptime.com/telemetry/datadog",
          },
        ],
      },
    ],
  },
  {
    method: "GET",
    route: "/datadog/api/v1/validate",
    addresses: [
      {
        address: "/telemetry/datadog/api/v1/validate",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "dd_url: https://oneuptime.com/telemetry/datadog",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/datadog/intake",
    addresses: [
      {
        address: "/telemetry/datadog/intake",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "dd_url: https://oneuptime.com/telemetry/datadog",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/datadog/api/v1/metadata",
    addresses: [
      {
        address: "/telemetry/datadog/api/v1/metadata",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "dd_url: https://oneuptime.com/telemetry/datadog",
          },
        ],
      },
    ],
  },

  // The Agent's APM traces and stats, which it posts under its apm_dd_url.
  ...["/datadog/api/v0.2/traces", "/datadog/api/v0.2/stats"].map((route) => {
    return {
      method: "POST",
      route,
      addresses: [
        {
          address: `/telemetry${route}`,
          handedOutBy: [
            {
              file: COMPATIBLE_INGEST_DOCS,
              contains: "apm_dd_url: https://oneuptime.com/telemetry/datadog",
            },
          ],
        },
      ],
    };
  }),

  /*
   * A tracing library's own trace endpoints, for dd-trace-go sending with
   * no Agent in between: it PUTs or POSTs them under its DD_TRACE_AGENT_URL.
   */
  ...["/datadog/v0.3/traces", "/datadog/v0.4/traces", "/datadog/v0.5/traces"]
    .flatMap((route) => {
      return ["PUT", "POST"].map((method) => {
        return { method, route };
      });
    })
    .map(({ method, route }) => {
      return {
        method,
        route,
        addresses: [
          {
            address: `/telemetry${route}`,
            handedOutBy: [
              {
                file: COMPATIBLE_INGEST_DOCS,
                contains:
                  "DD_TRACE_AGENT_URL=https://oneuptime:YOUR_TELEMETRY_KEY@oneuptime.com/telemetry/datadog",
              },
            ],
          },
        ],
      };
    }),
  {
    method: "POST",
    route: "/api/v2/logs",
    addresses: [
      {
        address: "/api/v2/logs",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "logs_dd_url: oneuptime.com:443",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/sentry/api/:sentryProjectId/envelope",
    addresses: [
      {
        address: "/telemetry/sentry/api/:sentryProjectId/envelope",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "@oneuptime.com/telemetry/sentry/1",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/sentry/api/:sentryProjectId/store",
    addresses: [
      {
        address: "/telemetry/sentry/api/:sentryProjectId/store",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "@oneuptime.com/telemetry/sentry/1",
          },
        ],
      },
    ],
  },
  /*
   * Sentry's SDKs build these two from the DSN with a slash at the end
   * (`<dsn path>/api/<project>/envelope/`), so the routers register both
   * spellings and clients reach the slashed one at the same address.
   */
  {
    method: "POST",
    route: "/sentry/api/:sentryProjectId/envelope/",
    addresses: [
      {
        address: "/telemetry/sentry/api/:sentryProjectId/envelope/",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "@oneuptime.com/telemetry/sentry/1",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/sentry/api/:sentryProjectId/store/",
    addresses: [
      {
        address: "/telemetry/sentry/api/:sentryProjectId/store/",
        handedOutBy: [
          {
            file: COMPATIBLE_INGEST_DOCS,
            contains: "@oneuptime.com/telemetry/sentry/1",
          },
        ],
      },
    ],
  },

  // Vercel's log drain, set up by the Vercel Marketplace integration.
  {
    method: "POST",
    route: "/vercel/v1/logs",
    addresses: [
      {
        address: "/telemetry/vercel/v1/logs",
        handedOutBy: [
          {
            file: "packages/App/FeatureSet/Docs/Content/en/integrations/vercel.md",
            contains: "https://YOUR-ONEUPTIME-HOST/telemetry/vercel/v1/logs",
          },
        ],
      },
    ],
  },

  // What a cloud connection streams: Amazon Data Firehose and Pub/Sub push.
  ...[
    "/aws-firehose/v1/metrics",
    "/aws-firehose/v1/logs",
    "/gcp-pubsub/v1/logs",
  ].map((route) => {
    return {
      method: "POST",
      route,
      addresses: [
        {
          address: `/telemetry${route}`,
          handedOutBy: [
            {
              file: "packages/Common/Types/CloudConnection/CloudStream.ts",
              contains: 'CLOUD_STREAM_URL_PREFIX: string = "/telemetry"',
            },
          ],
        },
      ],
    };
  }),

  // Security events, from the setup guide's forwarders and webhooks.
  {
    method: "POST",
    route: "/security-events/v1/ingest",
    addresses: [
      {
        address: "/security-events/v1/ingest",
        handedOutBy: [
          {
            file: "packages/App/FeatureSet/Dashboard/src/Components/SecurityEvents/SecurityEventsSetupGuide.tsx",
            contains: "`${httpProtocol}://${HOST}/security-events/v1/ingest`",
          },
        ],
      },
    ],
  },

  // Deploys and other changes, from the CLI.
  {
    method: "POST",
    route: "/change-events/v1/ingest",
    addresses: [
      {
        address: "/telemetry/change-events/v1/ingest",
        handedOutBy: [
          {
            file: "rust/crates/ou-cli/src/commands/integrations.rs",
            contains: '"/telemetry/change-events/v1/ingest"',
          },
        ],
      },
    ],
  },

  // Data pipelines: OpenLineage events, dbt artifacts, sync webhooks.
  {
    method: "POST",
    route: "/openlineage/api/v1/lineage",
    addresses: [
      {
        // OpenLineage clients add their endpoint, api/v1/lineage, to the URL.
        address: "/telemetry/openlineage/api/v1/lineage",
        handedOutBy: [
          {
            file: "packages/App/FeatureSet/Dashboard/src/Pages/DataObservability/Documentation.tsx",
            contains:
              "- **URL:** \\`https://oneuptime.com/telemetry/openlineage\\`",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/dbt/v1/artifacts",
    addresses: [
      {
        address: "/telemetry/dbt/v1/artifacts",
        handedOutBy: [
          {
            file: "rust/crates/ou-cli/src/commands/integrations.rs",
            contains: '"/telemetry/dbt/v1/artifacts"',
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/fivetran/v1/webhook/:ingestionKeyId",
    addresses: [
      {
        address: "/telemetry/fivetran/v1/webhook/:ingestionKeyId",
        handedOutBy: [
          {
            file: "packages/App/FeatureSet/Dashboard/src/Components/DataObservability/ConnectSyncToolModal.tsx",
            contains: "`${baseUrl}/telemetry/fivetran/v1/webhook/${keyId}`",
          },
        ],
      },
    ],
  },
  {
    method: "POST",
    route: "/airbyte/v1/webhook/:ingestionKey",
    addresses: [
      {
        address: "/telemetry/airbyte/v1/webhook/:ingestionKey",
        handedOutBy: [
          {
            file: "packages/App/FeatureSet/Dashboard/src/Components/DataObservability/ConnectSyncToolModal.tsx",
            contains: "`${baseUrl}/telemetry/airbyte/v1/webhook/${keyValue}`",
          },
        ],
      },
    ],
  },

  // Profiles: Pyroscope's SDKs add /ingest, Grafana Alloy its push path.
  ...["/pyroscope/ingest", "/pyroscope/push.v1.PusherService/Push"].map(
    (route) => {
      return {
        method: "POST",
        route,
        addresses: [
          {
            address: route,
            handedOutBy: [
              {
                file: "packages/App/FeatureSet/Docs/Content/en/telemetry/profiles.md",
                contains: 'url = "https://oneuptime.com/pyroscope"',
              },
            ],
          },
        ],
      };
    },
  ),

  // Source maps, uploaded from CI.
  {
    method: "POST",
    route: "/source-maps/v1/upload",
    addresses: [
      {
        address: "/source-maps/v1/upload",
        handedOutBy: [
          {
            file: "packages/App/FeatureSet/Docs/Content/en/telemetry/source-maps.md",
            contains:
              'curl --fail --retry 5 -X POST "https://oneuptime.com/source-maps/v1/upload"',
          },
        ],
      },
    ],
  },

  // An iOS app's dSYMs, uploaded from CI by the CLI or curl (#9922).
  {
    method: "POST",
    route: "/dsyms/v1/upload",
    addresses: [
      {
        address: "/dsyms/v1/upload",
        handedOutBy: [
          {
            file: "packages/App/FeatureSet/Docs/Content/en/rum/mobile-setup.md",
            contains:
              'curl --fail --retry 5 -X POST "https://oneuptime.com/dsyms/v1/upload"',
          },
          {
            file: "rust/crates/ou-cli/src/commands/integrations.rs",
            contains: '"/dsyms/v1/upload"',
          },
        ],
      },
    ],
  },

  /*
   * The host collector: the supervisor the installers set up asks here for
   * its host's config, every 30 seconds.
   */
  {
    method: "POST",
    route: "/opamp/v1",
    addresses: [
      {
        address: "/telemetry/opamp/v1",
        handedOutBy: [
          {
            file: HOST_COLLECTOR_INSTALL_SH,
            contains: 'OPAMP_PATH="/telemetry/opamp/v1"',
          },
          {
            file: HOST_COLLECTOR_INSTALL_PS1,
            contains: '$OpAmpPath = "/telemetry/opamp/v1"',
          },
          {
            file: "packages/Common/Types/HostCollector/HostCollector.ts",
            contains:
              "HOST_COLLECTOR_OPAMP_PATH: string = `/telemetry${HOST_COLLECTOR_OPAMP_ROUTE}`",
          },
        ],
      },
      {
        address: "/opamp/v1",
        calledBy:
          "every host installed before the installers pointed the supervisor at /telemetry/opamp/v1",
      },
    ],
  },

  /*
   * The OneUptime Android agent asks for the log sessions open for its
   * device here, every minute (#9806). It posts beside its OTLP, under
   * /telemetry: the address its OneUptime URL (`<URL>/otlp`) is read into,
   * which every agent has called since log sessions shipped.
   */
  {
    method: "POST",
    route: "/android-agent/v1/log-sessions",
    addresses: [
      {
        address: "/telemetry/android-agent/v1/log-sessions",
        handedOutBy: [
          {
            file: "agents/AndroidAgent/app/src/main/java/com/oneuptime/androidagent/logsession/LogSessionClient.kt",
            contains:
              'const val PATH: String = "/telemetry/android-agent/v1/log-sessions"',
          },
          {
            file: "agents/AndroidAgent/README.md",
            contains: "POST `/telemetry/android-agent/v1/log-sessions`",
          },
        ],
      },
    ],
  },

  // Session replay and product analytics, from the browser and mobile recorders.
  ...[
    ["POST", "/session-replay/v1/chunk", "CHUNK_PATH"],
    ["GET", "/session-replay/v1/config", "CONFIG_PATH"],
  ].map(([method, route, constant]) => {
    return {
      method,
      route,
      addresses: [
        {
          address: `/telemetry${route}`,
          handedOutBy: [
            {
              file: "packages/App/FeatureSet/BrowserRecorder/src/Config.ts",
              contains: `${constant}: string = "/telemetry${route}"`,
            },
            {
              file: "packages/App/FeatureSet/MobileRecorder/src/Contract.ts",
              contains: `${constant}: string = "/telemetry${route}"`,
            },
          ],
        },
        {
          address: route,
          calledBy: "recorders built before their paths carried /telemetry",
        },
      ],
    };
  }),
  {
    method: "POST",
    route: "/session-replay/v1/events",
    addresses: [
      {
        address: "/telemetry/session-replay/v1/events",
        handedOutBy: [
          {
            file: "packages/Common/Types/Rum/ProductAnalyticsEvents.ts",
            contains:
              "PRODUCT_ANALYTICS_EVENTS_PATH: string = `/telemetry${PRODUCT_ANALYTICS_EVENTS_ROUTE}`",
          },
        ],
      },
    ],
  },
  {
    method: "GET",
    route: "/session-replay/v1/validate",
    addresses: [
      {
        address: "/session-replay/v1/validate",
        handedOutBy: [
          {
            file: "packages/App/FeatureSet/Docs/Content/en/rum/session-replay-troubleshooting.md",
            contains: "confirm it with `GET /session-replay/v1/validate`",
          },
        ],
      },
    ],
  },
  {
    method: "GET",
    route: "/session-replay/v1/recorder.js",
    addresses: [
      {
        address: "/telemetry/session-replay/v1/recorder.js",
        handedOutBy: [
          {
            file: "packages/App/FeatureSet/Docs/Content/en/telemetry/session-replay.md",
            contains:
              'src="https://oneuptime.com/telemetry/session-replay/v1/recorder.js"',
          },
        ],
      },
    ],
  },
  {
    method: "GET",
    route: "/session-replay/latest/recorder.:hash.js",
    addresses: [
      {
        address: "/telemetry/session-replay/latest/recorder.:hash.js",
        handedOutBy: [
          {
            file: "packages/App/FeatureSet/BrowserRecorder/src/Config.ts",
            contains: "latest/recorder.${artifactHash}.js",
          },
        ],
      },
    ],
  },
  {
    method: "GET",
    route: "/session-replay/latest/recorder.js",
    addresses: [
      {
        address: "/telemetry/session-replay/latest/recorder.js",
        handedOutBy: [
          {
            file: "packages/App/FeatureSet/BrowserRecorder/README.md",
            contains: "`/telemetry/session-replay/latest/recorder.js`",
          },
        ],
      },
    ],
  },
];

/*
 * Internal-only telemetry routes mounted solely for cluster-internal callers
 * (telemetry-writer fanout, shed rate, MQTT WebSocket), never on the public
 * HTTP telemetry ingest surface.
 */
const NON_PUBLIC_RUST_TELEMETRY_ROUTES = new Set([
  "POST /telemetry-writer/insert",
  "POST /telemetry-writer/handoff",
  "GET /metrics/telemetry-writer-shed-rate",
  "GET /mqtt",
]);

function stripRustTests(source) {
  // Only cut at an inline `#[cfg(test)] mod <name> {` block, not a top-of-file
  // `#[cfg(test)] mod tests;` external module declaration.
  const match = /#\[cfg\(test\)\]\s*(?:pub\s+)?mod\s+\w+\s*\{/.exec(source);
  return match ? source.slice(0, match.index) : source;
}

/** Reads a Rust module's production source (if `.../mod.rs`, includes sibling `.rs` files). */
function readRustModuleProdSource(file) {
  const absPath = path.join(REPOSITORY_ROOT, file);
  if (!file.endsWith("/mod.rs")) {
    return stripRustTests(fs.readFileSync(absPath, "utf8"));
  }
  const dir = path.dirname(absPath);
  const files = fs
    .readdirSync(dir)
    .filter((name) => {
      return name.endsWith(".rs") && name !== "tests.rs";
    })
    .sort();
  return files
    .map((name) => {
      return stripRustTests(fs.readFileSync(path.join(dir, name), "utf8"));
    })
    .join("\n");
}

/** Every Axum route a Rust telemetry router file registers, as { method, route, file }. */
function readRouterRoutes(file) {
  const prodSource = readRustModuleProdSource(file);
  const routes = [];

  const routePattern =
    /\.route\(\s*"([^"]+)",\s*([\s\S]*?)\)\s*(?=\n\s*\.(?:route|with_state|layer|nest|merge)|;)/g;

  for (const match of prodSource.matchAll(routePattern)) {
    const rawPath = match[1];
    const handlerExpr = match[2];
    const methods = Array.from(
      handlerExpr.matchAll(/\b(get|post|put|patch|delete)\s*\(/g),
      (m) => {
        return m[1].toUpperCase();
      },
    );

    assert.ok(
      methods.length > 0,
      `${file}: cannot read HTTP methods for route ${rawPath} from ${JSON.stringify(handlerExpr)}`,
    );

    // Axum uses `{param}` syntax; normalize to `:param` for address matching.
    const normalizedPath = rawPath.replace(/\{([A-Za-z0-9_]+)\}/g, ":$1");

    // session_replay.rs serves both latest/recorder.js and latest/recorder.:hash.js
    // through one `{filename}` parameter validated inside session_replay_latest_asset.
    const expandedPaths =
      normalizedPath === "/session-replay/latest/:filename"
        ? (() => {
            assert.ok(
              prodSource.includes('if filename == "recorder.js"') &&
                prodSource.includes("requested_recorder_hash(&filename)"),
              `${file}: session_replay_latest_asset no longer serves recorder.js and recorder.:hash.js`,
            );
            return [
              "/session-replay/latest/recorder.:hash.js",
              "/session-replay/latest/recorder.js",
            ];
          })()
        : [normalizedPath];

    for (const method of methods) {
      for (const route of expandedPaths) {
        if (NON_PUBLIC_RUST_TELEMETRY_ROUTES.has(`${method} ${route}`)) {
          continue;
        }
        routes.push({ method, route, file });
      }
    }
  }

  return routes;
}

/**
 * The mount prefixes the Rust telemetry routers declare (`/telemetry` and `/`),
 * and every route registered across the five Rust telemetry routers mounted in
 * `rust/crates/ou-app/src/features/core_and_notifications.rs`.
 */
function readTelemetryRoutes() {
  const features = readRepositoryFile(TELEMETRY_FEATURES_SOURCE);

  for (const symbol of [
    "ingest::compatible_router",
    "ingest::session_replay_router",
    "ingest::otlp_router",
    "ingest::secondary_router",
    "ingest::source_maps_router",
  ]) {
    assert.ok(
      features.includes(symbol),
      `${TELEMETRY_FEATURES_SOURCE} no longer mounts ${symbol}`,
    );
  }

  for (const routerFile of RUST_TELEMETRY_ROUTERS) {
    const src = readRepositoryFile(routerFile);
    assert.ok(
      /\.nest\(\s*"\/telemetry",/.test(src),
      `${routerFile} no longer nests its routes under /telemetry`,
    );
    assert.ok(
      /\.merge\((?:prefixed|sub\.clone\(\))\)/.test(src),
      `${routerFile} no longer mounts its routes at /`,
    );
  }

  const routes = RUST_TELEMETRY_ROUTERS.flatMap(readRouterRoutes);

  return { mountPrefixes: ["/telemetry", "/"], routes };
}

/** An address with a value in place of each ":name" segment. */
function exampleOf(address) {
  return address.replace(/:[A-Za-z]+/g, "a1b2c3d4-0000-4000-8000-00000000f00d");
}

/** Every address clients reach the routes at, one row each. */
function listPublicAddresses() {
  return TELEMETRY_INGEST_ADDRESSES.flatMap((entry) => {
    return (entry.addresses || []).map((address) => {
      return {
        method: entry.method,
        route: entry.route,
        ...address,
      };
    });
  });
}

module.exports = {
  HOST_COLLECTOR_INSTALL_PS1,
  HOST_COLLECTOR_INSTALL_SH,
  REPOSITORY_ROOT,
  TELEMETRY_INDEX,
  TELEMETRY_INGEST_ADDRESSES,
  exampleOf,
  listPublicAddresses,
  readRepositoryFile,
  readRouterRoutes,
  readTelemetryRoutes,
};
