import { SettingNoLongerReadDefinition } from "../../../packages/Common/Types/Configuration/Setting";

// Why each setting of the second Valkey, the one for the queues, does nothing.
const QUEUES_ARE_IN_POSTGRES: string =
  "OneUptime keeps its queues in PostgreSQL, so it connects to no Valkey for them.";

// Why each of OneUptime's services' Node.js heaps does nothing.
const SERVICES_RUN_NO_NODE: string =
  "OneUptime's services run no Node.js any more, so there is no heap to size.";

/*
 * SETTINGS ONEUPTIME READ ONCE AND NOTHING READS NOW (#14400).
 *
 * The Node.js server read about 970 settings; the Rust server that took
 * its place in 18.8.0 reads the ones that still set something. Each one
 * here sets nothing any more, so it is in no template, compose file or
 * chart value, and:
 *
 *   - the server names it at start when it is set (from
 *     rust/crates/ou-config/src/settings_not_read.txt);
 *   - npm start, npm run doctor and oneuptime doctor name it when
 *     config.env sets it to a value of the install's own, and npm run
 *     update names each line config.env still has of it
 *     (SettingRegistry.json's notRead);
 *   - the Helm chart names an extraEnv entry that sets it, and a value of
 *     the chart's that set it (files/settings-not-read.txt);
 *   - the docs' settings reference lists it, with why.
 *
 * `npm run generate-settings` fails when the code reads one of these
 * again (Scripts/Settings/Config/ReadByCode.ts): it is then a setting of
 * the list's again, in its group's file.
 */
export const SETTINGS_NO_LONGER_READ: ReadonlyArray<SettingNoLongerReadDefinition> =
  [
    {
      name: "FLUENT_LOGS_CONCURRENCY",
      why: "Nothing in OneUptime read it.",
      lastShippedIn: "18.4.0",
    },
    {
      name: "INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR",
      why: "OneUptime evaluates each request an Incoming Request monitor receives as a job of its own, so no requests wait per monitor to be bounded (#14207).",
      lastShippedIn: "18.7.0",
      helm: ["incomingRequests.maxPendingRequestsPerMonitor"],
    },
    {
      name: "INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR",
      why: "OneUptime evaluates each request an Incoming Request monitor receives as a job of its own, so no requests wait per monitor to be bounded (#14207).",
      lastShippedIn: "18.7.0",
      helm: ["incomingRequests.maxPendingMegabytesPerMonitor"],
    },
    {
      name: "INCOMING_REQUEST_MAX_REQUESTS_PER_JOB",
      why: "OneUptime evaluates each request an Incoming Request monitor receives as a job of its own, so there is no job of many requests to bound (#14207).",
      lastShippedIn: "18.7.0",
      helm: ["incomingRequests.maxRequestsPerJob"],
    },
    {
      name: "AIRTABLE_API_KEY",
      why: "Nothing in OneUptime uses Airtable.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "AIRTABLE_BASE_ID",
      why: "Nothing in OneUptime uses Airtable.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT",
      why: "OneUptime keeps no recordings of AI investigations, so there is nothing to sample.",
      lastShippedIn: "18.7.0",
      shipped: ["0"],
    },
    {
      name: "AUDIT_LOG_WRITE_IN_QUEUE",
      why: "OneUptime writes each audit log entry to ClickHouse as the change is made, and queues it only when ClickHouse refuses it, so there is nothing to switch.",
      lastShippedIn: "18.7.0",
      shipped: ["true"],
    },
    {
      name: "AVERAGE_SECURITY_EVENT_ROW_SIZE_IN_BYTES",
      why: "OneUptime meters security event usage from ClickHouse's own size of each event, so there is no average to set.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "AVERAGE_SESSION_REPLAY_SESSION_SIZE_IN_BYTES",
      why: "OneUptime meters session replay usage from each recording's size, so there is no average to set.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "BILLING_METERED_REPORT_CONCURRENCY",
      why: "OneUptime reports each project's usage to Stripe one at a time, and does not report several at once yet (#14693).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "BILLING_STRIPE_MIN_INTERVAL_MS",
      why: "OneUptime does not pace its calls to Stripe yet (#14693).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS",
      why: "OneUptime does not hear cache-generation announcements yet, so it reads the generations again each second (#14065).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "CALL_PROVIDER",
      why: "OneUptime takes the call provider from GLOBAL_CALL_PROVIDER, or else from the Call and SMS settings in the Admin Dashboard.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "CLICKHOUSE_COMPRESSION_RESPONSE",
      why: "OneUptime does not ask ClickHouse to compress its answers, so there is nothing to turn off.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "CLICKHOUSE_INSERT_JSON_COMPACT",
      why: "OneUptime sends rows to ClickHouse as JSONEachRow, the format this setting switched back to, so there is nothing to switch.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE",
      why: "OneUptime does not limit Prometheus- and Loki-compatible queries per project yet (#14690).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "DATABASE_QUERY_TIMEOUT_MS",
      why: "OneUptime does not cut off a long query on its side yet: a query runs until it ends or PostgreSQL's own time limits end it (#14725).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "DATABASE_QUEUE_JOB_CONNECTION_TIMEOUT_MS",
      why: "A job waits for a PostgreSQL connection as long as a request does: DATABASE_CONNECTION_TIMEOUT_MS sets both.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "DISABLE_TELEMETRY_FOR_TEST_SERVER",
      why: "The test server sends no telemetry of its own, so there is nothing to turn off.",
      lastShippedIn: "18.7.0",
      helm: ["testServer.disableTelemetryCollection"],
      shipped: ["true", "false"],
    },
    {
      name: "ENABLE_PROFILING_FOR_TEST_SERVER",
      why: "The test server has no profiler, so there is nothing to turn on.",
      lastShippedIn: "18.7.0",
      helm: ["testServer.enableProfiling"],
      shipped: ["false"],
    },
    {
      name: "ERROR_STACK_TRACE_LIMIT",
      why: "OneUptime's server is written in Rust, and the scripts it runs report errors without a stack trace, so there is no stack trace depth to set.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "EXIT_ON_UNCAUGHT_EXCEPTION",
      why: "OneUptime's server is written in Rust, not run by Node.js: it stops on a panic, the only error its code does not handle, and Docker or Kubernetes starts it again.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "EXIT_ON_UNHANDLED_REJECTION",
      why: "OneUptime's server is written in Rust, not run by Node.js, so it has no unhandled promise rejections to exit on.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "INBOUND_EMAIL_PROVIDER",
      why: "SendGrid is the only inbound email provider OneUptime supports, so there is nothing to choose.",
      lastShippedIn: "18.7.0",
      helm: ["inboundEmail.provider"],
      shipped: ["SendGrid"],
    },
    {
      name: "INCOMING_REQUEST_INGEST_COALESCE_ENABLED",
      why: "OneUptime queues each request an Incoming Request monitor receives as a job of its own, and does not coalesce a monitor's requests yet (#14207).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "MESSAGE_QUEUE_AUTO_CREATE_BUDGET",
      why: "OneUptime does not create message queues from the spans it receives yet (#14440).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "MESSAGE_QUEUE_MIN_SPANS",
      why: "OneUptime does not create message queues from the spans it receives yet (#14440).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_SECONDS",
      why: "OneUptime does not space out the writes of an unchanged probe result yet (#14693).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "MONITOR_SWEEP_INLINE_ONLY",
      why: "OneUptime checks the monitors a sweep finds inside the sweep job itself, so there is no fan-out to turn off.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "MQTT_BATCH_MAX_PENDING_MIB",
      why: "OneUptime hands each MQTT publish to its telemetry writer as it arrives, so no publishes wait in a batch (#14688).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "MQTT_BATCH_MAX_WAIT_MS",
      why: "OneUptime hands each MQTT publish to its telemetry writer as it arrives, so no publishes wait in a batch (#14688).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "NOTIFICATION_GLOBAL_CONFIG_CACHE_TTL_MS",
      why: "OneUptime reads the server's notification settings for each message it sends, and its email event webhook secrets once at start, so there is no cache to size.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "OPENTELEMETRY_TRACE_PROPAGATION_HOSTS",
      why: "OneUptime's server sends no traces of its own, so there are no trace headers to propagate.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "PROBE_INGEST_SLOW_REQUEST_THRESHOLD_IN_MS",
      why: "OneUptime does not time the requests probes send yet, so it logs no slow ones (#14693).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "PUBLIC_MESSAGE_RATE_LIMIT_ENTERPRISE_LICENSE_PAGE_LINKS_PER_CONTACT",
      why: "OneUptime limits the requests to the license page per license key and per IP address, and does not count the links it emails yet (#14689).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "PUBLIC_MESSAGE_RATE_LIMIT_ENTERPRISE_LICENSE_PAGE_LINKS_PER_IP",
      why: "OneUptime limits the requests to the license page per license key and per IP address, and does not count the links it emails yet (#14689).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "PUBLIC_MESSAGE_RATE_LIMIT_FORM_FOLLOW_UP_INVITES_PER_CONTACT",
      why: "OneUptime lets at most 20 people follow a form request, and does not count the invites a follow-up emails to one address or from one IP address yet (#14689).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "PUBLIC_MESSAGE_RATE_LIMIT_FORM_FOLLOW_UP_INVITES_PER_IP",
      why: "OneUptime lets at most 20 people follow a form request, and does not count the invites a follow-up emails to one address or from one IP address yet (#14689).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "PUBLIC_MESSAGE_RATE_LIMIT_INVITATIONS_PER_CONTACT",
      why: "OneUptime does not limit the invitation emails one address receives yet (#14689).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "PUBLIC_MESSAGE_RATE_LIMIT_INVITATIONS_PER_CONTACT_IN_PROJECT",
      why: "OneUptime does not limit the invitation emails one address receives yet (#14689).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "PUBLIC_MESSAGE_RATE_LIMIT_TEXT_MESSAGES_PER_IP",
      why: "OneUptime limits the text messages status page sign-ups and management links send with the limits of the sign-ups and management links, and has no separate limit for text messages yet (#14689).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "PUBSUB_BATCH_MAX_PENDING_MIB",
      why: "OneUptime writes each Pub/Sub push to its telemetry writer as it arrives, and answers 503 when the writer is full, so no pushes wait in a batch.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "RECORDING_RULE_CONCURRENCY",
      why: "OneUptime computes recording rules one at a time, and does not compute several at once yet (#14693).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "RECORD_CREATED_FOLLOW_UP_IN_QUEUE",
      why: "OneUptime always queues a new record's follow-up steps in PostgreSQL, so there is nothing to switch.",
      lastShippedIn: "18.7.0",
      shipped: ["true"],
    },
    {
      name: "SESSION_REPLAY_INLINE_STAGING_MAX_BYTES",
      why: "OneUptime stores each session replay chunk while it answers the request, so no replay body is staged.",
      lastShippedIn: "18.7.0",
      helm: ["sessionReplay.inlineStagingMaxBytes"],
      shipped: ["65536"],
    },
    {
      name: "SESSION_REPLAY_WORKER_CONCURRENCY",
      why: "OneUptime stores each session replay chunk while it answers the request, and its replay worker only drains the chunks a Node.js release left queued, so there is no replay worker to size.",
      lastShippedIn: "18.7.0",
      helm: ["sessionReplay.workerConcurrency"],
      shipped: ["20"],
    },
    {
      name: "SLO_EVALUATION_CONCURRENCY",
      why: "OneUptime evaluates SLOs one at a time, and does not evaluate several at once yet (#14693).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "SMTP_MAX_TRANSPORTER_POOLS",
      why: "OneUptime opens an SMTP session for each email and keeps none open between them, so there are no connection pools to cap.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_RUNS_PER_JOB",
      why: "OneUptime runs one run of each subscriber notification job at a time, so there are no overlapping runs to bound.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT",
      why: "OneUptime sends a run's notifications one at a time, each to SUBSCRIBER_NOTIFICATION_SEND_CONCURRENCY subscribers at once, and does not give each project a share yet (#14693).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_BODY_STORE_COMPRESS",
      why: "OneUptime decodes telemetry while it answers the request, so no request body is staged in Valkey.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_BODY_TTL_SECONDS",
      why: "OneUptime decodes telemetry while it answers the request, so no request body is staged in Valkey.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_COMPATIBLE_INGEST_THREADS",
      why: "OneUptime translates requests to its compatible endpoints on all of its runtime's threads, so there is no pool of threads to size.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_DECODE_MAX_INFLIGHT_BYTES",
      why: "OneUptime does not bound the bytes of telemetry it decodes at once yet (#14693).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_ERROR_CLASS_ENABLED",
      why: "OneUptime logs its own errors without the Node server's classes of fault, so there is nothing to switch off.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_EXCEPTION_FLUSH_BATCH_SIZE",
      why: "OneUptime writes all the rows of a request to its telemetry WAL at once, so there is no batch size per signal: TELEMETRY_FANIN_MAX_BATCH_BYTES caps each insert into ClickHouse.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_EXCEPTION_UPSERT_FLUSH_MS",
      why: "OneUptime writes each batch's exception counts to PostgreSQL as it goes, so there is no buffer to flush.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_EXCEPTION_UPSERT_MAX_PENDING",
      why: "OneUptime writes each batch's exception counts to PostgreSQL as it goes, so there is no buffer to flush.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_FANIN_HOLD_MAX_MS",
      why: "OneUptime keeps on disk each insert ClickHouse could not take and retries it until ClickHouse takes it, setting aside only rows ClickHouse rejects as malformed, so there is no time limit to hold it for.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_FANIN_HOLD_RETRY_MAX_DELAY_MS",
      why: "OneUptime has no separate held phase: TELEMETRY_FANIN_RETRY_MAX_DELAY_MS paces every retry.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY",
      why: "OneUptime inserts each session replay chunk as it arrives, so replay rows are never batched.",
      lastShippedIn: "18.7.0",
      helm: [
        "app.telemetryFanInMaxBatchRowsSessionReplay",
        "worker.telemetryFanInMaxBatchRowsSessionReplay",
        "telemetryWriter.telemetryFanInMaxBatchRowsSessionReplay",
      ],
      shipped: ["2000"],
    },
    {
      name: "TELEMETRY_FANIN_MAX_PENDING_ROWS",
      why: "OneUptime bounds the telemetry it holds by bytes, which TELEMETRY_FANIN_MAX_PENDING_BYTES sets, not by rows.",
      lastShippedIn: "18.7.0",
      helm: [
        "app.telemetryFanInMaxPendingRows",
        "worker.telemetryFanInMaxPendingRows",
        "telemetryWriter.telemetryFanInMaxPendingRows",
      ],
      shipped: ["200000"],
    },
    {
      name: "TELEMETRY_FANIN_RETRY_MAX_ATTEMPTS",
      why: "OneUptime keeps on disk each insert ClickHouse could not take and retries it until ClickHouse takes it, setting aside only rows ClickHouse rejects as malformed, so there is no limit of attempts.",
      lastShippedIn: "18.7.0",
      helm: [
        "app.telemetryFanInRetryMaxAttempts",
        "worker.telemetryFanInRetryMaxAttempts",
        "telemetryWriter.telemetryFanInRetryMaxAttempts",
      ],
      shipped: ["6"],
    },
    {
      name: "TELEMETRY_LOG_FLUSH_BATCH_SIZE",
      why: "OneUptime writes all the rows of a request to its telemetry WAL at once, so there is no batch size per signal: TELEMETRY_FANIN_MAX_BATCH_BYTES caps each insert into ClickHouse.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_METRIC_FLUSH_BATCH_SIZE",
      why: "OneUptime writes all the rows of a request to its telemetry WAL at once, so there is no batch size per signal: TELEMETRY_FANIN_MAX_BATCH_BYTES caps each insert into ClickHouse.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_PROFILE_FLUSH_BATCH_SIZE",
      why: "OneUptime writes all the rows of a request to its telemetry WAL at once, so there is no batch size per signal: TELEMETRY_FANIN_MAX_BATCH_BYTES caps each insert into ClickHouse.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_PROFILE_SAMPLE_FLUSH_BATCH_SIZE",
      why: "OneUptime writes all the rows of a request to its telemetry WAL at once, so there is no batch size per signal: TELEMETRY_FANIN_MAX_BATCH_BYTES caps each insert into ClickHouse.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_TRACE_FLUSH_BATCH_SIZE",
      why: "OneUptime writes all the rows of a request to its telemetry WAL at once, so there is no batch size per signal: TELEMETRY_FANIN_MAX_BATCH_BYTES caps each insert into ClickHouse.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_USAGE_SKIP_BYTESIZE_SCAN",
      why: "OneUptime always meters each day's usage from ClickHouse's own size of each row (byteSize), and has no switch to estimate it from row counts instead.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "TELEMETRY_USAGE_TRACKER_FLUSH_MS",
      why: "OneUptime does not count usage as telemetry arrives yet, so there is nothing to flush (#14517).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "WORKFLOW_QUOTA_CACHE_TTL_SECONDS",
      why: "OneUptime counts a project's workflow runs in PostgreSQL for each run, and keeps no cached count yet (#14693).",
      lastShippedIn: "18.7.0",
    },
    {
      name: "AVERAGE_EXCEPTION_ROW_SIZE_IN_BYTES",
      why: "OneUptime meters exception usage from ClickHouse's own size of each exception, so there is no average to set.",
      lastShippedIn: "18.7.0",
      helm: ["billing.telemetry.averageExceptionRowSizeInBytes"],
      shipped: ["1024"],
    },
    {
      name: "AVERAGE_LOG_ROW_SIZE_IN_BYTES",
      why: "OneUptime meters log usage from ClickHouse's own size of each log, so there is no average to set.",
      lastShippedIn: "18.7.0",
      helm: ["billing.telemetry.averageLogRowSizeInBytes"],
      shipped: ["1024"],
    },
    {
      name: "AVERAGE_PROFILE_ROW_SIZE_IN_BYTES",
      why: "OneUptime meters profile usage from ClickHouse's own size of each profile and of its samples, so there is no average to set.",
      lastShippedIn: "18.7.0",
      helm: ["billing.telemetry.averageProfileRowSizeInBytes"],
      shipped: ["1024"],
    },
    {
      name: "AVERAGE_METRIC_ROW_SIZE_IN_BYTES",
      why: "OneUptime meters metric usage from ClickHouse's own size of each data point, so there is no average to set.",
      lastShippedIn: "18.7.0",
      helm: ["billing.telemetry.averageMetricRowSizeInBytes"],
      shipped: ["1024"],
    },
    {
      name: "AVERAGE_PROFILE_SAMPLE_ROW_SIZE_IN_BYTES",
      why: "OneUptime meters profile usage from ClickHouse's own size of each profile and of its samples, so there is no average to set.",
      lastShippedIn: "18.7.0",
      helm: ["billing.telemetry.averageProfileSampleRowSizeInBytes"],
      shipped: ["512"],
    },
    {
      name: "AVERAGE_SPAN_ROW_SIZE_IN_BYTES",
      why: "OneUptime meters span usage from ClickHouse's own size of each span, so there is no average to set.",
      lastShippedIn: "18.7.0",
      helm: ["billing.telemetry.averageSpanRowSizeInBytes"],
      shipped: ["1024"],
    },
    {
      name: "NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT",
      why: "OneUptime does not post new projects to this Slack webhook yet (#14691).",
      lastShippedIn: "18.7.0",
      helm: ["notifications.webhooks.slack.onCreateProject"],
    },
    {
      name: "NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER",
      why: "OneUptime does not post new users to this Slack webhook yet (#14691).",
      lastShippedIn: "18.7.0",
      helm: ["notifications.webhooks.slack.onCreateUser"],
    },
    {
      name: "NOTIFICATION_SLACK_WEBHOOK_ON_DELETED_PROJECT",
      why: "OneUptime does not post deleted projects to this Slack webhook yet (#14691).",
      lastShippedIn: "18.7.0",
      helm: ["notifications.webhooks.slack.onDeleteProject"],
    },
    {
      name: "NOTIFICATION_SLACK_WEBHOOK_ON_AI_FEEDBACK",
      why: "OneUptime does not post feedback on its AI answers to this Slack webhook yet (#14691).",
      lastShippedIn: "18.7.0",
      helm: ["notifications.webhooks.slack.onAiFeedback"],
    },
    {
      name: "OPEN_SOURCE_DEPLOYMENT_WEBHOOK_URL",
      why: "OneUptime records the deployment reports self-hosted installations send, and does not forward them to this address yet (#14695).",
      lastShippedIn: "18.7.0",
      helm: ["openSourceDeployment.webhookUrl"],
    },
    {
      name: "GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_API_SECRET",
      why: "OneUptime does not send billing conversions to Google Analytics yet (#14695).",
      lastShippedIn: "18.7.0",
      helm: [
        "analytics.googleAnalytics.measurementProtocolApiSecret",
        "analytics.googleAnalytics.existingSecret.name",
      ],
    },
    {
      name: "WATCHED_TABLES_INCLUDED_PER_PROJECT",
      why: "OneUptime does not price or limit watched tables yet (#14516).",
      lastShippedIn: "18.7.0",
      helm: ["billing.watchedTables.includedPerProject"],
      shipped: ["100"],
    },
    {
      name: "WATCHED_TABLE_PRICE_IN_USD",
      why: "OneUptime does not price or limit watched tables yet (#14516).",
      lastShippedIn: "18.7.0",
      helm: ["billing.watchedTables.pricePerTableInUSD"],
      shipped: ["1"],
    },
    {
      name: "WATCHED_TABLE_VOLUME_PRICE_IN_USD",
      why: "OneUptime does not price or limit watched tables yet (#14516).",
      lastShippedIn: "18.7.0",
      helm: ["billing.watchedTables.volumePricePerTableInUSD"],
      shipped: ["0.25"],
    },
    {
      name: "WATCHED_TABLE_VOLUME_THRESHOLD",
      why: "OneUptime does not price or limit watched tables yet (#14516).",
      lastShippedIn: "18.7.0",
      helm: ["billing.watchedTables.volumeThreshold"],
      shipped: ["1000"],
    },
    {
      name: "REDIS_IP_FAMILY",
      why: "OneUptime connects to each address Valkey's host name resolves to, IPv4 and IPv6, in turn, so there is no address family to choose.",
      lastShippedIn: "18.7.0",
    },
    {
      name: "VALKEY_IP_FAMILY",
      why: "OneUptime connects to each address Valkey's host name resolves to, IPv4 and IPv6, in turn, so there is no address family to choose.",
      lastShippedIn: "18.7.0",
      helm: ["externalValkey.ipFamily", "valkey.ipFamily"],
    },
    {
      name: "GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_DISK_BYTES",
      why: "Docker Compose's probe-2 has no browser runner, so it runs no browsers to cap.",
      lastShippedIn: "18.7.0",
      shipped: ["268435456"],
    },
    {
      name: "GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
      why: "Docker Compose's probe-2 has no browser runner, so it runs no browsers to cap.",
      lastShippedIn: "18.7.0",
      shipped: ["1610612736"],
    },
    {
      name: "VALKEY_QUEUE_HOST",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
      helm: [
        "valkey.queue.enabled",
        "valkey.queue.master.persistence.size",
        "externalValkey.queue.host",
      ],
      shipped: ["8Gi"],
    },
    {
      name: "VALKEY_QUEUE_PORT",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
      helm: ["externalValkey.queue.port"],
    },
    {
      name: "VALKEY_QUEUE_USERNAME",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
      helm: ["externalValkey.queue.username"],
    },
    {
      name: "VALKEY_QUEUE_PASSWORD",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
      helm: [
        "valkey.queue.auth.password",
        "valkey.queue.auth.existingSecret.name",
        "externalValkey.queue.password",
        "externalValkey.queue.existingSecret.name",
      ],
    },
    {
      name: "VALKEY_QUEUE_PASSWORD_FILE",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
    },
    {
      name: "VALKEY_QUEUE_DB",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
      helm: ["externalValkey.queue.database"],
    },
    {
      name: "VALKEY_QUEUE_SENTINELS",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
      helm: [
        "externalValkey.queue.sentinel.enabled",
        "externalValkey.queue.sentinel.nodes",
      ],
      shipped: ["false", "[]"],
    },
    {
      name: "VALKEY_QUEUE_SENTINEL_NAME",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
      helm: ["externalValkey.queue.sentinel.masterName"],
    },
    {
      name: "VALKEY_QUEUE_SENTINEL_USERNAME",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
    },
    {
      name: "VALKEY_QUEUE_SENTINEL_PASSWORD",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
      helm: [
        "externalValkey.queue.sentinel.password",
        "externalValkey.queue.sentinel.existingSecret.name",
      ],
    },
    {
      name: "VALKEY_QUEUE_SENTINEL_PASSWORD_FILE",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
    },
    {
      name: "REDIS_QUEUE_HOST",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
    },
    {
      name: "REDIS_QUEUE_PORT",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
    },
    {
      name: "REDIS_QUEUE_USERNAME",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
    },
    {
      name: "REDIS_QUEUE_PASSWORD",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
    },
    {
      name: "REDIS_QUEUE_DB",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
    },
    {
      name: "REDIS_QUEUE_SENTINELS",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
    },
    {
      name: "REDIS_QUEUE_SENTINEL_NAME",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
    },
    {
      name: "REDIS_QUEUE_SENTINEL_USERNAME",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
    },
    {
      name: "REDIS_QUEUE_SENTINEL_PASSWORD",
      why: QUEUES_ARE_IN_POSTGRES,
      lastShippedIn: "18.7.0",
    },
    {
      name: "APP_NODE_MAX_HEAP_MB",
      why: SERVICES_RUN_NO_NODE,
      lastShippedIn: "18.7.0",
      helm: ["app.nodeMaxHeapMb", "ingest.nodeMaxHeapMb", "home.nodeMaxHeapMb"],
    },
    {
      name: "WORKER_NODE_MAX_HEAP_MB",
      why: SERVICES_RUN_NO_NODE,
      lastShippedIn: "18.7.0",
      helm: ["worker.nodeMaxHeapMb"],
    },
    {
      name: "CRITICAL_WORKER_NODE_MAX_HEAP_MB",
      why: SERVICES_RUN_NO_NODE,
      lastShippedIn: "18.7.0",
      helm: ["criticalWorker.nodeMaxHeapMb"],
    },
    {
      name: "TELEMETRY_WRITER_NODE_MAX_HEAP_MB",
      why: SERVICES_RUN_NO_NODE,
      lastShippedIn: "18.7.0",
      helm: ["telemetryWriter.nodeMaxHeapMb"],
    },
    {
      name: "GLOBAL_PROBE_1_NODE_MAX_HEAP_MB",
      why: SERVICES_RUN_NO_NODE,
      lastShippedIn: "18.7.0",
      helm: ["probes.*.nodeMaxHeapMb"],
    },
    {
      name: "GLOBAL_PROBE_2_NODE_MAX_HEAP_MB",
      why: SERVICES_RUN_NO_NODE,
      lastShippedIn: "18.7.0",
    },
    {
      name: "GLOBAL_RUNNER_NODE_MAX_HEAP_MB",
      why: SERVICES_RUN_NO_NODE,
      lastShippedIn: "18.7.0",
      helm: ["globalRunner.nodeMaxHeapMb"],
    },
    {
      name: "INGRESS_NODE_MAX_HEAP_MB",
      why: SERVICES_RUN_NO_NODE,
      lastShippedIn: "18.7.0",
      helm: ["nginx.nodeMaxHeapMb"],
    },
  ];
