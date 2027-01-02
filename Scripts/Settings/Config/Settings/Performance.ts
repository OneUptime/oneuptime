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
      defaultValue: "1000",
      min: 10,
      max: 100000,
      helm: "incomingRequests.maxPendingRequestsPerMonitor",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Incoming Request monitors whose criteria group by a payload field evaluate",
          "every request they receive, in order: each waits in PostgreSQL until its turn.",
          "How many requests one monitor keeps waiting (10 to 100000, default 1000),",
          "how many megabytes of them (1 to 512, default 16) - past either, the oldest",
          "waiting are skipped, and the monitor's next evaluation says how many and",
          "which limit skipped them - and how many one job evaluates before the",
          "monitor's job is queued again behind the others (1 to 1000, default 100).",
          "Raise the first two for senders that burst harder; lower the second for a",
          "small database. Empty uses the default; a value that is not a whole number in",
          "its range is not used: the default is, and the app logs a warning.",
        ],
      },
    },
    {
      name: "INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR",
      type: SettingType.Integer,
      defaultValue: "16",
      min: 1,
      max: 512,
      helm: "incomingRequests.maxPendingMegabytesPerMonitor",
      template: {
        value: "",
      },
    },
    {
      name: "INCOMING_REQUEST_MAX_REQUESTS_PER_JOB",
      type: SettingType.Integer,
      defaultValue: "100",
      min: 1,
      max: 1000,
      helm: "incomingRequests.maxRequestsPerJob",
      template: {
        value: "",
      },
    },
    {
      name: "NETWORK_DEVICE_POLL_FETCH_LIMIT",
      type: SettingType.Integer,
      defaultValue: "250",
      min: 1,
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
          "Most rows one ClickHouse insert of a table carries.",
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
          "They go sooner as a rule, as soon as ClickHouse has answered the inserts",
          "before them, so a longer wait does not make the inserts larger.",
        ],
      },
    },
    {
      name: "TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS",
      type: SettingType.Integer,
      defaultValue: "4",
      min: 1,
      max: 64,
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
      name: "TELEMETRY_WAL_DIR",
      type: SettingType.String,
      description:
        "The directory where each container keeps the telemetry it has accepted and not yet written to ClickHouse (its write-ahead log), each in a directory of its own there; one that starts writes what those no running container holds to ClickHouse. Docker Compose mounts its telemetry-wal volume there, and the Helm chart the volume telemetryWal.volume asks for. Empty: /var/lib/oneuptime/telemetry-wal on Docker Compose, and oneuptime-telemetry-wal in the system's temporary directory elsewhere. A container that cannot write there keeps up to 24 MiB of it in memory, and says so in its log.",
      helm: null,
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Where the app keeps the telemetry it has accepted and not yet written to",
          "ClickHouse (its write-ahead log), so a container replaced while ClickHouse",
          "is away loses none of it. Docker Compose mounts its telemetry-wal volume",
          "there; each container keeps a directory of its own in it, and one that",
          "starts writes what those no running container holds to ClickHouse. Empty:",
          "/var/lib/oneuptime/telemetry-wal, which the app's image gives its user. A",
          "directory of your own must be one the app's user (1000) can write.",
        ],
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
          "row OneUptime creates (incident and alert metrics, API creates). Audit log",
          "entries are always waited for. Default true: an insert is acknowledged once",
          "ClickHouse has written its async-insert buffer to disk, so a write",
          "ClickHouse refuses is retried (telemetry) or fails the create, rather than",
          "being lost. Each insert in flight holds a ClickHouse query slot until then",
          "(about a second for telemetry, up to about 200 ms for a create). false =",
          "fire-and-forget: acks once a batch is buffered; a write that fails then, or",
          "a ClickHouse crash before it, loses that buffer.",
        ],
      },
    },
    {
      name: "TELEMETRY_WRITER_URL",
      type: SettingType.Url,
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Dedicated telemetry-writer tier (advanced; normally left empty in compose —",
          "the Helm chart wires this via telemetryWriter.enabled). When set on a",
          "container that takes telemetry in, its batched ClickHouse inserts are sent to",
          "this URL (cluster-key authenticated) instead of being inserted directly, so",
          "ingestion containers scale without adding ClickHouse insert concurrency. The",
          "container SERVING that URL must NOT have this set.",
          "Example: TELEMETRY_WRITER_URL=http://telemetry-writer:3002",
        ],
      },
    },
    {
      name: "TELEMETRY_WRITER_REQUEST_TIMEOUT_MS",
      type: SettingType.Duration,
      defaultValue: "90000",
      min: 1,
      helm: null,
      template: {
        value: "90000",
        comment: [
          "How long a shipped insert may take end-to-end. One that takes longer is kept",
          "on this container's disk and sent again.",
        ],
      },
    },
    {
      name: "TELEMETRY_WRITER_MAX_BODY_BYTES",
      type: SettingType.Integer,
      defaultValue: "30000000",
      min: 1,
      helm: null,
      template: {
        value: "30000000",
        comment: [
          "Split shipped batches of more than this many bytes of rows (stay under the",
          "50 MB a writer reads at once).",
        ],
      },
    },
    {
      name: "TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS",
      type: SettingType.Integer,
      defaultValue: "100",
      min: 1,
      helm: "telemetryWriter.maxInflightRequests",
      template: {
        value: "100",
        comment: [
          "Writer-side admission cap: insert requests a container holds at once before",
          "it refuses more with 429 (callers keep the rows and send them again).",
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
      max: 65535,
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
          "NOT take queued jobs — it only serves the API + ingest endpoints and",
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
      type: SettingType.Duration,
      description:
        "How long a server process keeps a cache generation read from Valkey while subscribed to Pub/Sub generation bump announcements.",
      defaultValue: "30000",
      min: 100,
    },
    {
      name: "CACHE_GENERATIONS_SHARED_READ_TTL_MS",
      type: SettingType.Duration,
      description:
        "How long a server process goes by a cache generation it read from Valkey before it reads it again: how soon it sees a change another process made to an ingestion key or an API key's permissions.",
      defaultValue: "1000",
      min: 100,
    },
    {
      name: "COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE",
      type: SettingType.Integer,
      description:
        "How many Prometheus- and Loki-compatible queries one project may send a minute, to each API; it may send ten times as many requests. A query over it is answered 429 until the minute ends.",
      defaultValue: "1200",
      min: 1,
    },
    {
      name: "GRPC_MAX_CONCURRENT_STREAMS",
      type: SettingType.Integer,
      description:
        "The HTTP/2 streams one OTLP/gRPC connection may have open at once.",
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
      type: SettingType.Integer,
      description:
        "How often identical steady-state probe responses rewrite MonitorProbe.lastMonitoringLog in PostgreSQL while compact verdict caching is active; 0 writes every check.",
      defaultValue: "180",
      min: 0,
    },
    {
      name: "MONITOR_SWEEP_INLINE_ONLY",
      type: SettingType.Boolean,
      defaultValue: "false",
    },
    {
      name: "MQTT_MAX_CONNECTIONS",
      type: SettingType.Integer,
      defaultValue: "5000",
      min: 1,
    },
    {
      name: "PRODUCT_ANALYTICS_BATCH_CLAIM_TTL_SECONDS",
      type: SettingType.Duration,
      description:
        "How long a product analytics batch id is remembered, so a batch a recorder sends again in that time is stored once.",
      defaultValue: "600",
      min: 1,
    },
    {
      name: "RECORDING_RULE_CONCURRENCY",
      type: SettingType.Integer,
      description:
        "How many telemetry recording rules the worker computes concurrently per minute.",
      defaultValue: "8",
      min: 1,
    },
    {
      name: "RUNBOOK_CONCURRENCY",
      type: SettingType.Integer,
      defaultValue: "25",
      min: 1,
    },
    {
      name: "SLO_EVALUATION_CONCURRENCY",
      type: SettingType.Integer,
      description: "How many due SLOs the worker evaluates concurrently.",
      defaultValue: "10",
      min: 1,
    },
    {
      name: "SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT",
      type: SettingType.Integer,
      description:
        "How many subscriber notifications of one project a status page subscriber job may send concurrently, leaving room for other projects.",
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
      name: "TELEMETRY_DECODE_MAX_INFLIGHT_BYTES",
      type: SettingType.Integer,
      description:
        "How many bytes the telemetry requests that one pod reads at the same time may take in memory, with the records in them. A request that does not fit waits its turn.",
      defaultValue: "268435456",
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
        "Estimated byte cap for buffered and in-flight fan-in rows per container: ingestion waits once it is reached.",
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
      name: "TELEMETRY_MAX_AGE_DAYS",
      type: SettingType.Integer,
      description:
        "How many days back telemetry is stored under its own time. Older metrics are left out. Older logs, spans and profiles are stored as of their arrival, their own time in the attribute oneuptime.original_time, and count as today's for charts and monitors. So raise it before you send an older history, and only while you do: ClickHouse keeps each day of a table in files of its own.",
      defaultValue: "400",
      min: 1,
      max: 3650,
    },
    {
      name: "TELEMETRY_METRICS_DISTRIBUTED_FOREGROUND_INSERT",
      type: SettingType.Boolean,
      description:
        "Inserts into the metric table wait until ClickHouse has delivered them to every shard (distributed_foreground_insert), so a read right after sees them.",
      defaultValue: "false",
    },
    {
      name: "TELEMETRY_MONITOR_EVALUATION_CONCURRENCY",
      type: SettingType.Integer,
      description:
        "How many checks of monitors over telemetry a server runs at once. A quarter of them is kept for projects that run few at the moment.",
      defaultValue: "25",
      min: 1,
    },
    {
      name: "TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK",
      type: SettingType.Integer,
      description:
        "How many megabytes of memory one check of a monitor over telemetry may take. A monitor whose queries find more is not judged: its log says so, and its owners are told after an hour.",
      defaultValue: "384",
      min: 16,
      max: 65536,
    },
    {
      name: "TELEMETRY_MONITOR_EVALUATION_SHARED_MEGABYTES",
      type: SettingType.Integer,
      description:
        "How many megabytes of memory the checks of monitors over telemetry share on a server, beside the 4 that each has of its own. Those of one project leave at least half of it to the others. A check that finds too little left is tried again every few seconds.",
      defaultValue: "256",
      min: 16,
      max: 65536,
    },
    {
      name: "TELEMETRY_WRITER_COMPRESS",
      type: SettingType.Boolean,
      description:
        "Whether the batches sent to TELEMETRY_WRITER_URL are gzipped.",
      defaultValue: "true",
    },
    {
      name: "TELEMETRY_WRITER_MAX_INFLIGHT_BYTES",
      type: SettingType.Integer,
      description:
        "The bytes of insert requests a telemetry writer holds at once, as their headers tell them, before it refuses more with 429.",
      defaultValue: "268435456",
      min: 1,
    },
    {
      name: "TELEMETRY_WRITER_NDJSON",
      type: SettingType.Boolean,
      description:
        "Whether the rows sent to TELEMETRY_WRITER_URL go as NDJSON, which the writer hands on as it came, or (false) in one JSON object, as releases before 18.4.0 read them.",
      defaultValue: "true",
    },
    {
      name: "TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT",
      type: SettingType.Boolean,
      description:
        "TELEMETRY_WAIT_FOR_ASYNC_INSERT for the telemetry writer's own inserts. Unset, that one decides for them too.",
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
      type: SettingType.Integer,
      description:
        "The characters of a workflow run's log that are kept: its start and its end, with what is left out between them.",
      defaultValue: "524288",
      min: 1024,
    },
    {
      name: "WORKFLOW_MAX_RESUME_DATA_BYTES",
      type: SettingType.Integer,
      description:
        "What a sleeping workflow run may keep to resume, in bytes: a run whose state is larger fails instead of sleeping.",
      defaultValue: "1048576",
      min: 1024,
    },
    {
      name: "WORKFLOW_QUOTA_CACHE_TTL_SECONDS",
      type: SettingType.Integer,
      description:
        "How long each project's rolling 30-day workflow run count is cached in Valkey; 0 counts in PostgreSQL on every run.",
      defaultValue: "300",
      min: 0,
    },
  ] as Array<SettingDefinition>,
};

export default PerformanceSettings;
