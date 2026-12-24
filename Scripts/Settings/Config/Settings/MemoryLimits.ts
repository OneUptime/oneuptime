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
      name: "GLOBAL_PROBE_1_MEMORY_LIMIT",
      type: SettingType.String,
      readBy: [SettingReader.Compose, SettingReader.Scripts],
      template: {
        value: "",
        comment: [
          "The most memory each of these may take, so that a busy moment in one makes",
          "it work within its own limit rather than run the whole server out of",
          "memory. Left empty on a server where Docker has less than 16 GB, npm start",
          "sizes each to the server and writes it here: an 8 GB server's ClickHouse is",
          "given 2.5 GiB and its Valkey 448mb, about four fifths of the memory together",
          "with PostgreSQL's shared buffers and what OneUptime's own services need,",
          "which have no limit to set. With 16 GB or more, or with",
          "docker-compose.low-ram.yml, which limits each container itself, an empty",
          "one keeps the service's own default; with docker-compose.scale.yml, npm",
          "start sizes them on every server. A value you set is always kept; empty it",
          "to have npm start size it again. npm start sizes again a value it wrote when",
          "Docker's memory changes, and empties it with 16 GB or more without the",
          "scale overlay. See",
          "https://oneuptime.com/docs/installation/docker-compose#memory-limits",
          "",
          "The most memory the containers of probe-1 may take: the probe's own, and",
          "browser-runner's, where its synthetic checks' browsers run, which fits the",
          'checks to this limit ("2048m", "2g"; no limit when empty). npm start\'s',
          "2048m holds one check at a time of up to 1.5 GiB, and is not counted in the",
          "four fifths. It sets none while",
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
          'Valkey\'s memory ("2gb", "512mb", or bytes; 2gb when empty). A full Valkey',
          "refuses writes - and from 85% of it, telemetry is answered with a retryable",
          "error (TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT) - rather than growing",
          "until the server runs out of memory.",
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
