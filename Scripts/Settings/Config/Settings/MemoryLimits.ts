import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const MemoryLimitsSettings: SettingGroupDefinition = {
  id: "memory-limits",
  title: "Memory limits",
  template: SettingTemplatePart.Advanced,
  settings: [
    {
      name: "APP_NODE_MAX_HEAP_MB",
      type: SettingType.Integer,
      readBy: [SettingReader.App, SettingReader.Scripts],
      helm: "app.nodeMaxHeapMb",
      template: {
        value: "",
        comment: [
          "The most memory each service may take, so that a busy moment in one makes",
          "it work within its own limit rather than run the whole server out of",
          "memory. Left empty on a server where Docker has less than 16 GB, npm start",
          "sizes each to the server and writes it here: about four fifths of the",
          "memory together, with PostgreSQL's shared buffers (an 8 GB server's app",
          "heap is 1920 MB, ClickHouse's cap 2.5 GiB). With 16 GB or more, or with",
          "docker-compose.low-ram.yml, which limits each container itself, an empty",
          "one keeps the service's own default; with docker-compose.scale.yml, npm",
          "start sizes them on every server, its worker's and telemetry writer's",
          "heaps too. A value you set is always kept; empty it to have npm start",
          "size it again. npm start sizes again a value it wrote when Docker's",
          "memory changes, and empties it with 16 GB or more without the scale",
          "overlay. See",
          "https://oneuptime.com/docs/installation/docker-compose#memory-limits",
          "",
          "Node.js heaps, in MB (8096 when empty, or three quarters of a container",
          "memory limit an override sets, whichever is smaller): the app's, the",
          "ingress's Node.js sidecar's, probe-1's, probe-2's, each global Runner",
          "replica's, and docker-compose.scale.yml's worker's and telemetry writer's.",
        ],
      },
    },
    {
      name: "INGRESS_NODE_MAX_HEAP_MB",
      type: SettingType.Integer,
      readBy: [SettingReader.Ingress, SettingReader.Scripts],
      helm: "nginx.nodeMaxHeapMb",
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_1_NODE_MAX_HEAP_MB",
      type: SettingType.Integer,
      readBy: [SettingReader.Probe, SettingReader.Scripts],
      helm: "probes.one.nodeMaxHeapMb",
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_PROBE_2_NODE_MAX_HEAP_MB",
      type: SettingType.String,
      readBy: [SettingReader.Probe, SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_RUNNER_NODE_MAX_HEAP_MB",
      type: SettingType.Integer,
      readBy: [SettingReader.Runner, SettingReader.Scripts],
      helm: "globalRunner.nodeMaxHeapMb",
      template: {
        value: "",
      },
    },
    {
      name: "WORKER_NODE_MAX_HEAP_MB",
      type: SettingType.Integer,
      readBy: [SettingReader.Scripts],
      helm: "worker.nodeMaxHeapMb",
      template: {
        value: "",
      },
    },
    {
      name: "TELEMETRY_WRITER_NODE_MAX_HEAP_MB",
      type: SettingType.Integer,
      readBy: [SettingReader.Scripts],
      helm: "telemetryWriter.nodeMaxHeapMb",
      template: {
        value: "",
      },
    },
    {
      name: "CRITICAL_WORKER_NODE_MAX_HEAP_MB",
      type: SettingType.Integer,
      readBy: [SettingReader.Scripts],
      helm: "criticalWorker.nodeMaxHeapMb",
      template: {
        value: "",
        comment: ["And docker-compose.scale.yml's critical workers' (#12914)."],
      },
    },
    {
      name: "GLOBAL_PROBE_1_MEMORY_LIMIT",
      type: SettingType.String,
      readBy: [SettingReader.Compose, SettingReader.Scripts],
      template: {
        value: "",
        comment: [
          "All the memory probe-1's container may take: its Node.js process and the",
          'browsers of its synthetic checks, which it fits to this limit ("2048m",',
          '"2g"; no limit when empty). npm start\'s 2048m holds one check at a time of',
          "up to 1.5 GiB, and is not counted in the four fifths. It sets none while",
          "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY or",
          "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES is set, as the",
          "probe keeps those whatever its limit: empty both to have it set.",
        ],
      },
    },
    {
      name: "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE",
      type: SettingType.String,
      readBy: [SettingReader.Datastore, SettingReader.Scripts],
      template: {
        value: "",
        comment: [
          "ClickHouse's memory, in bytes. It refuses a query that would take more.",
          "Empty: only CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO's share of the memory",
          "(80%); with both, ClickHouse keeps to the smaller.",
        ],
      },
    },
    {
      name: "VALKEY_MAX_MEMORY",
      type: SettingType.String,
      readBy: [SettingReader.Datastore, SettingReader.Scripts],
      helm: "valkey.maxmemory",
      template: {
        value: "",
        comment: [
          'Valkey\'s memory ("2gb", "512mb", or bytes; 2gb when empty). Every queued',
          "job and every batch of telemetry waiting to be stored is held in it, so a",
          "full Valkey refuses writes - telemetry is answered with a retryable error,",
          "from 85% of it (TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT) - rather than",
          "growing until the server runs out of memory.",
        ],
      },
    },
    {
      name: "SCALE_VALKEY_MAX_MEMORY",
      type: SettingType.String,
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
        comment: [
          "Valkey's memory under the scale overlay (docker-compose.scale.yml), which",
          "reads this one instead of VALKEY_MAX_MEMORY: 4gb when empty. Raise this one",
          "when OneUptime Health says Valkey is near its limit on that overlay.",
        ],
      },
    },
    {
      name: "VALKEY_APPEND_ONLY",
      type: SettingType.Enum,
      values: ["yes", "no"],
      isExact: true,
      readBy: [SettingReader.Datastore],
      helm: "valkey.master.persistence.enabled",
      template: {
        value: "no",
        comment: [
          "yes keeps what Valkey holds across a restart of it, a reboot or an update:",
          "caches, and short-lived counters and locks, which OneUptime makes again",
          "otherwise. Its queued jobs are in PostgreSQL, so none is lost either way.",
          "Valkey then writes an append-only file in the valkey volume (at most a",
          "second of writes lost), which takes disk space up to about",
          "VALKEY_MAX_MEMORY, and memory for the copy it makes when it rewrites that",
          "file. no (the default) keeps everything in memory only.",
        ],
      },
    },
    {
      name: "ONEUPTIME_MEMORY_SIZED_FOR",
      type: SettingType.String,
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
        comment: [
          "The memory, in bytes, npm start sized the limits above for, which it",
          "writes here. When Docker's memory moves by more than 5%, it sizes again",
          "each limit still at the value it wrote, and with 16 GB or more, without",
          "the scale overlay, it empties them. A limit you changed stays as you set",
          "it.",
        ],
      },
    },
  ] as Array<SettingDefinition>,
};

export default MemoryLimitsSettings;
