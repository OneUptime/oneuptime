import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingOwner,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const PerformanceSettings: SettingGroupDefinition = {
  id: "performance",
  title: "Performance and ingest",
  template: SettingTemplatePart.Advanced,
  settings: [
    {
      name: "TELEMETRY_CONCURRENCY",
      type: SettingType.Integer,
      defaultValue: "100",
      min: 1,
      helm: ["app.telemetryConcurrency", "worker.telemetryConcurrency"],
      template: {
        value: "100",
        comment: [
          "Concurrency settings",
          "Max number of telemetry jobs processed concurrently by OpenTelemetry Ingest worker",
        ],
      },
    },
    {
      name: "INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR",
      type: SettingType.Integer,
      helm: "incomingRequests.maxPendingRequestsPerMonitor",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Incoming Request monitors whose criteria group by a payload field evaluate",
          "every request they receive, in order: each waits in Valkey until its turn.",
          "How many requests one monitor keeps waiting (10 to 100000, default 1000),",
          "how many megabytes of them (1 to 512, default 16) - past either, the oldest",
          "waiting are skipped, and the monitor's next evaluation says how many and",
          "which limit skipped them - and how many one job evaluates before the",
          "monitor's job is queued again behind the others (1 to 1000, default 100).",
          "Raise the first two for senders that burst harder; lower the second for a",
          "small Valkey. Empty uses the default; a value that is not a whole number in",
          "its range is not used: the default is, and the app logs a warning.",
        ],
      },
    },
    {
      name: "INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR",
      type: SettingType.Integer,
      helm: "incomingRequests.maxPendingMegabytesPerMonitor",
      template: {
        value: "",
      },
    },
    {
      name: "INCOMING_REQUEST_MAX_REQUESTS_PER_JOB",
      type: SettingType.Integer,
      helm: "incomingRequests.maxRequestsPerJob",
      template: {
        value: "",
      },
    },
    {
      name: "NETWORK_DEVICE_POLL_FETCH_LIMIT",
      type: SettingType.Integer,
      helm: "app.networkDevicePollFetchLimit",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "The most NetworkDevices one probe is handed per fetch. Empty uses the server",
          "default (250). A probe of this release asks for as many as it has room to",
          "poll and asks again while devices are due, so for it this only bounds one",
          "request. A probe of an earlier release fetches once a minute, so for it this",
          "is the ceiling on how fast its fleet can be polled: 250 devices a minute. A",
          '"claimed a full batch" warning in the app log names such a probe: update it.',
        ],
      },
    },
    {
      name: "TELEMETRY_FANIN_MAX_BATCH_ROWS",
      type: SettingType.Integer,
      defaultValue: "100000",
      min: 1,
      helm: [
        "app.telemetryFanInMaxBatchRows",
        "worker.telemetryFanInMaxBatchRows",
        "telemetryWriter.telemetryFanInMaxBatchRows",
      ],
      template: {
        value: "100000",
        isNewBlock: true,
        comment: [
          "Fan-in telemetry writer (per container). Batches all telemetry ClickHouse",
          "inserts into a handful of large INSERTs so ingestion can scale without",
          "exploding ClickHouse insert concurrency. Defaults shown below match the code.",
          "Rows buffered per table before a flush is forced.",
        ],
      },
    },
    {
      name: "TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY",
      type: SettingType.Integer,
      defaultValue: "2000",
      min: 1,
      helm: [
        "app.telemetryFanInMaxBatchRowsSessionReplay",
        "worker.telemetryFanInMaxBatchRowsSessionReplay",
        "telemetryWriter.telemetryFanInMaxBatchRowsSessionReplay",
      ],
      template: {
        value: "2000",
        comment: [
          "Per-table override for session replay chunks. The batcher counts rows, not",
          "bytes, and a replay row carries the whole decompressed rrweb payload in one",
          "column, so the global 100000 above would attempt a multi-hundred-MB insert.",
        ],
      },
    },
    {
      name: "TELEMETRY_FANIN_MAX_WAIT_MS",
      type: SettingType.Duration,
      defaultValue: "5000",
      min: 1,
      helm: [
        "app.telemetryFanInMaxWaitMs",
        "worker.telemetryFanInMaxWaitMs",
        "telemetryWriter.telemetryFanInMaxWaitMs",
      ],
      template: {
        value: "5000",
        comment: [
          "Longest a buffered row waits (in ms) before its table is flushed anyway.",
          "Rows go sooner once four fifths of TELEMETRY_CONCURRENCY in submissions",
          "wait on them, so a busy ingest worker's jobs do not wait this long.",
        ],
      },
    },
    {
      name: "TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS",
      type: SettingType.Integer,
      defaultValue: "4",
      min: 1,
      helm: [
        "app.telemetryFanInMaxConcurrentInserts",
        "worker.telemetryFanInMaxConcurrentInserts",
        "telemetryWriter.telemetryFanInMaxConcurrentInserts",
      ],
      template: {
        value: "4",
        comment: [
          "Max simultaneous ClickHouse INSERTs per container. Total insert concurrency",
          "across all containers should stay under ~60% of ClickHouse",
          "max_concurrent_queries.",
        ],
      },
    },
    {
      name: "TELEMETRY_FANIN_MAX_PENDING_ROWS",
      type: SettingType.Integer,
      defaultValue: "200000",
      min: 1,
      helm: [
        "app.telemetryFanInMaxPendingRows",
        "worker.telemetryFanInMaxPendingRows",
        "telemetryWriter.telemetryFanInMaxPendingRows",
      ],
      template: {
        value: "200000",
        comment: [
          "Backpressure cap: ingestion jobs block once this many rows are queued.",
        ],
      },
    },
    {
      name: "TELEMETRY_FANIN_RETRY_MAX_ATTEMPTS",
      type: SettingType.Integer,
      defaultValue: "6",
      min: 1,
      helm: [
        "app.telemetryFanInRetryMaxAttempts",
        "worker.telemetryFanInRetryMaxAttempts",
        "telemetryWriter.telemetryFanInRetryMaxAttempts",
      ],
      template: {
        value: "6",
        comment: [
          "Retry budget for failed inserts: attempts + exponential backoff bounds (ms).",
          "An insert ClickHouse still refuses for overload after these is held and",
          "retried (at most a minute apart) for up to an hour, rather than dropped.",
        ],
      },
    },
    {
      name: "TELEMETRY_FANIN_RETRY_BASE_DELAY_MS",
      type: SettingType.Duration,
      defaultValue: "250",
      min: 1,
      helm: [
        "app.telemetryFanInRetryBaseDelayMs",
        "worker.telemetryFanInRetryBaseDelayMs",
        "telemetryWriter.telemetryFanInRetryBaseDelayMs",
      ],
      template: {
        value: "250",
      },
    },
    {
      name: "TELEMETRY_FANIN_RETRY_MAX_DELAY_MS",
      type: SettingType.Duration,
      defaultValue: "10000",
      min: 1,
      helm: [
        "app.telemetryFanInRetryMaxDelayMs",
        "worker.telemetryFanInRetryMaxDelayMs",
        "telemetryWriter.telemetryFanInRetryMaxDelayMs",
      ],
      template: {
        value: "10000",
      },
    },
    {
      name: "TELEMETRY_WAIT_FOR_ASYNC_INSERT",
      type: SettingType.Boolean,
      // Read in any case, 0 as false, and anything else as true (AnalyticsDatabaseService).
      aliases: { "0": "false" },
      defaultValue: "true",
      helm: "telemetryWaitForAsyncInsert",
      template: {
        value: "true",
        isNewBlock: true,
        comment: [
          "Ack mode for telemetry ClickHouse inserts, and for every other analytics",
          "row OneUptime creates (audit log entries, incident and alert metrics, API",
          "creates). Default true: an insert is acknowledged once ClickHouse has",
          "written its async-insert buffer to disk, so a write ClickHouse refuses is",
          "retried (telemetry) or fails the create, rather than being lost. Each",
          "insert in flight holds a ClickHouse query slot until then (about a second",
          "for telemetry, up to about 200 ms for a create). false = fire-and-forget: acks",
          "once a batch is buffered; a write that fails then, or a ClickHouse crash",
          "before it, loses that buffer.",
        ],
      },
    },
    {
      name: "TELEMETRY_WRITER_URL",
      type: SettingType.String,
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Dedicated telemetry-writer tier (advanced; normally left empty in compose —",
          "the Helm chart wires this via telemetryWriter.enabled). When set on a",
          "container that processes telemetry ingest, its fan-in writer ships batched",
          "ClickHouse inserts to this URL (cluster-key authenticated) instead of",
          "inserting directly, so ingestion containers scale without adding ClickHouse",
          "insert concurrency. The container SERVING that URL must NOT have this set.",
          "Example: TELEMETRY_WRITER_URL=http://telemetry-writer:3002",
        ],
      },
    },
    {
      name: "TELEMETRY_WRITER_REQUEST_TIMEOUT_MS",
      type: SettingType.String,
      helm: null,
      template: {
        value: "90000",
        comment: [
          "How long a shipped insert may take end-to-end (writer batching + retries).",
          "Keep 6 x this + backoff under the 10-minute telemetry job lock.",
        ],
      },
    },
    {
      name: "TELEMETRY_WRITER_MAX_BODY_BYTES",
      type: SettingType.String,
      helm: null,
      template: {
        value: "30000000",
        comment: [
          "Split shipped batches whose JSON body would exceed this many bytes (stay",
          "under the 50 MB internal request-body limit; oversized posts are dropped).",
        ],
      },
    },
    {
      name: "TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS",
      type: SettingType.Integer,
      helm: "telemetryWriter.maxInflightRequests",
      template: {
        value: "100",
        comment: [
          "Writer-side admission cap: concurrently-served insert requests per",
          "container before shedding with 429 (callers retry with the same",
          "idempotent dedup token).",
        ],
      },
    },
    {
      name: "SESSION_REPLAY_INGEST_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "true",
      helm: null,
      template: {
        value: "true",
        isNewBlock: true,
        comment: [
          "Session replay ingest.",
          "Instance-level kill switch for accepting session replay chunks. Independent",
          "of the per-project and per-application toggles: set false to stop accepting",
          "recordings fleet-wide without a deploy.",
        ],
      },
    },
    {
      name: "SESSION_REPLAY_ENABLED_BY_DEFAULT",
      type: SettingType.Boolean,
      defaultValue: "false",
      helm: null,
      template: {
        value: "false",
        comment: [
          "Whether this deployment offers session replay at all.",
          "",
          "Defaults to FALSE in this self-hosted template so a single-node ClickHouse",
          "installation is not filled unexpectedly by session replay chunks before you",
          "have sized disk and SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY below.",
          "Set to true once your ClickHouse disk and daily byte budget are sized.",
        ],
      },
    },
    {
      name: "SESSION_REPLAY_DEBUG",
      type: SettingType.Boolean,
      defaultValue: "false",
      helm: null,
      template: {
        value: "false",
        comment: [
          "Ask every browser recorder this deployment serves to print its decisions to",
          "the console. OFF by default and it should stay that way in normal operation:",
          "the recorder runs on your customers' sites, in their end users' browsers.",
          "",
          "This is the switch of last resort, for an operator who needs to know why",
          "replay produces nothing on a page they do not own and cannot edit. The",
          "per-browser switches are usually the right ones instead —",
          'localStorage.setItem("oneuptime.sessionReplay.debug", "true"), or an',
          "?oneuptime_debug=1 on the URL. Turn this on, collect one reload, turn it off.",
          "",
          "It changes no policy: not sampling, not masking, not consent. It only adds",
          "output. See /docs/rum/session-replay-troubleshooting.",
        ],
      },
    },
    {
      name: "SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE",
      type: SettingType.Integer,
      defaultValue: "20000",
      min: 1,
      helm: null,
      template: {
        value: "20000",
        comment: [
          "Per-project chunk ceiling per minute, counted in Valkey so it holds across",
          "every app pod. Exceeding it answers 429 with Retry-After.",
        ],
      },
    },
    {
      name: "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
      type: SettingType.Integer,
      defaultValue: "1073741824",
      min: 1,
      helm: null,
      template: {
        value: "1073741824",
        comment: [
          "Per-project daily byte budget (default 1 GiB). This is the disk-protection",
          "control that works regardless of billing. Exceeding it answers 204 and tells",
          "live recorders to stand down for the rest of the day.",
        ],
      },
    },
    {
      name: "SESSION_REPLAY_INLINE_STAGING_MAX_BYTES",
      type: SettingType.Integer,
      defaultValue: "65536",
      min: 1,
      helm: null,
      template: {
        value: "65536",
        comment: [
          "Chunks at or under this size ride inline in the queue job as base64 instead",
          "of being staged in Valkey. A typical chunk is ~7 KB, so this keeps ~99% of",
          "chunks out of Valkey entirely — which matters because compose runs Valkey",
          "with a maxmemory (VALKEY_MAX_MEMORY: 2 GB, or less on a server with less",
          "than 16 GB), and with persistence off unless VALKEY_APPEND_ONLY=yes.",
        ],
      },
    },
    {
      name: "SESSION_REPLAY_WORKER_CONCURRENCY",
      type: SettingType.Integer,
      defaultValue: "20",
      min: 1,
      helm: null,
      template: {
        value: "20",
        comment: [
          "Replay's share of the shared telemetry worker's concurrency slots, per pod.",
          "Caps a replay backlog so it cannot starve trace and log ingest.",
        ],
      },
    },
    {
      name: "SESSION_REPLAY_TRUSTED_GEO_HEADER",
      type: SettingType.String,
      helm: null,
      template: {
        value: "",
        comment: [
          "The ONE request header whose country code replay ingest is allowed to trust,",
          "lowercased (cf-ipcountry behind Cloudflare, x-vercel-ip-country behind",
          "Vercel). Empty means no country is recorded at all, which is the default:",
          "nothing in the Nginx config strips these headers, so honouring one on a",
          "deployment that is not actually behind that CDN lets any client stamp",
          "arbitrary countries onto session rows.",
        ],
      },
    },
    {
      name: "MQTT_INGEST_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "true",
      helm: null,
      template: {
        value: "true",
        isNewBlock: true,
        comment: [
          "MQTT ingest for IoT devices. Devices connect over MQTT-over-WebSocket at",
          "ws(s)://<your-host>/mqtt (rides the normal HTTP/HTTPS ports), or over raw",
          "MQTT TCP on MQTT_INGEST_PORT inside the compose network. Set",
          "MQTT_INGEST_ENABLED=false to turn the listeners off.",
        ],
      },
    },
    {
      name: "MQTT_INGEST_PORT",
      type: SettingType.Integer,
      defaultValue: "1883",
      min: 1,
      template: {
        value: "1883",
      },
    },
    {
      name: "WORKER_CONCURRENCY",
      type: SettingType.Integer,
      defaultValue: "100",
      min: 1,
      helm: ["app.workerConcurrency", "worker.workerConcurrency"],
      template: {
        value: "100",
        isNewBlock: true,
        comment: [
          "Max number of jobs processed concurrently by Worker service",
        ],
      },
    },
    {
      name: "AI_INVESTIGATION_CONCURRENCY",
      type: SettingType.Integer,
      defaultValue: "10",
      min: 1,
      helm: [
        "app.aiInvestigationConcurrency",
        "worker.aiInvestigationConcurrency",
      ],
      template: {
        value: "10",
        isNewBlock: true,
        comment: [
          "Max number of AI investigations one server runs at once. Servers that",
          "process queue jobs run them (see DISABLE_QUEUE_WORKERS below); more wait in",
          "the queue, incident and alert investigations first. Each one mostly waits",
          "on the model but holds its conversation in memory, so raise this together",
          "with the container's memory.",
        ],
      },
    },
    {
      name: "RECORD_CREATED_FOLLOW_UP_CONCURRENCY",
      type: SettingType.Integer,
      defaultValue: "20",
      min: 1,
      helm: null,
      template: {
        value: "20",
        isNewBlock: true,
        comment: [
          "Max number of new incidents' and alerts' follow-up jobs one server runs at",
          "once: what a create does after paging its on-call - its Slack, Microsoft",
          'Teams and Mattermost channels and "Created" message, SLA, reminders, AI and',
          "remediation. Servers that process queue jobs run them (see",
          "DISABLE_QUEUE_WORKERS below); in an alert storm the rest wait in the queue,",
          "a project with fewer new records first. Should the server that made a",
          "record stop before paging it, the job takes over every step, its pages",
          "among them, about 45 seconds later.",
        ],
      },
    },
    {
      name: "RECORD_CREATED_FOLLOW_UP_IN_QUEUE",
      type: SettingType.String,
      helm: null,
      template: {
        value: "true",
        isNewBlock: true,
        comment: [
          "Set to false to run every step of a new incident's or alert's create in the",
          "server that made it, with no follow-up job, as before. The Slack and",
          "Microsoft Teams posts of the state changes a monitor's checks make to",
          "incidents and alerts are then sent where they are made, too.",
        ],
      },
    },
    {
      name: "AUDIT_LOG_WRITE_CONCURRENCY",
      type: SettingType.Integer,
      defaultValue: "50",
      min: 1,
      helm: null,
      template: {
        value: "50",
        isNewBlock: true,
        comment: [
          "Max number of audit log jobs one server stores at once (Enterprise",
          "Edition). An audited change queues its audit log entries and returns, and",
          "servers that process queue jobs (see DISABLE_QUEUE_WORKERS below) store",
          "them in ClickHouse. A job ClickHouse refuses is tried again for about a",
          "day.",
        ],
      },
    },
    {
      name: "AUDIT_LOG_WRITE_IN_QUEUE",
      type: SettingType.String,
      helm: null,
      template: {
        value: "true",
        isNewBlock: true,
        comment: [
          "Set to false to have each audited change write its audit log entries to",
          "ClickHouse itself, and wait for them to be stored, as before.",
        ],
      },
    },
    {
      name: "AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT",
      type: SettingType.Integer,
      defaultValue: "0",
      min: 0,
      max: 100,
      helm: null,
      template: {
        value: "0",
        isNewBlock: true,
        comment: [
          "Percent of completed incident and alert investigations that keep a",
          "recording of what they saw (the context they started from, and every tool",
          "result), so contributors can replay them after a prompt or model change:",
          "npm run ai-eval -- --replay, see Docs/ai/evals.md. A whole number from 0 to",
          "100. 0 keeps none: a recording is up to a megabyte of telemetry text that no",
          "page or API reads. Kept compressed, for 30 days.",
        ],
      },
    },
    {
      name: "DISABLE_QUEUE_WORKERS",
      type: SettingType.Boolean,
      defaultValue: "false",
      template: {
        value: "false",
        isNewBlock: true,
        comment: [
          "Role split (advanced, mainly for Kubernetes). When true, this process does",
          "NOT consume BullMQ queues — it only serves the API + ingest endpoints and",
          'enqueues jobs. A separate "worker" deployment (with DISABLE_QUEUE_WORKERS',
          "unset/false) then drains the queues, so heavy telemetry/background processing",
          "can't stall API requests. Default false: this process both serves the API and",
          "processes all background + telemetry jobs (single-container behavior).",
          "On Docker Compose the dedicated workers are docker-compose.scale.yml's worker",
          "profile: name both here, with every other profile you use (clamav, say), so",
          "npm start and npm run update keep them, then set this to true:",
          "  COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
          "  COMPOSE_PROFILES=worker",
          "npm start stops while this is true and no worker container would run. When",
          "the workers run on another server and share this one's Valkey, say so:",
          "  ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker",
        ],
      },
    },
    {
      name: "WORKER_QUEUES",
      type: SettingType.String,
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "The queues the app and worker containers take jobs from, separated by commas",
          "(#12914). Empty takes every queue, as before. Name a queue (Telemetry,",
          'WorkerNotifications and the like), "critical" for the critical ones - on-call',
          "paging and escalations (WorkerCritical), the probes' results (MonitorIngest),",
          "the telemetry monitors' evaluations (TelemetryMonitorEvaluation) and new",
          'incidents\' and alerts\' follow-ups (RecordCreatedFollowUp) - or "all"; a "-"',
          "before a name leaves it out. With the critical-worker profile of",
          "docker-compose.scale.yml, whose containers work the critical queues alone so",
          "that a flood of telemetry cannot slow paging, set -critical: the app and the",
          "worker containers then leave those queues to them.",
        ],
      },
    },
    {
      name: "WORKER_REPLICAS",
      type: SettingType.String,
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "The tiers of the scale overlay (docker-compose.scale.yml). Its worker profile",
          "runs WORKER_REPLICAS worker containers (2 when empty) on WORKER_PORT (3002),",
          "each starting what WORKER_APP_ROLE names: worker, the queues' consumers alone",
          "(the default), or all. Set DISABLE_QUEUE_WORKERS=true with it, so they drain",
          "the queues instead of the app. Its telemetry-writer profile runs",
          "TELEMETRY_WRITER_REPLICAS containers (2) on TELEMETRY_WRITER_PORT (3002), each",
          "starting what TELEMETRY_WRITER_APP_ROLE names: telemetry-writer (the default),",
          "or all. To keep the overlay and its profiles on through npm start, set",
          "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml and",
          "COMPOSE_PROFILES=worker,telemetry-writer,pgbouncer (the ones you run).",
        ],
      },
    },
    {
      name: "WORKER_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "",
      },
    },
    {
      name: "WORKER_APP_ROLE",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "",
      },
    },
    {
      name: "TELEMETRY_WRITER_REPLICAS",
      type: SettingType.String,
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "TELEMETRY_WRITER_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "",
      },
    },
    {
      name: "TELEMETRY_WRITER_APP_ROLE",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "",
      },
    },
    {
      name: "CRITICAL_WORKER_REPLICAS",
      type: SettingType.String,
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
        comment: [
          "docker-compose.scale.yml's critical-worker profile runs",
          "CRITICAL_WORKER_REPLICAS containers (2 when empty) on CRITICAL_WORKER_PORT",
          "(3002), which take on-call paging, the probes' results, the telemetry",
          "monitors' evaluations and new incidents' follow-ups alone (#12914). Name",
          "critical-worker in COMPOSE_PROFILES and set WORKER_QUEUES=-critical, so the",
          "app and the worker containers leave those queues to them.",
        ],
      },
    },
    {
      name: "CRITICAL_WORKER_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "",
      },
    },
    {
      name: "RECEIVES_INGRESS_TRAFFIC",
      type: SettingType.Boolean,
      owner: SettingOwner.Internal,
      defaultValue: "true",
      template: {
        value: "true",
        isNewBlock: true,
        isCommentedOut: true,
        comment: [
          "Whether ingress traffic - agents, collectors, probes, heartbeat senders -",
          "reaches this process. Leave it unset: the single App container does. Set it",
          "to false only on App replicas that run as dedicated workers with no ingress",
          "in front of them (the Helm chart's worker pods do), so they never record that",
          "OneUptime was receiving data, and open no OTLP gRPC or MQTT listener.",
          "OneUptime uses that record to keep its own restarts and upgrades from",
          "counting as downtime of your hosts and monitors.",
        ],
      },
    },
    {
      name: "CACHE_GENERATIONS_PUBSUB_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "true",
    },
    {
      name: "CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS",
      type: SettingType.String,
    },
    {
      name: "CACHE_GENERATIONS_SHARED_READ_TTL_MS",
      type: SettingType.String,
    },
    {
      name: "COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE",
      type: SettingType.String,
    },
    {
      name: "GRPC_MAX_CONCURRENT_STREAMS",
      type: SettingType.Integer,
      defaultValue: "256",
      min: 1,
    },
    {
      name: "INCOMING_REQUEST_INGEST_COALESCE_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "true",
    },
    {
      name: "INGEST_SNAPSHOT_THROTTLE_MS",
      type: SettingType.String,
    },
    {
      name: "MONITOR_INGEST_CONCURRENCY",
      type: SettingType.Integer,
      defaultValue: "100",
      min: 1,
    },
    {
      name: "MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_SECONDS",
      type: SettingType.String,
    },
    {
      name: "MONITOR_SWEEP_INLINE_ONLY",
      type: SettingType.Boolean,
      defaultValue: "false",
    },
    {
      name: "MQTT_BATCH_MAX_PENDING_MIB",
      type: SettingType.String,
    },
    {
      name: "MQTT_BATCH_MAX_WAIT_MS",
      type: SettingType.String,
    },
    {
      name: "MQTT_MAX_CONNECTIONS",
      type: SettingType.Integer,
      defaultValue: "5000",
      min: 1,
    },
    {
      name: "NOTIFICATION_GLOBAL_CONFIG_CACHE_TTL_MS",
      type: SettingType.String,
    },
    {
      name: "PRODUCT_ANALYTICS_BATCH_CLAIM_TTL_SECONDS",
      type: SettingType.String,
    },
    {
      name: "PUBSUB_BATCH_MAX_PENDING_MIB",
      type: SettingType.String,
    },
    {
      name: "RECORDING_RULE_CONCURRENCY",
      type: SettingType.String,
    },
    {
      name: "RUNBOOK_CONCURRENCY",
      type: SettingType.Integer,
      defaultValue: "25",
      min: 1,
    },
    {
      name: "SLO_EVALUATION_CONCURRENCY",
      type: SettingType.String,
    },
    {
      name: "SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_RUNS_PER_JOB",
      type: SettingType.Integer,
      defaultValue: "4",
      min: 1,
    },
    {
      name: "SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT",
      type: SettingType.Integer,
      defaultValue: "2",
      min: 1,
    },
    {
      name: "SUBSCRIBER_NOTIFICATION_SEND_CONCURRENCY",
      type: SettingType.String,
    },
    {
      name: "TELEMETRY_ASYNC_INSERT_BUSY_TIMEOUT_MS",
      type: SettingType.Duration,
      defaultValue: "1000",
      min: 1,
    },
    {
      name: "TELEMETRY_ASYNC_INSERT_MAX_DATA_SIZE_BYTES",
      type: SettingType.Integer,
      defaultValue: "104857600",
      min: 1,
    },
    {
      name: "TELEMETRY_BODY_STORE_COMPRESS",
      type: SettingType.Boolean,
      defaultValue: "true",
    },
    {
      name: "TELEMETRY_BODY_TTL_SECONDS",
      type: SettingType.Duration,
      description:
        "How long a batch of telemetry waits in Valkey for a worker to write it to ClickHouse.",
      defaultValue: "21600",
      min: 1,
    },
    {
      name: "TELEMETRY_COMPATIBLE_INGEST_THREADS",
      type: SettingType.String,
    },
    {
      name: "TELEMETRY_DECODE_MAX_INFLIGHT_BYTES",
      type: SettingType.String,
    },
    {
      name: "TELEMETRY_ERROR_CLASS_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "true",
    },
    {
      name: "TELEMETRY_EXCEPTION_FLUSH_BATCH_SIZE",
      type: SettingType.Integer,
      defaultValue: "500",
      min: 1,
    },
    {
      name: "TELEMETRY_EXCEPTION_UPSERT_FLUSH_MS",
      type: SettingType.String,
    },
    {
      name: "TELEMETRY_EXCEPTION_UPSERT_MAX_PENDING",
      type: SettingType.String,
    },
    {
      name: "TELEMETRY_FANIN_HOLD_MAX_MS",
      type: SettingType.Duration,
      defaultValue: "3600000",
      min: 0,
    },
    {
      name: "TELEMETRY_FANIN_HOLD_RETRY_MAX_DELAY_MS",
      type: SettingType.Duration,
      defaultValue: "60000",
      min: 1,
    },
    {
      name: "TELEMETRY_FANIN_MAX_BATCH_BYTES",
      type: SettingType.Integer,
      description:
        "Estimated byte ceiling per ClickHouse fan-in batch, paired with TELEMETRY_FANIN_MAX_BATCH_ROWS.",
      defaultValue: "33554432",
      min: 1,
      helm: [
        "app.telemetryFanInMaxBatchBytes",
        "worker.telemetryFanInMaxBatchBytes",
        "telemetryWriter.telemetryFanInMaxBatchBytes",
      ],
    },
    {
      name: "TELEMETRY_FANIN_MAX_PENDING_BYTES",
      type: SettingType.Integer,
      description:
        "Estimated byte cap for buffered and in-flight fan-in rows per container, paired with TELEMETRY_FANIN_MAX_PENDING_ROWS.",
      defaultValue: "134217728",
      min: 1,
      helm: [
        "app.telemetryFanInMaxPendingBytes",
        "worker.telemetryFanInMaxPendingBytes",
        "telemetryWriter.telemetryFanInMaxPendingBytes",
      ],
    },
    {
      name: "TELEMETRY_LOG_EXCEPTION_EXTRACTION_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "true",
    },
    {
      name: "TELEMETRY_LOG_FLUSH_BATCH_SIZE",
      type: SettingType.Integer,
      defaultValue: "1000",
      min: 1,
    },
    {
      name: "TELEMETRY_METRICS_DISTRIBUTED_FOREGROUND_INSERT",
      type: SettingType.Boolean,
      defaultValue: "false",
    },
    {
      name: "TELEMETRY_METRIC_FLUSH_BATCH_SIZE",
      type: SettingType.Integer,
      defaultValue: "750",
      min: 1,
    },
    {
      name: "TELEMETRY_MONITOR_EVALUATION_CONCURRENCY",
      type: SettingType.Integer,
      defaultValue: "25",
      min: 1,
    },
    {
      name: "TELEMETRY_PROFILE_FLUSH_BATCH_SIZE",
      type: SettingType.Integer,
      defaultValue: "500",
      min: 1,
    },
    {
      name: "TELEMETRY_PROFILE_SAMPLE_FLUSH_BATCH_SIZE",
      type: SettingType.Integer,
      defaultValue: "500",
      min: 1,
    },
    {
      name: "TELEMETRY_TRACE_FLUSH_BATCH_SIZE",
      type: SettingType.Integer,
      defaultValue: "750",
      min: 1,
    },
    {
      name: "TELEMETRY_USAGE_SKIP_BYTESIZE_SCAN",
      type: SettingType.Boolean,
      defaultValue: "false",
    },
    {
      name: "TELEMETRY_USAGE_TRACKER_FLUSH_MS",
      type: SettingType.String,
    },
    {
      name: "TELEMETRY_WRITER_COMPRESS",
      type: SettingType.String,
    },
    {
      name: "TELEMETRY_WRITER_MAX_INFLIGHT_BYTES",
      type: SettingType.String,
    },
    {
      name: "TELEMETRY_WRITER_NDJSON",
      type: SettingType.String,
    },
    {
      name: "TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT",
      type: SettingType.String,
    },
    {
      name: "WORKER_CRITICAL_CONCURRENCY",
      type: SettingType.Integer,
      defaultValue: "50",
      min: 1,
    },
    {
      name: "WORKER_CRON_STAGGER_ENABLED",
      type: SettingType.Boolean,
      description:
        "Whether the workers spread their scheduled jobs over each minute, rather than start them all at its first second.",
      defaultValue: "true",
    },
    {
      name: "WORKER_NOTIFICATIONS_CONCURRENCY",
      type: SettingType.Integer,
      defaultValue: "50",
      min: 1,
    },
    {
      name: "WORKFLOW_CONCURRENCY",
      type: SettingType.Integer,
      defaultValue: "100",
      min: 1,
    },
    {
      name: "WORKFLOW_MAX_LOG_CHARS",
      type: SettingType.String,
    },
    {
      name: "WORKFLOW_MAX_RESUME_DATA_BYTES",
      type: SettingType.String,
    },
    {
      name: "WORKFLOW_QUOTA_CACHE_TTL_SECONDS",
      type: SettingType.String,
    },
  ] as Array<SettingDefinition>,
};

export default PerformanceSettings;
