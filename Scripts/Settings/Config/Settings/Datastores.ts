import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingRestart,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const DatastoresSettings: SettingGroupDefinition = {
  id: "datastores",
  title: "Datastores",
  template: SettingTemplatePart.Advanced,
  settings: [
    {
      name: "CLICKHOUSE_USER",
      type: SettingType.String,
      defaultValue: "default",
      isSecret: true,
      readBy: [SettingReader.App, SettingReader.Datastore],
      helm: "externalClickhouse.username",
      template: {
        value: "default",
        comment: ["Clickhouse Settings"],
      },
    },
    {
      name: "CLICKHOUSE_DATABASE",
      type: SettingType.String,
      defaultValue: "oneuptime",
      readBy: [SettingReader.App, SettingReader.Datastore],
      helm: "externalClickhouse.database",
      template: {
        value: "oneuptime",
      },
    },
    {
      name: "CLICKHOUSE_HOST",
      type: SettingType.String,
      defaultValue: "clickhouse",
      helm: "externalClickhouse.host",
      template: {
        value: "clickhouse",
      },
    },
    {
      name: "CLICKHOUSE_PORT",
      type: SettingType.Integer,
      defaultValue: "8123",
      helm: "externalClickhouse.port",
      template: {
        value: "8123",
      },
    },
    {
      name: "CLICKHOUSE_MAX_OPEN_CONNECTIONS",
      type: SettingType.Integer,
      defaultValue: "100",
      min: 1,
      helm: [
        "app.clickhouseMaxOpenConnections",
        "worker.clickhouseMaxOpenConnections",
        "telemetryWriter.clickhouseMaxOpenConnections",
      ],
      template: {
        value: "100",
        comment: [
          "Per-container ClickHouse connection pool ceilings. The ingest pool (used by",
          "the fan-in telemetry writer) inherits CLICKHOUSE_MAX_OPEN_CONNECTIONS when",
          "left empty.",
        ],
      },
    },
    {
      name: "CLICKHOUSE_INGEST_MAX_OPEN_CONNECTIONS",
      type: SettingType.Integer,
      description:
        "The connections to ClickHouse that writing telemetry may hold: CLICKHOUSE_MAX_OPEN_CONNECTIONS's number when unset.",
      min: 1,
      helm: [
        "app.clickhouseIngestMaxOpenConnections",
        "worker.clickhouseIngestMaxOpenConnections",
        "telemetryWriter.clickhouseIngestMaxOpenConnections",
      ],
      template: {
        value: "",
      },
    },
    {
      name: "CLICKHOUSE_COMPRESSION_REQUEST",
      type: SettingType.String,
      helm: null,
      template: {
        value: "",
        comment: [
          "How telemetry inserts go to ClickHouse. Empty: uncompressed, which suits the",
          "bundled ClickHouse on this host. Set CLICKHOUSE_COMPRESSION_REQUEST=true when",
          "CLICKHOUSE_HOST is another machine: inserts then go as gzip, or as zstd with",
          "CLICKHOUSE_INSERT_COMPRESSION=zstd, which ClickHouse spends less CPU on.",
        ],
      },
    },
    {
      name: "CLICKHOUSE_INSERT_COMPRESSION",
      type: SettingType.String,
      helm: null,
      template: {
        value: "",
      },
    },
    {
      name: "CLICKHOUSE_MAX_CONCURRENT_QUERIES",
      type: SettingType.String,
      readBy: [SettingReader.Datastore],
      template: {
        value: "",
        comment: [
          "Bundled ClickHouse server memory and concurrency limits (applied via from_env",
          "in Clickhouse/config.d/memory-and-concurrency.xml). Leave empty to use the",
          "active Compose stack's defaults (default: 10000 queries, 0.8 RAM ratio,",
          "512 MiB mark cache, 256 MiB index mark cache; reduced in",
          "docker-compose.low-ram.yml and raised in docker-compose.scale.yml). Its cap",
          "in bytes, CLICKHOUSE_MAX_SERVER_MEMORY_USAGE, is under Memory limits.",
        ],
      },
    },
    {
      name: "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO",
      type: SettingType.String,
      readBy: [SettingReader.Datastore, SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "CLICKHOUSE_MARK_CACHE_SIZE",
      type: SettingType.String,
      readBy: [SettingReader.Datastore],
      template: {
        value: "",
      },
    },
    {
      name: "CLICKHOUSE_INDEX_MARK_CACHE_SIZE",
      type: SettingType.String,
      readBy: [SettingReader.Datastore],
      template: {
        value: "",
      },
    },
    {
      name: "DATABASE_PORT",
      type: SettingType.Integer,
      defaultValue: "5432",
      helm: "externalPostgres.port",
      template: {
        value: "5432",
        isNewBlock: true,
        comment: ["Postgres DB Settings. "],
      },
    },
    {
      name: "DATABASE_USERNAME",
      type: SettingType.String,
      defaultValue: "postgres",
      isSecret: true,
      readBy: [SettingReader.App, SettingReader.Datastore],
      helm: "externalPostgres.username",
      template: {
        value: "postgres",
      },
    },
    {
      name: "DATABASE_NAME",
      type: SettingType.String,
      defaultValue: "oneuptimedb",
      readBy: [SettingReader.App, SettingReader.Datastore],
      helm: ["externalPostgres.database", "postgresql.auth.database"],
      template: {
        value: "oneuptimedb",
      },
    },
    {
      name: "DATABASE_HOST",
      type: SettingType.String,
      defaultValue: "postgres",
      helm: "externalPostgres.host",
      template: {
        value: "postgres",
      },
    },
    {
      name: "POSTGRES_VERSION",
      type: SettingType.String,
      description:
        "The bundled PostgreSQL's major version: npm start sets 17 for a new install, and npm run upgrade-postgres moves an older one's data to it.",
      helm: "postgresql.image.tag",
      readBy: [SettingReader.Compose, SettingReader.Scripts],
      restart: SettingRestart.Recreate,
      guide:
        "/docs/installation/docker-compose#move-postgresql-to-a-newer-major-version",
      template: {
        value: "17",
        isNewBlock: true,
        isCommentedOut: true,
        comment: [
          "The bundled PostgreSQL's major version, and the volume its data is in.",
          "npm start sets POSTGRES_VERSION=17 for a new install, before PostgreSQL",
          "first starts. An install without them runs 15 on the postgres volume, until",
          "npm run upgrade-postgres copies its data to PostgreSQL 17 on the postgres-17",
          "volume, sets both and keeps the old volume. Data belongs to the major",
          "version that made it, and PostgreSQL does not start on another's: never",
          "change these by hand on a volume that holds data. They stay comments here,",
          "as npm run update adds what this file sets to config.env.",
        ],
      },
    },
    {
      name: "POSTGRES_VOLUME",
      type: SettingType.String,
      description:
        "The Docker volume the bundled PostgreSQL keeps its data in: postgres, or postgres-17 once npm run upgrade-postgres has moved it.",
      readBy: [SettingReader.Compose, SettingReader.Scripts],
      restart: SettingRestart.Recreate,
      guide:
        "/docs/installation/docker-compose#move-postgresql-to-a-newer-major-version",
      template: {
        value: "postgres",
        isCommentedOut: true,
      },
    },
    {
      name: "POSTGRES_SHM_SIZE",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      helm: "postgresql.primary.shmVolume.sizeLimit",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Bundled PostgreSQL memory, shared-memory, and connection tuning. Leave empty",
          "to use the active Compose stack's defaults (default: shm 512m, 500",
          "connections, 256MB shared_buffers, 3GB effective_cache_size, 4MB work_mem,",
          "128MB maintenance/autovacuum_work_mem, 4 autovacuum workers; reduced in",
          "docker-compose.low-ram.yml and raised in docker-compose.scale.yml).",
        ],
      },
    },
    {
      name: "POSTGRES_MAX_CONNECTIONS",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "",
      },
    },
    {
      name: "POSTGRES_SHARED_BUFFERS",
      type: SettingType.String,
      readBy: [SettingReader.Compose, SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "POSTGRES_EFFECTIVE_CACHE_SIZE",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "",
      },
    },
    {
      name: "POSTGRES_WORK_MEM",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "",
      },
    },
    {
      name: "POSTGRES_MAINTENANCE_WORK_MEM",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "",
      },
    },
    {
      name: "POSTGRES_AUTOVACUUM_WORK_MEM",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "",
      },
    },
    {
      name: "POSTGRES_AUTOVACUUM_MAX_WORKERS",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "",
      },
    },
    {
      // OneUptime Health's check of PostgreSQL's own disk (#12766).
      name: "POSTGRES_VOLUME_SIZE_BYTES",
      type: SettingType.String,
      helm: [
        "postgresql.primary.persistence.size",
        "postgresOperator.cnpg.persistence.size",
        "externalPostgres.volumeSize",
      ],
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "The size of the disk PostgreSQL keeps its data on, in bytes or as 500G or",
          "500Gi, when that disk is its own: OneUptime Health then says how full it is,",
          "and Health > Capacity emails the master admins before it fills. Leave empty",
          "while PostgreSQL shares the server's disk, as the bundled one does: the",
          "ClickHouse disk check watches that disk already. Set it again when you grow",
          "the disk.",
        ],
      },
    },
    {
      name: "PGBOUNCER_BACKEND_HOST",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "The pgbouncer profile of the scale overlay (docker-compose.scale.yml): a",
          "PgBouncer the app reaches with DATABASE_HOST=pgbouncer and DATABASE_PORT=6432.",
          "Leave empty for its defaults: it pools onto postgres:5432 in transaction mode,",
          "takes up to 10000 clients, keeps a pool of 200 a database and at most 450",
          "connections to PostgreSQL, and one more for each server that runs background",
          "jobs, closes a connection idle for 600 seconds, and fails a query that waited",
          "30 seconds for one.",
        ],
      },
    },
    {
      name: "PGBOUNCER_BACKEND_PORT",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "",
      },
    },
    {
      name: "PGBOUNCER_POOL_MODE",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      helm: "pgbouncer.poolMode",
      template: {
        value: "",
      },
    },
    {
      name: "PGBOUNCER_MAX_CLIENT_CONN",
      type: SettingType.Integer,
      readBy: [SettingReader.Compose],
      helm: "pgbouncer.maxClientConn",
      template: {
        value: "",
      },
    },
    {
      name: "PGBOUNCER_DEFAULT_POOL_SIZE",
      type: SettingType.Integer,
      readBy: [SettingReader.Compose],
      helm: "pgbouncer.defaultPoolSize",
      template: {
        value: "",
      },
    },
    {
      name: "PGBOUNCER_MAX_DB_CONNECTIONS",
      type: SettingType.Integer,
      readBy: [SettingReader.Compose],
      helm: "pgbouncer.maxDbConnections",
      template: {
        value: "",
      },
    },
    {
      name: "PGBOUNCER_SERVER_IDLE_TIMEOUT",
      type: SettingType.Duration,
      readBy: [SettingReader.Compose],
      helm: "pgbouncer.serverIdleTimeoutSeconds",
      template: {
        value: "",
      },
    },
    {
      name: "PGBOUNCER_QUERY_WAIT_TIMEOUT",
      type: SettingType.Duration,
      readBy: [SettingReader.Compose],
      helm: "pgbouncer.queryWaitTimeoutSeconds",
      template: {
        value: "",
      },
    },
    {
      name: "DATABASE_SSL_REJECT_UNAUTHORIZED",
      type: SettingType.Boolean,
      /*
       * A new install checks it (#13107). Unset: worked out from the others
       * (#12856), as a deployment from before reads it.
       */
      description:
        "Whether PostgreSQL's certificate is checked. config.example.env sets it to true, and the Helm chart checks it on a new install. Unset, it is checked when TLS has no CA, certificate or key, and not when it has one, as before.",
      isSecret: false,
      // The chart sets it from verify, or rejectUnauthorized, its other name (#12856).
      helm: [
        "externalPostgres.ssl.verify",
        "externalPostgres.ssl.rejectUnauthorized",
      ],
      template: {
        value: "true",
        isNewBlock: true,
        comment: [
          "Used to connect to managed postgres providers.",
          "Fill only what your provider needs.",
          "DATABASE_SSL_ENABLED=true connects over TLS even with no CA, certificate or",
          "key. DATABASE_SSL_REJECT_UNAUTHORIZED=true checks the server's certificate:",
          "signed by the CA in DATABASE_SSL_CA (or, without one, a public CA) for",
          "DATABASE_HOST. false encrypts, but accepts any certificate: whoever can get",
          "between OneUptime and the database can pose as it.",
        ],
      },
    },
    {
      name: "DATABASE_SSL_CA",
      type: SettingType.String,
      isSecret: true,
      helm: "externalPostgres.ssl.ca",
      template: {
        value: "",
      },
    },
    {
      name: "DATABASE_SSL_KEY",
      type: SettingType.Secret,
      helm: "externalPostgres.ssl.key",
      template: {
        value: "",
      },
    },
    {
      name: "DATABASE_SSL_CERT",
      type: SettingType.String,
      isSecret: true,
      helm: "externalPostgres.ssl.cert",
      template: {
        value: "",
      },
    },
    // TLS with no CA, certificate or key (#12856).
    {
      name: "DATABASE_SSL_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "false",
      helm: "externalPostgres.ssl.enabled",
      template: {
        value: "",
      },
    },
    {
      name: "VALKEY_HOST",
      type: SettingType.String,
      helm: "externalValkey.host",
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "Cache settings. Empty runs single-node in-process cache and pub/sub (zero",
          "Valkey required). For multi-replica HA or scale worker profiles, start",
          "bundled Valkey (`COMPOSE_PROFILES=ha`) and set VALKEY_HOST=valkey, or point",
          "VALKEY_HOST at a managed Redis/Valkey.",
          "",
          "These were named REDIS_* until 13.0.0. The old names still work: the app",
          "falls back to them, the compose service still answers to the hostname `redis`,",
          "and `npm run update` will not overwrite them. Nothing to do on upgrade.",
        ],
      },
    },
    {
      name: "VALKEY_PORT",
      type: SettingType.Integer,
      helm: "externalValkey.port",
      template: {
        value: "6379",
      },
    },
    {
      name: "VALKEY_DB",
      type: SettingType.Integer,
      defaultValue: "0",
      min: 0,
      isAnyNumberForm: true,
      helm: "externalValkey.database",
      template: {
        value: "0",
      },
    },
    {
      name: "VALKEY_USERNAME",
      type: SettingType.String,
      isSecret: true,
      helm: "externalValkey.username",
      template: {
        value: "default",
      },
    },
    {
      name: "VALKEY_TLS_CA",
      type: SettingType.String,
      isSecret: true,
      helm: "externalValkey.tls.ca",
      template: {
        value: "",
      },
    },
    {
      name: "VALKEY_TLS_SENTINEL_MODE",
      type: SettingType.Boolean,
      defaultValue: "false",
      helm: "externalValkey.tls.sentinelMode",
      template: {
        value: "false",
      },
    },
    // TLS with no CA, the certificate checked against the public CAs (#12856).
    {
      name: "VALKEY_TLS_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "false",
      helm: "externalValkey.tls.enabled",
      template: {
        value: "",
        comment: [
          "true: TLS with no CA, the certificate checked against the public CAs.",
        ],
      },
    },
    {
      name: "CLICKHOUSE_BACKGROUND_MAX_BYTES_TO_READ",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_BACKGROUND_MAX_RESULT_ROWS",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_BACKGROUND_MAX_ROWS_TO_READ",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_CLUSTER_NAME",
      type: SettingType.String,
      defaultValue: "oneuptime",
    },
    {
      name: "CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS",
      type: SettingType.Integer,
      description:
        "How long an ON CLUSTER statement of the migrations waits for every ClickHouse host, in seconds (distributed_ddl_task_timeout): 0 queues it and answers at once, a negative number sets no limit on the server. Unset, ClickHouse's own 180.",
    },
    {
      name: "CLICKHOUSE_EXPORT_MAX_BYTES_TO_READ",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_EXPORT_MAX_RESULT_ROWS",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_EXPORT_MAX_ROWS_TO_READ",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_INTERACTIVE_MAX_BYTES_TO_READ",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_INTERACTIVE_MAX_RESULT_ROWS",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_INTERACTIVE_MAX_ROWS_TO_READ",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_IS_HOST_HTTPS",
      type: SettingType.Boolean,
      defaultValue: "false",
      helm: "externalClickhouse.isHostHttps",
    },
    {
      name: "CLICKHOUSE_KEEP_ALIVE_IDLE_SOCKET_TTL_MS",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_READ_HOST",
      type: SettingType.String,
      description:
        "A ClickHouse endpoint the server sends its reads to: dashboards, searches and the analytics API. Inserts, deletes, migrations, what acts on what it reads, and the reads of ClickHouse's own system tables still go to CLICKHOUSE_HOST. Unset, everything goes to CLICKHOUSE_HOST.",
      helm: "externalClickhouse.readReplica.host",
    },
    {
      name: "CLICKHOUSE_READ_MAX_BYTES_TO_READ",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_READ_MAX_RESULT_ROWS",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_READ_MAX_ROWS_TO_READ",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_READ_PASSWORD",
      type: SettingType.Secret,
      description:
        "The password of the user the reads go to CLICKHOUSE_READ_HOST as; unset, CLICKHOUSE_PASSWORD.",
      helm: "externalClickhouse.readReplica.password",
    },
    {
      name: "CLICKHOUSE_READ_PORT",
      type: SettingType.Integer,
      description: "The port of CLICKHOUSE_READ_HOST; unset, CLICKHOUSE_PORT.",
      helm: "externalClickhouse.readReplica.port",
    },
    {
      name: "CLICKHOUSE_READ_USER",
      type: SettingType.String,
      description: "CLICKHOUSE_READ_USERNAME's other name, which it wins over.",
      isSecret: true,
    },
    {
      name: "CLICKHOUSE_READ_USERNAME",
      type: SettingType.String,
      description:
        "The user the reads go to CLICKHOUSE_READ_HOST as; unset, CLICKHOUSE_USER.",
      isSecret: true,
      helm: "externalClickhouse.readReplica.username",
    },
    {
      name: "CLICKHOUSE_SHARDING_KEY",
      type: SettingType.String,
      isSecret: false,
    },
    {
      name: "CLICKHOUSE_SUGGESTION_MAX_BYTES_TO_READ",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_SUGGESTION_MAX_RESULT_ROWS",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_SUGGESTION_MAX_ROWS_TO_READ",
      type: SettingType.String,
    },
    {
      name: "CLICKHOUSE_TLS_CA",
      type: SettingType.String,
      isSecret: true,
      helm: "externalClickhouse.tls.ca",
    },
    {
      name: "CLICKHOUSE_TLS_CERT",
      type: SettingType.String,
      isSecret: true,
      helm: "externalClickhouse.tls.cert",
    },
    // TLS (HTTPS) with no CA, certificate or key (#12856).
    {
      name: "CLICKHOUSE_TLS_ENABLED",
      type: SettingType.Boolean,
      defaultValue: "false",
      helm: "externalClickhouse.tls.enabled",
    },
    {
      name: "CLICKHOUSE_TLS_KEY",
      type: SettingType.Secret,
      helm: "externalClickhouse.tls.key",
    },
    {
      name: "DATABASE_CONNECTION_MAX_LIFETIME_MS",
      type: SettingType.Duration,
      description:
        "How old a PostgreSQL connection the server uses may be before it is replaced; 0 keeps it.",
      defaultValue: "600000",
      min: 0,
    },
    {
      name: "DATABASE_CONNECTION_TIMEOUT_MS",
      type: SettingType.Duration,
      defaultValue: "5000",
      min: 1,
    },
    {
      name: "DATABASE_DIRECT_HOST",
      type: SettingType.String,
      description:
        "PostgreSQL's own address, when DATABASE_HOST is a connection pooler that hands out its connections by transaction: queue workers hear of new jobs there, on one connection a process, and migrations hold their locks there. Unset behind such a pooler, each job starts up to 10 seconds late, and the log says so. The PgBouncer that OneUptime brings needs none.",
      helm: "externalPostgres.direct.host",
    },
    {
      name: "DATABASE_DIRECT_PORT",
      type: SettingType.Integer,
      description:
        "The port of DATABASE_DIRECT_HOST; unset, 5432. Set alone, another port of DATABASE_HOST, such as the one a pooler hands out whole sessions on.",
      helm: "externalPostgres.direct.port",
    },
    {
      name: "DATABASE_DISABLE_JIT",
      type: SettingType.Boolean,
      description:
        "The server asks PostgreSQL for jit = off, so a short query does not pay to be compiled. false leaves PostgreSQL its own setting.",
      defaultValue: "true",
    },
    {
      name: "DATABASE_IDLE_IN_TRANSACTION_TIMEOUT_MS",
      type: SettingType.Duration,
      description:
        "How long a transaction of the server may sit idle before PostgreSQL ends its session (idle_in_transaction_session_timeout); 0, no limit.",
      defaultValue: "60000",
      min: 0,
    },
    {
      name: "DATABASE_IDLE_SESSION_TIMEOUT_MS",
      type: SettingType.Duration,
      description:
        "How long a connection of the server may sit idle before PostgreSQL closes it (idle_session_timeout, PostgreSQL 14 or later); keep it above DATABASE_IDLE_TIMEOUT_MS. The queue's listeners and the sessions that hold a job's lock keep theirs open. 0, no limit.",
      defaultValue: "300000",
      min: 0,
    },
    {
      name: "DATABASE_IDLE_TIMEOUT_MS",
      type: SettingType.Duration,
      description:
        "How long the server keeps a PostgreSQL connection it is not using; 0 keeps it.",
      defaultValue: "30000",
      min: 0,
    },
    {
      name: "DATABASE_KEEPALIVE_INITIAL_DELAY_MS",
      type: SettingType.Duration,
      description:
        "PostgreSQL probes a connection of the server once it has been idle this long (tcp_keepalives_idle, in whole seconds), so the session of a server that died is closed; 0 leaves it to the operating system. OneUptime notices a PostgreSQL that is gone by DATABASE_QUERY_TIMEOUT_MS.",
      defaultValue: "10000",
      min: 0,
    },
    {
      name: "DATABASE_LOCK_TIMEOUT_MS",
      type: SettingType.Duration,
      description:
        "How long a statement of the server waits for a lock before PostgreSQL gives up on it (lock_timeout); 0 waits as long as it takes.",
      defaultValue: "3000",
      min: 0,
    },
    {
      name: "DATABASE_MAX_OPEN_CONNECTIONS",
      type: SettingType.Integer,
      defaultValue: "50",
      min: 1,
    },
    {
      name: "DATABASE_MAX_QUEUE_JOB_CONNECTIONS",
      type: SettingType.Integer,
      description:
        "How many of its PostgreSQL connections a server's queue jobs hold at once, never more than DATABASE_MAX_OPEN_CONNECTIONS. Unset, what a fifth of the pool for requests and the probes' shares leave: 28 of 50. On a server that takes no ingress traffic (RECEIVES_INGRESS_TRAFFIC=false), the whole pool.",
      min: 1,
    },
    {
      name: "DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES",
      type: SettingType.Integer,
      description:
        "How long the migrations of an upgrade wait for the backup taken before them, in minutes, with the Enterprise Edition's backups set up.",
      defaultValue: "60",
      min: 1,
      helm: "migrate.preUpgradeBackup.timeoutMinutes",
    },
    {
      name: "DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS",
      type: SettingType.Duration,
      description:
        "How long a schema migration that ran out of DATABASE_MIGRATION_LOCK_TIMEOUT_MS keeps being tried again before the migrations fail; 0 never tries again.",
      defaultValue: "600000",
      min: 0,
    },
    {
      name: "DATABASE_MIGRATION_LOCK_TIMEOUT_MS",
      type: SettingType.Duration,
      description:
        "How long a statement of a schema migration waits for a lock before the migration rolls back and is tried again; 0 waits as long as it takes. Keep it below DATABASE_LOCK_TIMEOUT_MS, so the server's queries queued behind a migration are delayed, not failed.",
      defaultValue: "2000",
      min: 0,
    },
    {
      name: "DATABASE_MIGRATION_WAIT_TIMEOUT_MS",
      type: SettingType.Duration,
      defaultValue: "900000",
      min: 0,
      isAnyNumberForm: true,
    },
    {
      name: "DATABASE_QUERY_TIMEOUT_MS",
      type: SettingType.Duration,
      description:
        "How long OneUptime waits for PostgreSQL's answer to a query. Then it cancels the query and closes its connection, so a PostgreSQL that is gone without a word, as after a crash or a failover, holds nothing up for longer. DATABASE_STATEMENT_TIMEOUT_MS and 5 seconds when unset; 0 waits for ever.",
      min: 0,
    },
    {
      name: "DATABASE_READ_REPLICA_HOST",
      type: SettingType.String,
      description:
        "A read replica of DATABASE_HOST the API reads from: counts, and the pages and records of timelines, feeds and logs, while the replica is at most a second behind and no write of the last 5 seconds could be missed. Writes, and every other read, go to DATABASE_HOST. Unset, everything goes to DATABASE_HOST. With CloudNativePG running more than one instance, the chart sets it.",
      helm: "externalPostgres.readReplica.host",
    },
    {
      name: "DATABASE_READ_REPLICA_PASSWORD",
      type: SettingType.Secret,
      description:
        "The password of the user the reads go to DATABASE_READ_REPLICA_HOST as; unset, DATABASE_PASSWORD.",
    },
    {
      name: "DATABASE_READ_REPLICA_PORT",
      type: SettingType.Integer,
      description:
        "The port of DATABASE_READ_REPLICA_HOST; unset, DATABASE_PORT.",
      helm: "externalPostgres.readReplica.port",
    },
    {
      name: "DATABASE_READ_REPLICA_USERNAME",
      type: SettingType.String,
      description:
        "The user the reads go to DATABASE_READ_REPLICA_HOST as; unset, DATABASE_USERNAME.",
      isSecret: true,
    },
    {
      name: "DATABASE_SERVER_AUTO_ARCHIVE_DAYS",
      type: SettingType.Duration,
      description:
        "The days without word of a database that OneUptime found by itself, and that nobody changed, after which it is archived: at least 1.",
      defaultValue: "7",
    },
    {
      name: "DATABASE_SERVER_AUTO_CREATE_BUDGET",
      type: SettingType.Integer,
      description:
        "The databases telemetry and container discovery may add to a project on their own; databases added by hand and archived ones do not count. 0 adds none.",
      defaultValue: "500",
      min: 0,
    },
    {
      name: "DATABASE_SERVER_COLLECTOR_STALE_MINUTES",
      type: SettingType.Duration,
      description:
        "The minutes without word from a database's collector after which its Engine metrics read Disconnected: at least 10.",
      defaultValue: "15",
    },
    {
      name: "DATABASE_SERVER_MIN_CALLS",
      type: SettingType.Integer,
      description:
        "How many calls to a database the traces must show at one look before OneUptime adds it by itself: at least 1.",
      defaultValue: "10",
    },
    {
      name: "DATABASE_SLOW_QUERY_LOG_THRESHOLD_MS",
      type: SettingType.Duration,
      description:
        "A statement of the server slower than this is logged as a warning; 0 logs none.",
      defaultValue: "1000",
      min: 0,
    },
    {
      name: "DATABASE_STATEMENT_TIMEOUT_MS",
      type: SettingType.Duration,
      description:
        "How long one statement of the server may run before PostgreSQL cancels it (statement_timeout); 0 runs it as long as it takes. Migrations and backups run on connections of their own, without it.",
      defaultValue: "30000",
      min: 0,
    },
    {
      name: "REDIS_COMMAND_TIMEOUT_MS",
      type: SettingType.Duration,
      min: 0,
      replacedBy: "VALKEY_COMMAND_TIMEOUT_MS",
    },
    {
      name: "REDIS_CONNECT_TIMEOUT_MS",
      type: SettingType.Duration,
      min: 1,
      replacedBy: "VALKEY_CONNECT_TIMEOUT_MS",
    },
    {
      name: "REDIS_DB",
      type: SettingType.String,
      replacedBy: "VALKEY_DB",
    },
    {
      name: "REDIS_HOST",
      type: SettingType.String,
      replacedBy: "VALKEY_HOST",
    },
    {
      name: "REDIS_PASSWORD",
      type: SettingType.Secret,
      readBy: [SettingReader.App, SettingReader.Datastore],
      replacedBy: "VALKEY_PASSWORD",
    },
    {
      name: "REDIS_PORT",
      type: SettingType.String,
      replacedBy: "VALKEY_PORT",
    },
    {
      name: "REDIS_SENTINELS",
      type: SettingType.String,
    },
    {
      name: "REDIS_SENTINEL_NAME",
      type: SettingType.String,
    },
    {
      name: "REDIS_SENTINEL_PASSWORD",
      type: SettingType.Secret,
    },
    {
      name: "REDIS_SENTINEL_USERNAME",
      type: SettingType.String,
      isSecret: true,
    },
    {
      name: "REDIS_TLS_CA",
      type: SettingType.String,
      isSecret: true,
      replacedBy: "VALKEY_TLS_CA",
    },
    {
      name: "REDIS_TLS_CERT",
      type: SettingType.String,
      isSecret: true,
      replacedBy: "VALKEY_TLS_CERT",
    },
    {
      name: "REDIS_TLS_ENABLED",
      type: SettingType.String,
      replacedBy: "VALKEY_TLS_ENABLED",
    },
    {
      name: "REDIS_TLS_KEY",
      type: SettingType.Secret,
      replacedBy: "VALKEY_TLS_KEY",
    },
    {
      name: "REDIS_TLS_SENTINEL_MODE",
      type: SettingType.String,
      replacedBy: "VALKEY_TLS_SENTINEL_MODE",
    },
    {
      name: "REDIS_USERNAME",
      type: SettingType.String,
      isSecret: true,
      replacedBy: "VALKEY_USERNAME",
    },
    {
      name: "VALKEY_COMMAND_TIMEOUT_MS",
      type: SettingType.Duration,
      description:
        "How long a command to Valkey may take while Valkey is connected; 0, no limit. OneUptime does not wait for a Valkey it has no connection to.",
      defaultValue: "5000",
      min: 0,
    },
    {
      name: "VALKEY_CONNECT_TIMEOUT_MS",
      type: SettingType.Duration,
      description: "How long a connection to Valkey may take to open.",
      defaultValue: "10000",
      min: 1,
    },
    {
      name: "VALKEY_SENTINELS",
      type: SettingType.String,
    },
    {
      name: "VALKEY_SENTINEL_NAME",
      type: SettingType.String,
    },
    {
      name: "VALKEY_SENTINEL_PASSWORD",
      type: SettingType.Secret,
    },
    {
      name: "VALKEY_SENTINEL_PASSWORD_FILE",
      type: SettingType.String,
      isSecret: false,
    },
    {
      name: "VALKEY_SENTINEL_USERNAME",
      type: SettingType.String,
      isSecret: true,
    },
    {
      name: "VALKEY_TLS_CERT",
      type: SettingType.String,
      isSecret: true,
      helm: "externalValkey.tls.cert",
    },
    {
      name: "VALKEY_TLS_KEY",
      type: SettingType.Secret,
      helm: "externalValkey.tls.key",
    },
  ] as Array<SettingDefinition>,
};

export default DatastoresSettings;
