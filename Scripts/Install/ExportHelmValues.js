// `npm run export-helm-values`: the Helm chart's values for what config.env sets, to move a Docker Compose install to Kubernetes (#12898).

const fs = require("fs");
const path = require("path");
const {
  readSettings,
  isPlaceholderValue,
  isConfigValueUnused,
} = require("./ReplacePlaceholderSecrets");
const { KEEP_SETTING, oldDefaultsIn } = require("./ChangedDefaults");

/*
 * WHY
 *
 * Moving a Docker Compose install to the Helm chart
 * (https://oneuptime.com/docs/installation/move) means giving the chart what
 * config.env says: above all ENCRYPTION_SECRET, without which nothing the
 * restored database holds encrypted can be read (#12874), and the keys the
 * probe and the Runner sign in with. config.env names each setting one way and
 * the chart another, so they were copied across by hand, and what was missed
 * showed up after the move.
 *
 * WHAT IT DOES
 *
 *   npm run export-helm-values                      writes oneuptime-values.yaml
 *   npm run export-helm-values -- --output <file>   writes <file> instead
 *   npm run export-helm-values -- --force           replaces a file already there
 *
 * It reads config.env (ONEUPTIME_CONFIG_FILE names another file) by
 * WithConfig.sh's rules, as Docker Compose gets it, and config.example.env
 * beside it. A setting still at config.example.env's value is left to the
 * chart, whose defaults are sized for Kubernetes, except what the move must
 * keep: the address, the keys and the probe's name. Every other setting:
 *
 *   - goes to the chart value that sets it (SETTINGS below);
 *   - or, when the chart has no value of its own for it and OneUptime reads
 *     it, to extraEnv, the environment the chart gives every OneUptime
 *     service;
 *   - or is named in the list it prints of what it did not carry, with the
 *     reason. A setting config.example.env does not have is named there too.
 *
 * A PostgreSQL, ClickHouse or Valkey that is not the one Docker Compose runs
 * (DATABASE_HOST, CLICKHOUSE_HOST, VALKEY_HOST) goes to the chart's
 * externalPostgres, externalClickhouse or externalValkey, with the chart's own
 * turned off.
 *
 * A setting still at a default an older config.example.env shipped
 * (ChangedDefaults.js) was not chosen either, but it differs from today's
 * template, so it was carried as if it had been: VAPID_SUBJECT told the
 * push services on Kubernetes that OneUptime's support desk ran the server
 * again (#13082). One that npm run update moves on its own ("auto") is left
 * to the chart's default, which is the new one, and named with why;
 * one npm run update only names ("tell") is carried, and named with why,
 * for the operator to decide. One that ONEUPTIME_KEEP_OLD_DEFAULTS names,
 * or that npm run update changed before (the comment above it), is the
 * operator's, and carried as any other.
 *
 * The file holds the keys and passwords config.env holds, so it is written
 * readable by its owner only, and an existing file is not replaced without
 * --force. Tests/Ops/ExportHelmValues.test.js checks that every setting
 * config.example.env has is handled here, and renders the chart with what
 * this writes to check that each value reaches the pods.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const DEFAULT_OUTPUT = "oneuptime-values.yaml";
const MOVE_GUIDE = "https://oneuptime.com/docs/installation/move";

// Why a setting stays behind. Each names what to do instead.
const BACKUP_SETTING =
  "backup.sh and restore.sh read it, and they back up Docker Compose: on Kubernetes, back up as https://oneuptime.com/docs/installation/kubernetes#back-up-your-data says";
const COMPOSE_PORT =
  "a port Docker Compose publishes on this server: on Kubernetes, the chart's Service and your ingress decide the ports";
const COMPOSE_WIRING =
  "how Docker Compose's containers reach each other: the chart connects its own services";
const PROBE_TWO =
  "docker-compose.yml runs one probe, probe-1: if you also ran probe-2, add probes.two to the values (values.yaml shows its settings) with this setting";
const PROBE_METRICS =
  "the port a probe serves its metrics on, on this server's network: on the chart each probe pod serves them on metrics.prometheus.port, as the other pods do, while metrics.prometheus.enabled is on, which OPENTELEMETRY_PROMETHEUS_PORT carries";
const SCALE_OVERLAY =
  "a setting of Docker Compose's scale overlay: on the chart, worker.enabled, criticalWorker.enabled and telemetryWriter.enabled run those services apart (https://oneuptime.com/docs/installation/kubernetes)";
const POSTGRES_SERVER =
  "a setting of the PostgreSQL Docker Compose runs: the chart's own is configured in postgresql.primary.configuration";
const CLICKHOUSE_SERVER =
  "a setting of the ClickHouse Docker Compose runs: the chart's own is configured in clickhouse.configuration";
const CLICKHOUSE_PAGE =
  "it sets OneUptime Health's ClickHouse page once, when the server is new (#12783): from then on the page holds it, in the database the move restores, so change it there";
const OWN_POSTGRES =
  "the chart's PostgreSQL has its own, and the restore fills its database";
const OWN_CLICKHOUSE = "the chart's ClickHouse has its own";
const PROXY_PROTOCOL =
  "the load balancer in front of this server sends the PROXY protocol from addresses of its own: in front of the chart's gateway, turn it on with your cloud's annotation and set nginx.proxyProtocol.enabled and nginx.proxyProtocol.trustedAddresses, as \"Behind a load balancer that sends the PROXY protocol\" in the chart's docs/configuration.md says";
const OUTBOUND_PROXY =
  "the outbound proxy of this server's containers: on Kubernetes, set outboundProxy.httpsProxy, outboundProxy.httpProxy and outboundProxy.noProxy, or HTTPS_PROXY and HTTP_PROXY from a Secret in extraEnv to keep a password out of the pods' specs (\"Behind an outbound proxy\" in the chart's docs/configuration.md)";
const TRUSTED_CA_FILE =
  'a file on this server: give the chart the certificates it holds in ssl.trustedCaBundle.pem, or in a ConfigMap or Secret of yours (ssl.trustedCaBundle.existingConfigMap or existingSecret), as "Trust your own certificate authority" in the chart\'s docs/configuration.md says';
const OWN_CERTIFICATE_FILE =
  'a file on this server: give the chart the certificate and its key in a kubernetes.io/tls Secret of yours (kubectl create secret tls), and name it in ssl.certificate.existingSecret, as "Use your own certificate" in the chart\'s docs/configuration.md says';
const PROBE_RECEIVER =
  "a port probe-1 takes syslog, flow records or SNMP traps on, on this server's network: the chart's probes take them inside their pods, where a Service of yours decides how they are reached";
const OWN_VALKEY = "the chart's Valkey has its own";
const FOR_EXTERNAL =
  "only for a PostgreSQL that Docker Compose does not run, and DATABASE_HOST names the one it runs";
const SECRETS_ON_KUBERNETES =
  "https://oneuptime.com/docs/self-hosted/hardening#kubernetes";

/*
 * THE KEYS ONEUPTIME READS FROM A FILE (#12881)
 *
 * NAME_FILE in config.env has OneUptime read NAME from that file, at a path
 * inside Docker Compose's containers (a Docker secret's, say), which the
 * chart's pods do not have and this script does not read. So each NAME_FILE
 * is named, with what to do: give the chart what the file holds, or give the
 * pods the file. ENCRYPTION_SECRET and LETS_ENCRYPT_ACCOUNT_KEY are then the
 * file's alone (isConfigValueUnused): what config.env holds for them, empty
 * or a placeholder, is not the key OneUptime runs with, so it is not carried
 * either. The others other containers read from config.env as well, so it
 * keeps them, and they are carried as before. The list is
 * Common/Server/Utils/SecretFiles.ts's SECRETS_READ_FROM_FILES, and
 * DATABASE_PASSWORD, whose file the app reads for each connection
 * (Tests/Ops/ExportHelmValues.test.js keeps them the same).
 */
const SECRETS_READ_FROM_FILES = [
  "ENCRYPTION_SECRET",
  "ENCRYPTION_SECRET_PREVIOUS",
  "ONEUPTIME_SECRET",
  "REGISTER_PROBE_KEY",
  "CLICKHOUSE_PASSWORD",
  "VALKEY_PASSWORD",
  "VALKEY_SENTINEL_PASSWORD",
  "VALKEY_QUEUE_PASSWORD",
  "VALKEY_QUEUE_SENTINEL_PASSWORD",
  "GLOBAL_EMAIL_SMTP_PASSWORD",
  "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET",
  "GLOBAL_EMAIL_SENDGRID_API_KEY",
  "GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY",
  "GLOBAL_EMAIL_MAILGUN_API_KEY",
  "GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN",
  "GLOBAL_EMAIL_RESEND_API_KEY",
  "GLOBAL_TWILIO_AUTH_TOKEN",
  "VAPID_PRIVATE_KEY",
  "LETS_ENCRYPT_ACCOUNT_KEY",
  "DATABASE_PASSWORD",
];

// The NAME a NAME_FILE setting reads from a file, or null.
const secretOfFileSetting = (key) => {
  const match = /^(.+)_FILE$/.exec(key);

  return match && SECRETS_READ_FROM_FILES.indexOf(match[1]) !== -1
    ? match[1]
    : null;
};

/*
 * Values a setting can hold, and what the chart's value is made of. Each
 * returns { value } or { reason } (why the value cannot go to the chart).
 */
const asString = (text) => {
  return { value: text };
};

const asBoolean = (text) => {
  if (text === "true" || text === "false") {
    return { value: text === "true" };
  }

  return { reason: `"${text}" is neither true nor false` };
};

const asInteger = (text) => {
  if (/^-?[0-9]+$/.test(text)) {
    return { value: Number(text) };
  }

  return { reason: `"${text}" is not a whole number` };
};

const asNumber = (text) => {
  if (/^-?[0-9]+(\.[0-9]+)?$/.test(text)) {
    return { value: Number(text) };
  }

  return { reason: `"${text}" is not a number` };
};

// nginx's on and off (NGINX_HTTP2).
const asOnOff = (text) => {
  if (text === "on" || text === "off") {
    return { value: text === "on" };
  }

  return { reason: `"${text}" is neither on nor off` };
};

// Valkey's yes and no (VALKEY_APPEND_ONLY).
const asYesNo = (text) => {
  if (text === "yes" || text === "no") {
    return { value: text === "yes" };
  }

  return { reason: `"${text}" is neither yes nor no` };
};

/*
 * CUSTOM_DOMAIN_CERTIFICATES: letsencrypt, in any case, has OneUptime order
 * custom domains' certificates (ordersCustomDomainCertificatesFromLetsEncrypt
 * in EnvironmentConfig.ts), and any other value leaves them off, as the
 * chart's letsEncrypt.enabled does.
 */
const asLetsEncrypt = (text) => {
  return { value: text.trim().toLowerCase() === "letsencrypt" };
};

/*
 * A Docker size (shm_size: 512m, 1g) as the Kubernetes quantity of the same
 * size: Docker's k, m and g are powers of 1024, as Ki, Mi and Gi are.
 */
const asSize = (text) => {
  const match = /^([0-9]+)([kmg])?b?$/i.exec(text);

  if (!match) {
    return { reason: `"${text}" is not a size such as 512m or 1g` };
  }

  const unit = match[2]
    ? { k: "Ki", m: "Mi", g: "Gi" }[match[2].toLowerCase()]
    : "";

  return { value: match[1] + unit };
};

/*
 * A disk's size (POSTGRES_VOLUME_SIZE_BYTES, #12766): bytes, or a
 * quantity such as 500G or 500Gi, which the chart reads as config.env
 * does, so it is carried as it is written.
 */
const asDiskSize = (text) => {
  if (/^[0-9]+(\.[0-9]+)?(Ki|Mi|Gi|Ti|k|M|G|T)?$/.test(text)) {
    return { value: text };
  }

  return {
    reason: `"${text}" is not a size the chart reads, such as 500G, 500Gi or a number of bytes`,
  };
};

// The edition IS_ENTERPRISE_EDITION asks for, as the chart's image.type.
const asEdition = (text) => {
  if (text === "true" || text === "false") {
    return {
      value: text === "true" ? "enterprise-edition" : "community-edition",
    };
  }

  return { reason: `"${text}" is neither true nor false` };
};

/*
 * APP_TAG: the release Docker Compose pulls. The chart's version picks the
 * images, so only the edition goes across: an enterprise- tag is the
 * Enterprise Edition (MergeEnvTemplate.js).
 */
const asEditionOfTag = (text) => {
  if (/^enterprise-/.test(text)) {
    return { value: "enterprise-edition" };
  }

  return {
    reason:
      "the chart's version picks the images: install the chart at the version this server runs, or a newer one",
  };
};

/*
 * The setting each line of config.example.env holds, in its order:
 *
 *   path      the chart value (or values) it sets
 *   as        how its text becomes that value (asString when not given)
 *   always    carried even at config.example.env's value: the move keeps it
 *   extraEnv  the chart has no value for it, OneUptime reads it: extraEnv
 *   reason    why it is not carried
 *   store     a setting of PostgreSQL, ClickHouse or Valkey: `bundled` when
 *             config.env points at the one Docker Compose runs, `external`
 *             when at another (each a setting of its own, or a reason)
 *   also      chart values set with it
 *   orUnset   carried only into the values no setting before it filled
 *   fallback  older names Docker Compose reads when this one is empty
 */
const SETTINGS = {
  HOST: { path: "host", always: true },
  PROVISION_SSL: { path: "ssl.provision", as: asBoolean },
  SSL_CERTIFICATE_FILE: { reason: OWN_CERTIFICATE_FILE },
  SSL_CERTIFICATE_KEY_FILE: { reason: OWN_CERTIFICATE_FILE },
  HTTP_PROTOCOL: { path: "httpProtocol", always: true },
  HSTS_MAX_AGE_SECONDS: { extraEnv: true },
  LETS_ENCRYPT_NOTIFICATION_EMAIL: { path: "letsEncrypt.email" },
  LETS_ENCRYPT_ACCOUNT_KEY: { path: "letsEncrypt.accountKey" },
  ONEUPTIME_SECRET: { path: "oneuptimeSecret", always: true },
  REGISTER_PROBE_KEY: { path: "registerProbeKey", always: true },
  DATABASE_PASSWORD: {
    store: "postgres",
    always: true,
    bundled: { path: "postgresql.auth.postgresPassword" },
    external: { path: "externalPostgres.password" },
  },
  CLICKHOUSE_PASSWORD: {
    store: "clickhouse",
    always: true,
    bundled: { path: "clickhouse.auth.password" },
    external: { path: "externalClickhouse.password" },
  },
  VALKEY_PASSWORD: {
    store: "valkey",
    always: true,
    fallback: ["REDIS_PASSWORD"],
    bundled: { path: "valkey.auth.password" },
    external: { path: "externalValkey.password" },
  },
  ENCRYPTION_SECRET: { path: "encryptionSecret", always: true },
  GLOBAL_PROBE_1_KEY: { path: "probes.one.key", always: true },
  GLOBAL_PROBE_2_KEY: { reason: PROBE_TWO },
  ONEUPTIME_SETUP_TOKEN: {
    reason:
      "only the sign-up that creates a new server's admin uses it: the moved database has its accounts, and the chart keeps a token of its own",
  },
  ONEUPTIME_HTTP_PORT: { reason: COMPOSE_PORT },
  STATUS_PAGE_HTTPS_PORT: { reason: COMPOSE_PORT },
  ONEUPTIME_OTLP_GRPC_PORT: { reason: COMPOSE_PORT },
  TRUSTED_PROXY_HOPS: {
    reason:
      "it counts the proxies in front of this server, OneUptime's own included: count them again on Kubernetes, where an empty trustedProxyHops counts the chart's own gateway and ingress",
  },
  INGRESS_PROXY_PROTOCOL: { reason: PROXY_PROTOCOL },
  INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES: { reason: PROXY_PROTOCOL },
  TRUSTED_GEO_COUNTRY_HEADER: { path: "trustedGeoHeaders.country" },
  TRUSTED_GEO_REGION_HEADER: { path: "trustedGeoHeaders.region" },
  TRUSTED_GEO_CITY_HEADER: { path: "trustedGeoHeaders.city" },
  HTTPS_PROXY: { reason: OUTBOUND_PROXY },
  HTTP_PROXY: { reason: OUTBOUND_PROXY },
  NO_PROXY: { reason: OUTBOUND_PROXY },
  TRUSTED_CA_CERTIFICATES_FILE: { reason: TRUSTED_CA_FILE },
  STATUS_PAGE_CNAME_RECORD: { path: "statusPage.cnameRecord" },
  DASHBOARD_CNAME_RECORD: { path: "dashboard.cnameRecord" },
  CUSTOM_DOMAIN_CERTIFICATES: {
    path: "letsEncrypt.enabled",
    as: asLetsEncrypt,
  },
  CUSTOM_DOMAIN_CERTIFICATE_EMAILS: {
    path: "letsEncrypt.customDomainCertificateEmails",
    as: asBoolean,
  },
  APP_TAG: { path: "image.type", as: asEditionOfTag },
  IS_ENTERPRISE_EDITION: { path: "image.type", as: asEdition },
  // The same registry, with the images under the same names (#12978).
  IMAGE_REGISTRY: { path: "global.imageRegistry" },
  DATABASE_PUBLISHED_PORT: { reason: COMPOSE_PORT },
  DATABASE_BACKUP_DIRECTORY: { reason: BACKUP_SETTING },
  DATABASE_BACKUP_HOST: { reason: BACKUP_SETTING },
  DATABASE_BACKUP_PORT: { reason: BACKUP_SETTING },
  DATABASE_BACKUP_NAME: { reason: BACKUP_SETTING },
  DATABASE_BACKUP_USERNAME: { reason: BACKUP_SETTING },
  DATABASE_BACKUP_PASSWORD: { reason: BACKUP_SETTING },
  BACKUP_KEEP_DAYS: { reason: BACKUP_SETTING },
  BACKUP_SCHEDULE: { reason: BACKUP_SETTING },
  BACKUP_AT: { reason: BACKUP_SETTING },
  BACKUP_VERIFY: { reason: BACKUP_SETTING },
  BACKUP_OFFSITE_DESTINATION: { reason: BACKUP_SETTING },
  BACKUP_OFFSITE_ENDPOINT: { reason: BACKUP_SETTING },
  BACKUP_OFFSITE_REGION: { reason: BACKUP_SETTING },
  BACKUP_OFFSITE_ACCESS_KEY_ID: { reason: BACKUP_SETTING },
  BACKUP_OFFSITE_SECRET_ACCESS_KEY: { reason: BACKUP_SETTING },
  BACKUP_OFFSITE_SSH_KEY: { reason: BACKUP_SETTING },
  BACKUP_OFFSITE_INCLUDE_CONFIG: { reason: BACKUP_SETTING },
  BACKUP_OFFSITE_PASSPHRASE: { reason: BACKUP_SETTING },
  CLICKHOUSE_NATIVE_BACKUP: { reason: BACKUP_SETTING },
  CLICKHOUSE_BACKUP_DESTINATION: { reason: BACKUP_SETTING },
  DATABASE_RESTORE_HOST: { reason: BACKUP_SETTING },
  DATABASE_RESTORE_DIRECTORY: { reason: BACKUP_SETTING },
  DATABASE_RESTORE_PORT: { reason: BACKUP_SETTING },
  DATABASE_RESTORE_NAME: { reason: BACKUP_SETTING },
  DATABASE_RESTORE_USERNAME: { reason: BACKUP_SETTING },
  DATABASE_RESTORE_PASSWORD: { reason: BACKUP_SETTING },
  DATABASE_RESTORE_FILENAME: { reason: BACKUP_SETTING },
  DISABLE_UPDATE_CHECK: { path: "updateCheck.disabled", as: asBoolean },
  LATEST_RELEASE_CHECK_URL: { path: "updateCheck.url" },
  SECURITY_ADVISORIES_CHECK_URL: { path: "updateCheck.securityAdvisoriesUrl" },
  DISABLE_INSTANCE_CHECK_IN: {
    path: "instanceCheckIn.disabled",
    as: asBoolean,
  },
  SELF_HEARTBEAT_URL: { path: "selfMonitoring.heartbeatUrl" },
  DISABLE_TELEMETRY_FOR_APP: {
    path: [
      "app.disableTelemetryCollection",
      "worker.disableTelemetryCollection",
      "telemetryWriter.disableTelemetryCollection",
      "ingest.disableTelemetryCollection",
    ],
    as: asBoolean,
  },
  DISABLE_TELEMETRY_FOR_TEST_SERVER: {
    path: "testServer.disableTelemetryCollection",
    as: asBoolean,
  },
  DISABLE_TELEMETRY_FOR_PROBE: {
    path: "probes.one.disableTelemetryCollection",
    as: asBoolean,
  },
  DISABLE_TELEMETRY_FOR_INGRESS: {
    path: "nginx.disableTelemetryCollection",
    as: asBoolean,
  },
  DISABLE_TELEMETRY_FOR_RUNNER: {
    path: "globalRunner.disableTelemetryCollection",
    as: asBoolean,
  },
  // The chart sets these only for its own vLLM. Left out, the app deletes the
  // AI provider they made (SeedGlobalLlmProviderFromEnv).
  GLOBAL_LLM_PROVIDER_TYPE: { extraEnv: true },
  GLOBAL_LLM_PROVIDER_NAME: { extraEnv: true },
  GLOBAL_LLM_PROVIDER_DESCRIPTION: { extraEnv: true },
  GLOBAL_LLM_PROVIDER_BASE_URL: { extraEnv: true },
  GLOBAL_LLM_PROVIDER_MODEL_NAME: { extraEnv: true },
  GLOBAL_LLM_PROVIDER_FAST_MODEL_NAME: { extraEnv: true },
  GLOBAL_LLM_PROVIDER_API_KEY: { extraEnv: true },
  ENVIRONMENT: {
    reason:
      "a move runs OneUptime on Kubernetes as production: the chart's nodeEnvironment, production unless you set it, sets ENVIRONMENT there",
  },
  COMPOSE_PROJECT_NAME: {
    reason: "Docker Compose's name for this install's containers and volumes",
  },
  ONEUPTIME_COMPOSE_OVERLAY: {
    reason:
      "the overlay npm start adds to docker-compose.yml on this server (docker-compose.low-ram.yml): on Kubernetes, the chart's scale sizes the pods, and SERVER_PRODUCTS, which is carried, chooses the products",
  },
  ONEUPTIME_MEMORY_SIZED_FOR: {
    reason:
      "the memory npm start sized Docker's limits for on this server: on Kubernetes, the chart's scale and each service's resources size the pods",
  },
  DOCTOR_SCHEDULE: {
    reason:
      "how often npm start has npm run doctor check this server and report to OneUptime Health: on Kubernetes, the chart's doctor CronJob checks the cluster, as doctor.schedule says",
  },
  APP_NODE_MAX_HEAP_MB: { path: "app.nodeMaxHeapMb", as: asInteger },
  INGRESS_NODE_MAX_HEAP_MB: { path: "nginx.nodeMaxHeapMb", as: asInteger },
  GLOBAL_PROBE_1_NODE_MAX_HEAP_MB: {
    path: "probes.one.nodeMaxHeapMb",
    as: asInteger,
  },
  GLOBAL_PROBE_2_NODE_MAX_HEAP_MB: { reason: PROBE_TWO },
  GLOBAL_RUNNER_NODE_MAX_HEAP_MB: {
    path: "globalRunner.nodeMaxHeapMb",
    as: asInteger,
  },
  WORKER_NODE_MAX_HEAP_MB: { path: "worker.nodeMaxHeapMb", as: asInteger },
  CRITICAL_WORKER_NODE_MAX_HEAP_MB: {
    path: "criticalWorker.nodeMaxHeapMb",
    as: asInteger,
  },
  TELEMETRY_WRITER_NODE_MAX_HEAP_MB: {
    path: "telemetryWriter.nodeMaxHeapMb",
    as: asInteger,
  },
  GLOBAL_PROBE_1_MEMORY_LIMIT: {
    reason:
      "Docker's memory limit for probe-1: on Kubernetes, give the probe its memory in probes.one.resources",
  },
  CLICKHOUSE_MAX_SERVER_MEMORY_USAGE: { reason: CLICKHOUSE_SERVER },
  VALKEY_MAX_MEMORY: {
    store: "valkey",
    bundled: { path: "valkey.maxmemory" },
    external: { reason: "a setting of the Valkey Docker Compose runs" },
  },
  SCALE_VALKEY_MAX_MEMORY: { reason: SCALE_OVERLAY },
  VALKEY_APPEND_ONLY: {
    store: "valkey",
    bundled: { path: "valkey.master.persistence.enabled", as: asYesNo },
    external: { reason: "a setting of the Valkey Docker Compose runs" },
  },
  CLICKHOUSE_USER: {
    store: "clickhouse",
    bundled: { reason: OWN_CLICKHOUSE },
    external: { path: "externalClickhouse.username", always: true },
  },
  CLICKHOUSE_DATABASE: {
    store: "clickhouse",
    bundled: { reason: OWN_CLICKHOUSE },
    external: { path: "externalClickhouse.database", always: true },
  },
  CLICKHOUSE_HOST: {
    store: "clickhouse",
    bundled: { reason: OWN_CLICKHOUSE },
    external: { path: "externalClickhouse.host", always: true },
  },
  CLICKHOUSE_PORT: {
    store: "clickhouse",
    bundled: { reason: OWN_CLICKHOUSE },
    external: {
      path: "externalClickhouse.port",
      as: asInteger,
      always: true,
    },
  },
  CLICKHOUSE_MAX_OPEN_CONNECTIONS: {
    path: [
      "app.clickhouseMaxOpenConnections",
      "worker.clickhouseMaxOpenConnections",
      "telemetryWriter.clickhouseMaxOpenConnections",
    ],
    as: asInteger,
  },
  CLICKHOUSE_INGEST_MAX_OPEN_CONNECTIONS: {
    path: [
      "app.clickhouseIngestMaxOpenConnections",
      "worker.clickhouseIngestMaxOpenConnections",
      "telemetryWriter.clickhouseIngestMaxOpenConnections",
    ],
    as: asInteger,
  },
  CLICKHOUSE_COMPRESSION_REQUEST: { extraEnv: true },
  CLICKHOUSE_INSERT_COMPRESSION: { extraEnv: true },
  CLICKHOUSE_MAX_CONCURRENT_QUERIES: { reason: CLICKHOUSE_SERVER },
  CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO: { reason: CLICKHOUSE_SERVER },
  CLICKHOUSE_MARK_CACHE_SIZE: { reason: CLICKHOUSE_SERVER },
  CLICKHOUSE_INDEX_MARK_CACHE_SIZE: { reason: CLICKHOUSE_SERVER },
  CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED: { reason: CLICKHOUSE_PAGE },
  CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT: {
    reason: CLICKHOUSE_PAGE,
  },
  CLICKHOUSE_DATA_PRUNING_ENABLED: { reason: CLICKHOUSE_PAGE },
  CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT: { reason: CLICKHOUSE_PAGE },
  CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT: { reason: CLICKHOUSE_PAGE },
  DATABASE_PORT: {
    store: "postgres",
    bundled: { reason: OWN_POSTGRES },
    external: { path: "externalPostgres.port", as: asInteger, always: true },
  },
  DATABASE_USERNAME: {
    store: "postgres",
    bundled: { reason: OWN_POSTGRES },
    external: { path: "externalPostgres.username", always: true },
  },
  DATABASE_NAME: {
    store: "postgres",
    bundled: { path: "postgresql.auth.database" },
    external: { path: "externalPostgres.database", always: true },
  },
  DATABASE_HOST: {
    store: "postgres",
    bundled: { reason: OWN_POSTGRES },
    external: { path: "externalPostgres.host", always: true },
  },
  POSTGRES_SHM_SIZE: {
    store: "postgres",
    bundled: { path: "postgresql.primary.shmVolume.sizeLimit", as: asSize },
    external: { reason: POSTGRES_SERVER },
  },
  POSTGRES_MAX_CONNECTIONS: { reason: POSTGRES_SERVER },
  POSTGRES_SHARED_BUFFERS: { reason: POSTGRES_SERVER },
  POSTGRES_EFFECTIVE_CACHE_SIZE: { reason: POSTGRES_SERVER },
  POSTGRES_WORK_MEM: { reason: POSTGRES_SERVER },
  POSTGRES_MAINTENANCE_WORK_MEM: { reason: POSTGRES_SERVER },
  POSTGRES_AUTOVACUUM_WORK_MEM: { reason: POSTGRES_SERVER },
  POSTGRES_AUTOVACUUM_MAX_WORKERS: { reason: POSTGRES_SERVER },
  // The size of PostgreSQL's disk, for OneUptime Health (#12766).
  POSTGRES_VOLUME_SIZE_BYTES: {
    store: "postgres",
    bundled: {
      reason:
        "the size of the disk Docker Compose's PostgreSQL keeps its data on: the chart tells OneUptime the size of its own PostgreSQL's volume, postgresql.primary.persistence.size",
    },
    external: { path: "externalPostgres.volumeSize", as: asDiskSize },
  },
  // Read where DATABASE_HOST=pgbouncer, to find the PostgreSQL behind it.
  PGBOUNCER_BACKEND_HOST: {
    reason:
      "the PostgreSQL Docker Compose's PgBouncer connects to: the chart's PgBouncer connects to the chart's database",
  },
  PGBOUNCER_BACKEND_PORT: {
    reason:
      "the PostgreSQL Docker Compose's PgBouncer connects to: the chart's PgBouncer connects to the chart's database",
  },
  PGBOUNCER_POOL_MODE: { path: "pgbouncer.poolMode" },
  PGBOUNCER_MAX_CLIENT_CONN: { path: "pgbouncer.maxClientConn", as: asInteger },
  PGBOUNCER_DEFAULT_POOL_SIZE: {
    path: "pgbouncer.defaultPoolSize",
    as: asInteger,
  },
  PGBOUNCER_MAX_DB_CONNECTIONS: {
    path: "pgbouncer.maxDbConnections",
    as: asInteger,
  },
  PGBOUNCER_SERVER_IDLE_TIMEOUT: {
    path: "pgbouncer.serverIdleTimeoutSeconds",
    as: asInteger,
  },
  PGBOUNCER_QUERY_WAIT_TIMEOUT: {
    path: "pgbouncer.queryWaitTimeoutSeconds",
    as: asInteger,
  },
  /*
   * The chart sets it from externalPostgres.ssl.verify (#12856): in extraEnv
   * the pods would have it twice, and the chart's own could say otherwise.
   * Carried at config.example.env's value too: left empty with a CA, the
   * chart checks the certificate on a new helm install only, and not under
   * helm template (#13107), where config.env says what this install does.
   */
  DATABASE_SSL_REJECT_UNAUTHORIZED: {
    store: "postgres",
    bundled: { reason: FOR_EXTERNAL },
    external: {
      path: "externalPostgres.ssl.verify",
      as: asBoolean,
      always: true,
    },
  },
  DATABASE_SSL_CA: {
    store: "postgres",
    bundled: { reason: FOR_EXTERNAL },
    external: {
      path: "externalPostgres.ssl.ca",
      also: { "externalPostgres.ssl.enabled": true },
    },
  },
  DATABASE_SSL_KEY: {
    store: "postgres",
    bundled: { reason: FOR_EXTERNAL },
    external: {
      path: "externalPostgres.ssl.key",
      also: { "externalPostgres.ssl.enabled": true },
    },
  },
  DATABASE_SSL_CERT: {
    store: "postgres",
    bundled: { reason: FOR_EXTERNAL },
    external: {
      path: "externalPostgres.ssl.cert",
      also: { "externalPostgres.ssl.enabled": true },
    },
  },
  // TLS with no CA, certificate or key (#12856).
  DATABASE_SSL_ENABLED: {
    store: "postgres",
    bundled: { reason: FOR_EXTERNAL },
    external: { path: "externalPostgres.ssl.enabled", as: asBoolean },
  },
  VALKEY_HOST: {
    store: "valkey",
    fallback: ["REDIS_HOST"],
    bundled: { reason: OWN_VALKEY },
    external: { path: "externalValkey.host", always: true },
  },
  VALKEY_PORT: {
    store: "valkey",
    fallback: ["REDIS_PORT"],
    bundled: { reason: OWN_VALKEY },
    external: { path: "externalValkey.port", as: asInteger, always: true },
  },
  VALKEY_DB: {
    store: "valkey",
    fallback: ["REDIS_DB"],
    bundled: { reason: OWN_VALKEY },
    external: {
      path: "externalValkey.database",
      as: asInteger,
      always: true,
    },
  },
  VALKEY_USERNAME: {
    store: "valkey",
    fallback: ["REDIS_USERNAME"],
    bundled: { reason: OWN_VALKEY },
    external: { path: "externalValkey.username", always: true },
  },
  VALKEY_IP_FAMILY: {
    store: "valkey",
    fallback: ["REDIS_IP_FAMILY"],
    bundled: { reason: OWN_VALKEY },
    external: { path: "externalValkey.ipFamily" },
  },
  VALKEY_TLS_CA: {
    store: "valkey",
    fallback: ["REDIS_TLS_CA"],
    bundled: { reason: OWN_VALKEY },
    external: {
      path: "externalValkey.tls.ca",
      also: { "externalValkey.tls.enabled": true },
    },
  },
  VALKEY_TLS_SENTINEL_MODE: {
    store: "valkey",
    fallback: ["REDIS_TLS_SENTINEL_MODE"],
    bundled: { reason: OWN_VALKEY },
    external: { path: "externalValkey.tls.sentinelMode", as: asBoolean },
  },
  // TLS with no CA, certificate or key (#12856).
  VALKEY_TLS_ENABLED: {
    store: "valkey",
    fallback: ["REDIS_TLS_ENABLED"],
    bundled: { reason: OWN_VALKEY },
    external: { path: "externalValkey.tls.enabled", as: asBoolean },
  },
  SERVER_APP_HOSTNAME: { reason: COMPOSE_WIRING },
  APP_PORT: { reason: COMPOSE_WIRING },
  TEST_SERVER_PORT: { reason: COMPOSE_WIRING },
  HOME_PORT: { reason: COMPOSE_WIRING },
  NGINX_LISTEN_ADDRESS: { path: "nginx.listenAddress" },
  NGINX_LISTEN_OPTIONS: { path: "nginx.listenOptions" },
  NGINX_HTTP2: { path: "nginx.http2", as: asOnOff },
  NGINX_SSL_PROTOCOLS: { path: "nginx.sslProtocols" },
  NGINX_SSL_ECDH_CURVE: { path: "nginx.sslEcdhCurve" },
  NGINX_WORKER_PROCESSES: {
    reason: "the chart has no setting for nginx's worker processes",
  },
  NGINX_UPSTREAM_KEEPALIVE: {
    path: "nginx.upstreamKeepalive.enabled",
    as: asBoolean,
  },
  NGINX_UPSTREAM_KEEPALIVE_CONNECTIONS: {
    path: "nginx.upstreamKeepalive.connections",
    as: asInteger,
  },
  NGINX_STATUS_PAGE_PROXY_CACHE: {
    path: "nginx.statusPageProxyCache.enabled",
    as: asBoolean,
  },
  NGINX_EDGE_RATE_LIMIT: { path: "nginx.edgeRateLimit.enabled", as: asBoolean },
  NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND: {
    path: "nginx.edgeRateLimit.requestsPerSecond",
    as: asInteger,
  },
  NGINX_EDGE_RATE_LIMIT_BURST: {
    path: "nginx.edgeRateLimit.burst",
    as: asInteger,
  },
  // The probe keeps its name: it renames its row to the name it registers with.
  GLOBAL_PROBE_1_NAME: { path: "probes.one.name", always: true },
  GLOBAL_PROBE_1_DESCRIPTION: { path: "probes.one.description", always: true },
  GLOBAL_PROBE_1_MONITORING_WORKERS: {
    path: "probes.one.monitoringWorkers",
    as: asInteger,
  },
  GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT: {
    path: "probes.one.monitorFetchLimit",
    as: asInteger,
  },
  GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY: {
    path: "probes.one.networkDevicePollConcurrency",
    as: asInteger,
  },
  GLOBAL_PROBE_1_SNMP_GET_CHUNK_SIZE: {
    path: "probes.one.snmpGetChunkSize",
    as: asInteger,
  },
  GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED: { reason: PROBE_RECEIVER },
  GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT: { reason: PROBE_RECEIVER },
  GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED: { reason: PROBE_RECEIVER },
  GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT: { reason: PROBE_RECEIVER },
  GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT: { reason: PROBE_RECEIVER },
  GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT: { reason: PROBE_RECEIVER },
  GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED: { reason: PROBE_RECEIVER },
  GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT: { reason: PROBE_RECEIVER },
  GLOBAL_PROBE_1_ONEUPTIME_URL: {
    reason:
      "where probe-1 reaches OneUptime: the chart's probes reach it inside the cluster",
  },
  GLOBAL_PROBE_1_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS: {
    path: "probes.one.syntheticMonitorScriptTimeoutInMs",
    as: asInteger,
  },
  GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY: {
    path: "probes.one.syntheticMonitorMaxConcurrency",
    as: asInteger,
  },
  GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES: {
    path: "probes.one.syntheticMonitorMaxProcessTreeRssBytes",
    as: asInteger,
  },
  GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_DISK_BYTES: {
    path: "probes.one.syntheticMonitorMaxDiskBytes",
    as: asInteger,
  },
  GLOBAL_PROBE_1_SHM_SIZE: {
    path: "probes.one.syntheticMonitorSharedMemorySizeLimit",
    as: asSize,
  },
  GLOBAL_PROBE_1_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS: {
    path: "probes.one.customCodeMonitorScriptTimeoutInMs",
    as: asInteger,
  },
  GLOBAL_PROBE_1_PORT: { reason: COMPOSE_WIRING },
  GLOBAL_PROBE_1_HTTP_PROXY_URL: { path: "probes.one.proxy.httpProxyUrl" },
  GLOBAL_PROBE_1_HTTPS_PROXY_URL: { path: "probes.one.proxy.httpsProxyUrl" },
  GLOBAL_PROBE_1_NO_PROXY: { path: "probes.one.proxy.noProxy" },
  // Docker Compose's proxy for both, where those two are empty.
  GLOBAL_PROBE_1_PROXY_URL: {
    path: ["probes.one.proxy.httpProxyUrl", "probes.one.proxy.httpsProxyUrl"],
    orUnset: true,
  },
  GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE: {
    path: "probes.one.holdResultsWhenOffline",
    as: asBoolean,
  },
  GLOBAL_PROBE_1_SEND_RECENT_LOGS: {
    path: "probes.one.sendRecentLogs",
    as: asBoolean,
  },
  GLOBAL_PROBE_2_NAME: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_DESCRIPTION: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_MONITORING_WORKERS: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_MONITOR_FETCH_LIMIT: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_SNMP_GET_CHUNK_SIZE: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_SYSLOG_RECEIVER_ENABLED: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_SYSLOG_RECEIVER_PORT: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_NETFLOW_RECEIVER_ENABLED: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_NETFLOW_RECEIVER_PORT: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_IPFIX_RECEIVER_PORT: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_SFLOW_RECEIVER_PORT: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_SNMP_TRAP_RECEIVER_ENABLED: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_SNMP_TRAP_RECEIVER_PORT: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_ONEUPTIME_URL: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES: {
    reason: PROBE_TWO,
  },
  GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_DISK_BYTES: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_SHM_SIZE: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS: {
    reason: PROBE_TWO,
  },
  GLOBAL_PROBE_2_PORT: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_HTTP_PROXY_URL: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_HTTPS_PROXY_URL: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_NO_PROXY: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_PROXY_URL: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE: { reason: PROBE_TWO },
  GLOBAL_PROBE_2_SEND_RECENT_LOGS: { reason: PROBE_TWO },
  GLOBAL_RUNNER_KEY: { path: "globalRunner.key", always: true },
  GLOBAL_RUNNER_REPLICAS: { path: "globalRunner.replicaCount", as: asInteger },
  GLOBAL_RUNNER_CONCURRENCY: {
    path: "globalRunner.concurrency",
    as: asInteger,
  },
  GLOBAL_RUNNER_PORT: { reason: COMPOSE_WIRING },
  GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY: {
    path: "globalRunner.codeFixGitHubOnly",
    as: asBoolean,
  },
  DISABLE_SIGNUP: { path: "disableSignup", as: asBoolean },
  ONEUPTIME_FIRST_ADMIN_EMAIL: {
    reason:
      "it creates a new server's admin account: the moved database has its accounts",
  },
  ONEUPTIME_FIRST_ADMIN_PASSWORD: {
    reason:
      "it creates a new server's admin account: the moved database has its accounts",
  },
  ONEUPTIME_FIRST_ADMIN_NAME: {
    reason:
      "it creates a new server's admin account: the moved database has its accounts",
  },
  CAPTCHA_ENABLED: { path: "captcha.enabled", as: asBoolean },
  CAPTCHA_SITE_KEY: { path: "captcha.siteKey" },
  CAPTCHA_SECRET_KEY: { path: "captcha.secretKey" },
  MICROSOFT_SIGN_IN_CLIENT_ID: { path: "microsoftSignInApp.clientId" },
  MICROSOFT_SIGN_IN_CLIENT_SECRET: { path: "microsoftSignInApp.clientSecret" },
  GOOGLE_SIGN_IN_CLIENT_ID: { path: "googleSignInApp.clientId" },
  GOOGLE_SIGN_IN_CLIENT_SECRET: { path: "googleSignInApp.clientSecret" },
  DISABLE_AUTOMATIC_INCIDENT_CREATION: {
    path: "incidents.disableAutomaticCreation",
    as: asBoolean,
  },
  DISABLE_AUTOMATIC_ALERT_CREATION: {
    path: "alerts.disableAutomaticCreation",
    as: asBoolean,
  },
  DISABLE_TELEMETRY_INGESTION: {
    path: "telemetry.disableIngestion",
    as: asBoolean,
  },
  TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT: {
    path: "telemetry.projectQueueLimit",
    as: asInteger,
  },
  TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT: {
    path: "telemetry.valkeyMemoryLimitPercent",
    as: asInteger,
  },
  SERVER_PRODUCTS: { path: "products.onThisServer" },
  HELP_AND_SUPPORT_SUPPORT_EMAIL: { path: "helpAndSupport.supportEmail" },
  HELP_AND_SUPPORT_CHAT: { path: "helpAndSupport.chat" },
  HELP_AND_SUPPORT_REQUEST_DEMO: { path: "helpAndSupport.requestDemo" },
  HELP_AND_SUPPORT_GIVE_FEEDBACK: { path: "helpAndSupport.giveFeedback" },
  HELP_AND_SUPPORT_HELP_LINK: { path: "helpAndSupport.helpLink" },
  HELP_AND_SUPPORT_GITHUB: { path: "helpAndSupport.gitHub" },
  HELP_AND_SUPPORT_MOBILE_APP: { path: "helpAndSupport.mobileApp" },
  HELP_AND_SUPPORT_INVITE_MESSAGE: { path: "helpAndSupport.inviteMessage" },
  DISABLE_ON_CALL_CALENDAR_FEED: {
    path: "onCallCalendarFeed.disabled",
    as: asBoolean,
  },
  ON_CALL_CALENDAR_FEED_RATE_LIMIT_WINDOW_SECONDS: {
    path: "onCallCalendarFeed.rateLimit.windowSeconds",
    as: asInteger,
  },
  ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW: {
    path: "onCallCalendarFeed.rateLimit.perTokenPerWindow",
    as: asInteger,
  },
  ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_IP_PER_WINDOW: {
    path: "onCallCalendarFeed.rateLimit.perIpPerWindow",
    as: asInteger,
  },
  DISABLE_MCP_OAUTH: { path: "mcpOAuth.disabled", as: asBoolean },
  DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS: {
    path: "mcpOAuth.disableClientIdMetadataDocuments",
    as: asBoolean,
  },
  EXTERNAL_MCP_CONNECT_TIMEOUT_MS: {
    path: "externalMcp.connectTimeoutInMs",
    as: asInteger,
  },
  EXTERNAL_MCP_LIST_TIMEOUT_MS: {
    path: "externalMcp.listTimeoutInMs",
    as: asInteger,
  },
  EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS: {
    path: "externalMcp.toolCallTimeoutInMs",
    as: asInteger,
  },
  SOURCE_MAP_MAX_MAPS_PER_RELEASE: {
    path: "sourceMaps.maxMapsPerRelease",
    as: asInteger,
  },
  SOURCE_MAP_MAX_FILES_PER_REQUEST: {
    path: "sourceMaps.maxFilesPerRequest",
    as: asInteger,
  },
  SOURCE_MAP_MAX_FILE_SIZE_BYTES: {
    path: "sourceMaps.maxFileSizeBytes",
    as: asInteger,
  },
  SOURCE_MAP_MAX_BYTES_PER_RESOLVE: {
    path: "sourceMaps.maxBytesPerResolve",
    as: asInteger,
  },
  SOURCE_MAP_RETENTION_DAYS: {
    path: "sourceMaps.retentionDays",
    as: asInteger,
  },
  REQUEST_BODY_MAX_BYTES: { extraEnv: true },
  REQUEST_BODY_MAX_JSON_VALUES: { extraEnv: true },
  WORKFLOW_SCRIPT_TIMEOUT_IN_MS: {
    path: "script.workflowScriptTimeoutInMs",
    as: asInteger,
  },
  WORKFLOW_TIMEOUT_IN_MS: { path: "script.workflowTimeoutInMs", as: asInteger },
  ALLOW_PRIVATE_NETWORK_WEBHOOKS: {
    path: "webhooks.allowPrivateNetwork",
    as: asBoolean,
  },
  PRIVATE_NETWORK_WEBHOOK_ALLOWLIST: {
    path: "webhooks.privateNetworkAllowlist",
  },
  DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES: {
    path: "outboundConnections.blockPrivateNetwork",
    as: asBoolean,
  },
  PROBE_ALLOW_PRIVATE_NETWORK_MONITORS: {
    path: "probes.one.allowPrivateNetworkMonitors",
    as: asBoolean,
  },
  // Another ACME server, and HOST's name proved over DNS (#12984).
  ACME_DIRECTORY_URL: { path: "ssl.acme.directoryUrl" },
  ACME_EAB_KID: { path: "ssl.acme.externalAccountBinding.keyId" },
  ACME_EAB_HMAC_KEY: { path: "ssl.acme.externalAccountBinding.hmacKey" },
  ACME_DNS_PROVIDER: { path: "ssl.acme.dns01.provider" },
  ACME_DNS_CLOUDFLARE_API_TOKEN: {
    path: "ssl.acme.dns01.cloudflare.apiToken",
  },
  ACME_DNS_ROUTE53_ACCESS_KEY_ID: {
    path: "ssl.acme.dns01.route53.accessKeyId",
  },
  ACME_DNS_ROUTE53_SECRET_ACCESS_KEY: {
    path: "ssl.acme.dns01.route53.secretAccessKey",
  },
  ACME_DNS_ROUTE53_HOSTED_ZONE_ID: {
    path: "ssl.acme.dns01.route53.hostedZoneId",
  },
  // clamav is the ClamAV Docker Compose runs (COMPOSE_PROFILES=clamav): the
  // chart runs its own. Any other host is a clamd of your own.
  CLAMAV_HOST: { clamav: true },
  CLAMAV_PORT: { path: "clamav.port", as: asInteger },
  CLAMAV_PRIVATE_MIRROR: { path: "clamav.privateMirror" },
  CLAMAV_DISABLE_FRESHCLAM: { path: "clamav.disableFreshclam", as: asBoolean },
  VAPID_PUBLIC_KEY: { path: "vapid.publicKey" },
  VAPID_PRIVATE_KEY: { path: "vapid.privateKey" },
  VAPID_SUBJECT: { path: "vapid.subject" },
  EXPO_ACCESS_TOKEN: { path: "expo.accessToken" },
  PUSH_NOTIFICATION_RELAY_URL: { path: "pushNotification.relayUrl" },
  PUSH_NOTIFICATION_RELAY_SERVER_ENABLED: {
    path: "pushNotification.relayServerEnabled",
    as: asBoolean,
  },
  GLOBAL_TWILIO_ACCOUNT_SID: { path: "twilio.accountSid" },
  GLOBAL_TWILIO_AUTH_TOKEN: { path: "twilio.authToken" },
  GLOBAL_TWILIO_USED_FOR: { path: "twilio.usedFor" },
  GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER: { path: "twilio.primaryPhoneNumber" },
  GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS: {
    path: "twilio.secondaryPhoneNumbers",
  },
  GLOBAL_TWILIO_SMS_PHONE_NUMBERS: { path: "twilio.smsPhoneNumbers" },
  GLOBAL_TWILIO_CALL_VOICE: { path: "twilio.callVoice" },
  GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE: {
    path: "twilio.letProjectsChooseCallVoice",
    as: asBoolean,
  },
  GLOBAL_SMS_PROVIDER: { path: "smsProvider.provider" },
  GLOBAL_SMS_PROVIDER_CONFIG_JSON: { path: "smsProvider.configJson" },
  GLOBAL_SMS_PROVIDER_SECRETS_JSON: { path: "smsProvider.secretsJson" },
  GLOBAL_CALL_PROVIDER: { path: "callProvider.provider" },
  GLOBAL_CALL_PROVIDER_CONFIG_JSON: { path: "callProvider.configJson" },
  GLOBAL_CALL_PROVIDER_SECRETS_JSON: { path: "callProvider.secretsJson" },
  GLOBAL_EMAIL_SERVER_TYPE: { path: "email.serverType" },
  GLOBAL_EMAIL_FROM_EMAIL: { path: "email.fromEmail" },
  GLOBAL_EMAIL_FROM_NAME: { path: "email.fromName" },
  GLOBAL_EMAIL_SMTP_TRANSPORT: { path: "email.smtp.transport" },
  GLOBAL_EMAIL_SMTP_HOST: { path: "email.smtp.host" },
  GLOBAL_EMAIL_SMTP_PORT: { path: "email.smtp.port", as: asInteger },
  GLOBAL_EMAIL_SMTP_REQUIRE_TLS: {
    path: "email.smtp.requireTls",
    as: asBoolean,
  },
  GLOBAL_EMAIL_SMTP_AUTH_TYPE: { path: "email.smtp.authType" },
  GLOBAL_EMAIL_SMTP_USERNAME: { path: "email.smtp.username" },
  GLOBAL_EMAIL_SMTP_PASSWORD: { path: "email.smtp.password" },
  GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE: {
    path: "email.smtp.oauth.providerType",
  },
  GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID: { path: "email.smtp.oauth.clientId" },
  GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET: {
    path: "email.smtp.oauth.clientSecret",
  },
  GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL: { path: "email.smtp.oauth.tokenUrl" },
  GLOBAL_EMAIL_SMTP_OAUTH_SCOPE: { path: "email.smtp.oauth.scope" },
  GLOBAL_EMAIL_SENDGRID_API_KEY: { path: "email.sendgrid.apiKey" },
  GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE: {
    path: "email.amazonSes.authenticationType",
  },
  GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID: {
    path: "email.amazonSes.accessKeyId",
  },
  GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY: {
    path: "email.amazonSes.secretAccessKey",
  },
  GLOBAL_EMAIL_AMAZON_SES_REGION: { path: "email.amazonSes.region" },
  GLOBAL_EMAIL_MAILGUN_API_KEY: { path: "email.mailgun.apiKey" },
  GLOBAL_EMAIL_MAILGUN_DOMAIN: { path: "email.mailgun.domain" },
  GLOBAL_EMAIL_MAILGUN_REGION: { path: "email.mailgun.region" },
  GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN: { path: "email.postmark.serverToken" },
  GLOBAL_EMAIL_RESEND_API_KEY: { path: "email.resend.apiKey" },
  TELEMETRY_CONCURRENCY: {
    path: ["app.telemetryConcurrency", "worker.telemetryConcurrency"],
    as: asInteger,
  },
  INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR: {
    path: "incomingRequests.maxPendingRequestsPerMonitor",
    as: asInteger,
  },
  INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR: {
    path: "incomingRequests.maxPendingMegabytesPerMonitor",
    as: asInteger,
  },
  INCOMING_REQUEST_MAX_REQUESTS_PER_JOB: {
    path: "incomingRequests.maxRequestsPerJob",
    as: asInteger,
  },
  NETWORK_DEVICE_POLL_FETCH_LIMIT: {
    path: "app.networkDevicePollFetchLimit",
    as: asInteger,
  },
  TELEMETRY_FANIN_MAX_BATCH_ROWS: {
    path: [
      "app.telemetryFanInMaxBatchRows",
      "worker.telemetryFanInMaxBatchRows",
      "telemetryWriter.telemetryFanInMaxBatchRows",
    ],
    as: asInteger,
  },
  TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY: {
    path: [
      "app.telemetryFanInMaxBatchRowsSessionReplay",
      "worker.telemetryFanInMaxBatchRowsSessionReplay",
      "telemetryWriter.telemetryFanInMaxBatchRowsSessionReplay",
    ],
    as: asInteger,
  },
  TELEMETRY_FANIN_MAX_WAIT_MS: {
    path: [
      "app.telemetryFanInMaxWaitMs",
      "worker.telemetryFanInMaxWaitMs",
      "telemetryWriter.telemetryFanInMaxWaitMs",
    ],
    as: asInteger,
  },
  TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS: {
    path: [
      "app.telemetryFanInMaxConcurrentInserts",
      "worker.telemetryFanInMaxConcurrentInserts",
      "telemetryWriter.telemetryFanInMaxConcurrentInserts",
    ],
    as: asInteger,
  },
  TELEMETRY_FANIN_MAX_PENDING_ROWS: {
    path: [
      "app.telemetryFanInMaxPendingRows",
      "worker.telemetryFanInMaxPendingRows",
      "telemetryWriter.telemetryFanInMaxPendingRows",
    ],
    as: asInteger,
  },
  TELEMETRY_FANIN_RETRY_MAX_ATTEMPTS: {
    path: [
      "app.telemetryFanInRetryMaxAttempts",
      "worker.telemetryFanInRetryMaxAttempts",
      "telemetryWriter.telemetryFanInRetryMaxAttempts",
    ],
    as: asInteger,
  },
  TELEMETRY_FANIN_RETRY_BASE_DELAY_MS: {
    path: [
      "app.telemetryFanInRetryBaseDelayMs",
      "worker.telemetryFanInRetryBaseDelayMs",
      "telemetryWriter.telemetryFanInRetryBaseDelayMs",
    ],
    as: asInteger,
  },
  TELEMETRY_FANIN_RETRY_MAX_DELAY_MS: {
    path: [
      "app.telemetryFanInRetryMaxDelayMs",
      "worker.telemetryFanInRetryMaxDelayMs",
      "telemetryWriter.telemetryFanInRetryMaxDelayMs",
    ],
    as: asInteger,
  },
  TELEMETRY_WAIT_FOR_ASYNC_INSERT: {
    path: "telemetryWaitForAsyncInsert",
    as: asBoolean,
  },
  TELEMETRY_WRITER_URL: { reason: COMPOSE_WIRING },
  TELEMETRY_WRITER_REQUEST_TIMEOUT_MS: { extraEnv: true },
  TELEMETRY_WRITER_MAX_BODY_BYTES: { extraEnv: true },
  TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS: {
    path: "telemetryWriter.maxInflightRequests",
    as: asInteger,
  },
  SESSION_REPLAY_INGEST_ENABLED: { extraEnv: true },
  SESSION_REPLAY_ENABLED_BY_DEFAULT: { extraEnv: true },
  SESSION_REPLAY_DEBUG: { extraEnv: true },
  SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE: { extraEnv: true },
  SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY: { extraEnv: true },
  SESSION_REPLAY_INLINE_STAGING_MAX_BYTES: { extraEnv: true },
  SESSION_REPLAY_WORKER_CONCURRENCY: { extraEnv: true },
  SESSION_REPLAY_TRUSTED_GEO_HEADER: { extraEnv: true },
  MQTT_INGEST_ENABLED: { extraEnv: true },
  MQTT_INGEST_PORT: {
    reason:
      "the port OneUptime listens for MQTT on: the chart's Service sends MQTT to 1883 (app.ports.mqtt)",
  },
  WORKER_CONCURRENCY: {
    path: ["app.workerConcurrency", "worker.workerConcurrency"],
    as: asInteger,
  },
  AI_INVESTIGATION_CONCURRENCY: {
    path: [
      "app.aiInvestigationConcurrency",
      "worker.aiInvestigationConcurrency",
    ],
    as: asInteger,
  },
  RECORD_CREATED_FOLLOW_UP_CONCURRENCY: { extraEnv: true },
  RECORD_CREATED_FOLLOW_UP_IN_QUEUE: { extraEnv: true },
  AUDIT_LOG_WRITE_CONCURRENCY: { extraEnv: true },
  AUDIT_LOG_WRITE_IN_QUEUE: { extraEnv: true },
  AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT: { extraEnv: true },
  DISABLE_QUEUE_WORKERS: {
    reason:
      "the chart sets it itself, on the app, while worker.enabled runs the queues in pods of their own",
  },
  WORKER_QUEUES: {
    reason:
      "the chart sets it itself, on the app and the workers, while criticalWorker.enabled runs the queues paging needs in pods of their own (on from scale: medium up)",
  },
  WORKER_REPLICAS: { reason: SCALE_OVERLAY },
  WORKER_PORT: { reason: SCALE_OVERLAY },
  WORKER_APP_ROLE: { reason: SCALE_OVERLAY },
  CRITICAL_WORKER_REPLICAS: { reason: SCALE_OVERLAY },
  CRITICAL_WORKER_PORT: { reason: SCALE_OVERLAY },
  TELEMETRY_WRITER_REPLICAS: { reason: SCALE_OVERLAY },
  TELEMETRY_WRITER_PORT: { reason: SCALE_OVERLAY },
  TELEMETRY_WRITER_APP_ROLE: { reason: SCALE_OVERLAY },
  LOG_LEVEL: { path: "logLevel" },
  APP_LOG_LEVEL: { path: "app.logLevel" },
  GLOBAL_PROBE_1_LOG_LEVEL: { path: "probes.one.logLevel" },
  GLOBAL_PROBE_2_LOG_LEVEL: { reason: PROBE_TWO },
  GLOBAL_RUNNER_LOG_LEVEL: { path: "globalRunner.logLevel" },
  WORKER_LOG_LEVEL: { path: "worker.logLevel" },
  CRITICAL_WORKER_LOG_LEVEL: { path: "criticalWorker.logLevel" },
  TELEMETRY_WRITER_LOG_LEVEL: { path: "telemetryWriter.logLevel" },
  LOG_FORMAT: { path: "logFormat" },
  OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT: {
    path: "openTelemetryExporter.endpoint",
  },
  OPENTELEMETRY_EXPORTER_OTLP_HEADERS: {
    path: "openTelemetryExporter.headers",
  },
  OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY: {
    path: "openTelemetryExporter.metricsTemporality",
  },
  OPENTELEMETRY_TRACES_SAMPLE_RATIO: {
    path: "openTelemetryExporter.tracesSampleRatio",
    as: asNumber,
  },
  OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO: {
    path: "openTelemetryExporter.ingestTracesSampleRatio",
    as: asNumber,
  },
  OPENTELEMETRY_PROMETHEUS_PORT: {
    path: "metrics.prometheus.port",
    as: asInteger,
    also: { "metrics.prometheus.enabled": true },
  },
  GLOBAL_PROBE_1_PROMETHEUS_PORT: { reason: PROBE_METRICS },
  GLOBAL_PROBE_2_PROMETHEUS_PORT: { reason: PROBE_METRICS },
  OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT: {
    path: "openTelemetryExporter.captureAiMessageContent",
    as: asBoolean,
  },
  PUBLIC_OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT: {
    path: "browserOpenTelemetryExporter.endpoint",
  },
  PUBLIC_OPENTELEMETRY_EXPORTER_OTLP_BROWSER_INGESTION_KEY: {
    path: "browserOpenTelemetryExporter.browserIngestionKey",
  },
  ENABLE_PROFILING_FOR_APP: {
    path: [
      "app.enableProfiling",
      "worker.enableProfiling",
      "telemetryWriter.enableProfiling",
      "ingest.enableProfiling",
    ],
    as: asBoolean,
  },
  ENABLE_PROFILING_FOR_TEST_SERVER: {
    path: "testServer.enableProfiling",
    as: asBoolean,
  },
  ENABLE_PROFILING_FOR_PROBE: {
    path: "probes.one.enableProfiling",
    as: asBoolean,
  },
  ENABLE_PROFILING_FOR_RUNNER: {
    path: "globalRunner.enableProfiling",
    as: asBoolean,
  },
  ENABLE_QUEUE_DASHBOARD: { path: "queueDashboard.enabled", as: asBoolean },
  QUEUE_DASHBOARD_SECRET: { path: "queueDashboard.secret" },
  SLACK_APP_CLIENT_ID: { path: "slackApp.clientId" },
  SLACK_APP_CLIENT_SECRET: { path: "slackApp.clientSecret" },
  SLACK_APP_SIGNING_SECRET: { path: "slackApp.signingSecret" },
  MICROSOFT_TEAMS_APP_CLIENT_ID: { path: "microsoftTeamsApp.clientId" },
  MICROSOFT_TEAMS_APP_CLIENT_SECRET: { path: "microsoftTeamsApp.clientSecret" },
  MICROSOFT_TEAMS_APP_TENANT_ID: { path: "microsoftTeamsApp.tenantId" },
  MICROSOFT_TEAMS_CLOUD: { path: "microsoftTeamsApp.cloud" },
  ZOOM_APP_CLIENT_ID: { path: "zoomApp.clientId" },
  ZOOM_APP_CLIENT_SECRET: { path: "zoomApp.clientSecret" },
  ZOOM_APP_WEBHOOK_SECRET_TOKEN: { path: "zoomApp.webhookSecretToken" },
  GOOGLE_MEET_APP_CLIENT_ID: { path: "googleMeetApp.clientId" },
  GOOGLE_MEET_APP_CLIENT_SECRET: { path: "googleMeetApp.clientSecret" },
  MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_ID: {
    path: "microsoftTeamsMeetingsApp.clientId",
  },
  MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_SECRET: {
    path: "microsoftTeamsMeetingsApp.clientSecret",
  },
  MICROSOFT_TEAMS_MEETINGS_APP_TENANT_ID: {
    path: "microsoftTeamsMeetingsApp.tenantId",
  },
  CLOUD_CONNECT_AWS_ACCESS_KEY_ID: { path: "cloudConnect.aws.accessKeyId" },
  CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY: {
    path: "cloudConnect.aws.secretAccessKey",
  },
  GITHUB_APP_ID: { path: "gitHubApp.id" },
  GITHUB_APP_NAME: { path: "gitHubApp.name" },
  GITHUB_APP_CLIENT_ID: { path: "gitHubApp.clientId" },
  GITHUB_APP_CLIENT_SECRET: { path: "gitHubApp.clientSecret" },
  GITHUB_APP_PRIVATE_KEY: { path: "gitHubApp.privateKey" },
  GITHUB_APP_WEBHOOK_SECRET: { path: "gitHubApp.webhookSecret" },
  INBOUND_EMAIL_PROVIDER: { path: "inboundEmail.provider" },
  INBOUND_EMAIL_DOMAIN: { path: "inboundEmail.domain" },
  INBOUND_EMAIL_WEBHOOK_SECRET: { path: "inboundEmail.webhookSecret" },
  SUBSCRIPTION_PLAN_BASIC: { path: "subscriptionPlan.basic" },
  SUBSCRIPTION_PLAN_GROWTH: { path: "subscriptionPlan.growth" },
  SUBSCRIPTION_PLAN_SCALE: { path: "subscriptionPlan.scale" },
  SUBSCRIPTION_PLAN_ENTERPRISE: { path: "subscriptionPlan.enterprise" },
  BILLING_ENABLED: { path: "billing.enabled", as: asBoolean },
  BILLING_PUBLIC_KEY: { path: "billing.publicKey" },
  BILLING_PRIVATE_KEY: { path: "billing.privateKey" },
  BILLING_WEBHOOK_SECRET: { path: "billing.webhookSecret" },
  SMS_DEFAULT_COST_IN_CENTS: {
    path: "billing.smsDefaultValueInCents",
    as: asInteger,
  },
  CALL_DEFAULT_COST_IN_CENTS_PER_MINUTE: {
    path: "billing.callDefaultValueInCentsPerMinute",
    as: asInteger,
  },
  SMS_HIGH_RISK_COST_IN_CENTS: {
    path: "billing.smsHighRiskValueInCents",
    as: asInteger,
  },
  WHATSAPP_TEXT_DEFAULT_COST_IN_CENTS: {
    path: "billing.whatsAppTextDefaultValueInCents",
    as: asInteger,
  },
  CALL_HIGH_RISK_COST_IN_CENTS_PER_MINUTE: {
    path: "billing.callHighRiskValueInCentsPerMinute",
    as: asInteger,
  },
  AVERAGE_SPAN_ROW_SIZE_IN_BYTES: {
    path: "billing.telemetry.averageSpanRowSizeInBytes",
    as: asInteger,
  },
  AVERAGE_LOG_ROW_SIZE_IN_BYTES: {
    path: "billing.telemetry.averageLogRowSizeInBytes",
    as: asInteger,
  },
  AVERAGE_METRIC_ROW_SIZE_IN_BYTES: {
    path: "billing.telemetry.averageMetricRowSizeInBytes",
    as: asInteger,
  },
  AVERAGE_EXCEPTION_ROW_SIZE_IN_BYTES: {
    path: "billing.telemetry.averageExceptionRowSizeInBytes",
    as: asInteger,
  },
  ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN: {
    path: "billing.allowedActiveMonitorCountInFreePlan",
    as: asInteger,
  },
  WATCHED_TABLES_INCLUDED_PER_PROJECT: {
    path: "billing.watchedTables.includedPerProject",
    as: asInteger,
  },
  WATCHED_TABLE_PRICE_IN_USD: {
    path: "billing.watchedTables.pricePerTableInUSD",
    as: asNumber,
  },
  WATCHED_TABLE_VOLUME_THRESHOLD: {
    path: "billing.watchedTables.volumeThreshold",
    as: asInteger,
  },
  WATCHED_TABLE_VOLUME_PRICE_IN_USD: {
    path: "billing.watchedTables.volumePricePerTableInUSD",
    as: asNumber,
  },
  WATCHED_TABLE_STRIPE_PRICE_ID: {
    path: "billing.watchedTables.stripePriceId",
  },
  ANALYTICS_KEY: { path: "analytics.key" },
  ANALYTICS_HOST: { path: "analytics.host" },
  GOOGLE_TAG_MANAGER_ENABLED: {
    path: "analytics.googleTagManager.enabled",
    as: asBoolean,
  },
  GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_API_SECRET: {
    path: "analytics.googleAnalytics.measurementProtocolApiSecret",
  },
  OPEN_SOURCE_DEPLOYMENT_WEBHOOK_URL: {
    path: "openSourceDeployment.webhookUrl",
  },
  NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER: {
    path: "notifications.webhooks.slack.onCreateUser",
  },
  NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT: {
    path: "notifications.webhooks.slack.onCreateProject",
  },
  NOTIFICATION_SLACK_WEBHOOK_ON_DELETED_PROJECT: {
    path: "notifications.webhooks.slack.onDeleteProject",
  },
  NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE: {
    path: "notifications.webhooks.slack.onSubscriptionUpdate",
  },
  NOTIFICATION_SLACK_WEBHOOK_ON_AI_FEEDBACK: {
    path: "notifications.webhooks.slack.onAiFeedback",
  },
  AWS_MARKETPLACE_ACCESS_KEY_ID: { path: "cloudMarketplace.aws.accessKeyId" },
  AWS_MARKETPLACE_SECRET_ACCESS_KEY: {
    path: "cloudMarketplace.aws.secretAccessKey",
  },
  AWS_MARKETPLACE_PRODUCT_CODE: { path: "cloudMarketplace.aws.productCode" },
  AWS_MARKETPLACE_EVENTS_SECRET: { path: "cloudMarketplace.aws.eventsSecret" },
  AZURE_MARKETPLACE_TENANT_ID: { path: "cloudMarketplace.azure.tenantId" },
  AZURE_MARKETPLACE_CLIENT_ID: { path: "cloudMarketplace.azure.clientId" },
  AZURE_MARKETPLACE_CLIENT_SECRET: {
    path: "cloudMarketplace.azure.clientSecret",
  },
  GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID: {
    path: "cloudMarketplace.googleCloud.providerId",
  },
  GOOGLE_CLOUD_MARKETPLACE_SERVICE_ACCOUNT_KEY: {
    path: "cloudMarketplace.googleCloud.serviceAccountKey",
  },
  GOOGLE_CLOUD_MARKETPLACE_SERVICE_NAME: {
    path: "cloudMarketplace.googleCloud.serviceName",
  },
  GOOGLE_CLOUD_MARKETPLACE_USAGE_METRIC: {
    path: "cloudMarketplace.googleCloud.usageMetric",
  },
  GOOGLE_CLOUD_MARKETPLACE_PUBSUB_SERVICE_ACCOUNT_EMAIL: {
    path: "cloudMarketplace.googleCloud.pubSubServiceAccountEmail",
  },
  GOOGLE_CLOUD_MARKETPLACE_SIGNUP_AUDIENCE: {
    path: "cloudMarketplace.googleCloud.signupAudience",
  },
  GOOGLE_CLOUD_MARKETPLACE_PUBSUB_AUDIENCE: {
    path: "cloudMarketplace.googleCloud.pubSubAudience",
  },
  VERCEL_MARKETPLACE_CLIENT_ID: { path: "cloudMarketplace.vercel.clientId" },
  VERCEL_MARKETPLACE_CLIENT_SECRET: {
    path: "cloudMarketplace.vercel.clientSecret",
  },
  MARKETING_WEBHOOK_URL: { path: "marketing.webhook.url" },
  MARKETING_WEBHOOK_SECRET: { path: "marketing.webhook.secret" },
  DATABASE_MIGRATIONS_HOST: {
    reason: "only for writing database migrations in development",
  },
  DATABASE_MIGRATIONS_PORT: {
    reason: "only for writing database migrations in development",
  },
  E2E_TEST_IS_USER_REGISTERED: {
    path: "cronJobs.e2e.isUserRegistered",
    as: asBoolean,
  },
  E2E_TEST_REGISTERED_USER_EMAIL: { path: "cronJobs.e2e.registeredUserEmail" },
  E2E_TEST_REGISTERED_USER_PASSWORD: {
    path: "cronJobs.e2e.registeredUserPassword",
  },
  E2E_TEST_STATUS_PAGE_URL: { path: "cronJobs.e2e.statusPageUrl" },
  E2E_TESTS_FAILED_WEBHOOK_URL: { path: "cronJobs.e2e.failedWebhookUrl" },
};

/*
 * Settings config.example.env does not assign that a config.env can hold.
 * The older names of Valkey's settings are read through the new names
 * (fallback above), as Docker Compose reads them.
 */
const OTHER_SETTINGS = {
  ENCRYPTION_SECRET_PREVIOUS: {
    reason:
      "a change of ENCRYPTION_SECRET is not finished: finish it first (npm run rotate-encryption-secret -- --apply), then export again",
  },
  ENCRYPTION_SECRET_PREVIOUS_FILE: {
    reason:
      "a change of ENCRYPTION_SECRET is not finished: finish it first (npm run rotate-encryption-secret -- --apply), then export again",
  },
  /*
   * HTTPS and TLS to a ClickHouse of your own, and the client certificate a
   * Valkey of your own may ask for: the chart has a value for each. OneUptime
   * turns a datastore's TLS on for a CA, a certificate and key, or its
   * *_TLS_ENABLED, while the chart gives the pods a CA, certificate or key
   * only with tls.enabled on, so each of them turns it on (also).
   */
  CLICKHOUSE_IS_HOST_HTTPS: {
    store: "clickhouse",
    bundled: { reason: OWN_CLICKHOUSE },
    external: { path: "externalClickhouse.isHostHttps", as: asBoolean },
  },
  CLICKHOUSE_TLS_ENABLED: {
    store: "clickhouse",
    bundled: { reason: OWN_CLICKHOUSE },
    external: { path: "externalClickhouse.tls.enabled", as: asBoolean },
  },
  CLICKHOUSE_TLS_CA: {
    store: "clickhouse",
    bundled: { reason: OWN_CLICKHOUSE },
    external: {
      path: "externalClickhouse.tls.ca",
      also: { "externalClickhouse.tls.enabled": true },
    },
  },
  CLICKHOUSE_TLS_CERT: {
    store: "clickhouse",
    bundled: { reason: OWN_CLICKHOUSE },
    external: {
      path: "externalClickhouse.tls.cert",
      also: { "externalClickhouse.tls.enabled": true },
    },
  },
  CLICKHOUSE_TLS_KEY: {
    store: "clickhouse",
    bundled: { reason: OWN_CLICKHOUSE },
    external: {
      path: "externalClickhouse.tls.key",
      also: { "externalClickhouse.tls.enabled": true },
    },
  },
  VALKEY_TLS_CERT: {
    store: "valkey",
    fallback: ["REDIS_TLS_CERT"],
    bundled: { reason: OWN_VALKEY },
    external: {
      path: "externalValkey.tls.cert",
      also: { "externalValkey.tls.enabled": true },
    },
  },
  VALKEY_TLS_KEY: {
    store: "valkey",
    fallback: ["REDIS_TLS_KEY"],
    bundled: { reason: OWN_VALKEY },
    external: {
      path: "externalValkey.tls.key",
      also: { "externalValkey.tls.enabled": true },
    },
  },
  // Fan-in byte caps (not in config.example.env, but carried when set in config.env).
  TELEMETRY_FANIN_MAX_BATCH_BYTES: {
    path: [
      "app.telemetryFanInMaxBatchBytes",
      "worker.telemetryFanInMaxBatchBytes",
      "telemetryWriter.telemetryFanInMaxBatchBytes",
    ],
    as: asInteger,
  },
  TELEMETRY_FANIN_MAX_PENDING_BYTES: {
    path: [
      "app.telemetryFanInMaxPendingBytes",
      "worker.telemetryFanInMaxPendingBytes",
      "telemetryWriter.telemetryFanInMaxPendingBytes",
    ],
    as: asInteger,
  },
  COMPOSE_PROFILES: {
    reason:
      "Docker Compose's optional services: ClamAV and PgBouncer go across with CLAMAV_HOST and DATABASE_HOST, and on the chart worker.enabled and telemetryWriter.enabled run the scale overlay's services",
  },
  COMPOSE_FILE: {
    reason:
      "the Docker Compose files this server runs: on the chart, worker.enabled and telemetryWriter.enabled run the scale overlay's services",
  },
  // config.example.env had it until nothing read it any more.
  FLUENT_LOGS_CONCURRENCY: { reason: "nothing in OneUptime reads it any more" },
  // ChangedDefaults.js: the old defaults it names are carried as yours (#13082).
  [KEEP_SETTING]: {
    reason:
      "npm run update and npm run doctor read it, and Kubernetes runs neither: each old default it names is carried as a value of yours",
  },
};

const ALIASES = [
  "REDIS_HOST",
  "REDIS_PORT",
  "REDIS_DB",
  "REDIS_USERNAME",
  "REDIS_PASSWORD",
  "REDIS_IP_FAMILY",
  "REDIS_TLS_CA",
  "REDIS_TLS_CERT",
  "REDIS_TLS_KEY",
  "REDIS_TLS_SENTINEL_MODE",
  "REDIS_TLS_ENABLED",
];

// The setting whose row reads an older name as its fallback: VALKEY_TLS_CERT for REDIS_TLS_CERT.
const readerOfAlias = (alias) => {
  for (const table of [SETTINGS, OTHER_SETTINGS]) {
    for (const name of Object.keys(table)) {
      if ((table[name].fallback || []).indexOf(alias) !== -1) {
        return name;
      }
    }
  }

  return null;
};

// The hosts that are the PostgreSQL, ClickHouse and Valkey Docker Compose runs.
const STORES = {
  postgres: {
    host: ["DATABASE_HOST"],
    bundledHosts: ["postgres"],
    off: "postgresql.enabled",
  },
  clickhouse: {
    host: ["CLICKHOUSE_HOST"],
    bundledHosts: ["clickhouse"],
    off: "clickhouse.enabled",
  },
  valkey: {
    host: ["VALKEY_HOST", "REDIS_HOST"],
    // The compose service, and the network alias it answers to as well.
    bundledHosts: ["valkey", "redis"],
    off: "valkey.enabled",
  },
};

// The first of these names that is set and not empty, as `${NEW:-${OLD}}`.
const effective = (settings, names) => {
  for (const name of names) {
    const value = settings.get(name);

    if (value) {
      return value;
    }
  }

  return "";
};

const pathsOf = (spec) => {
  return Array.isArray(spec.path) ? spec.path : [spec.path];
};

const hasValueAt = (values, dotted) => {
  let node = values;

  for (const part of dotted.split(".")) {
    if (!node || typeof node !== "object" || !(part in node)) {
      return false;
    }

    node = node[part];
  }

  return true;
};

const setValueAt = (values, dotted, value) => {
  const parts = dotted.split(".");
  let node = values;

  for (const part of parts.slice(0, -1)) {
    if (!node[part] || typeof node[part] !== "object") {
      node[part] = {};
    }

    node = node[part];
  }

  node[parts[parts.length - 1]] = value;
};

// A value as it is said: an empty one as "empty".
const shown = (value) => {
  return value === "" ? "empty" : value;
};

/*
 * The settings config.env holds at a default an older config.example.env
 * shipped, by name (ChangedDefaults.js, #13082), but those it keeps on
 * purpose: named in ONEUPTIME_KEEP_OLD_DEFAULTS, or changed by npm run
 * update before, which the comment above it in `contents`, config.env's
 * text, says. Without the text, read from the settings alone.
 */
const oldDefaultsOf = (settings, defaults, contents) => {
  const text =
    typeof contents === "string"
      ? contents
      : Array.from(settings)
          .map((setting) => {
            return `${setting[0]}=${setting[1]}`;
          })
          .join("\n");
  const found = new Map();

  for (const old of oldDefaultsIn(text, defaults)) {
    if (old.state === "old" && !old.keptInConfig && !old.changedBefore) {
      found.set(old.entry.key, old);
    }
  }

  return found;
};

// Why a setting at a default npm run update moves on its own is not carried.
const leftAtOldDefault = (old, settings) => {
  const entry = old.entry;

  return `${shown(old.value)}, the default up to OneUptime ${entry.lastShippedIn}, which npm run update changes on its own, so the chart's default applies: ${entry.why}. To keep ${shown(old.value)}, ${settings.has(KEEP_SETTING) ? `add ${entry.key} to ${KEEP_SETTING} in config.env` : `add ${KEEP_SETTING}=${entry.key} to config.env`} and export again`;
};

/*
 * The chart's values for the settings config.env holds (a Map, as
 * readSettings reads it), given config.example.env's (another Map) and
 * config.env's text, `contents`, when there is one:
 *
 *   values      what to give the chart
 *   carried     [{ key, to }]: each setting carried, and where it went
 *   notCarried  [{ key, reason }]: each setting left behind, and why
 *   toDecide    [{ key, value, entry }]: each setting carried at a default
 *               an older config.example.env shipped, which npm run update
 *               leaves for the operator to decide (ChangedDefaults.js)
 *   unchanged   how many settings were at config.example.env's value
 */
const exportHelmValues = (settings, defaults, contents) => {
  const values = {};
  const extraEnv = [];
  const carried = [];
  const notCarried = [];
  const toDecide = [];
  const oldDefaults = oldDefaultsOf(settings, defaults, contents);
  let unchanged = 0;

  // Where each datastore is: the one Docker Compose runs, or another.
  const external = {};
  let pgbouncer = false;

  for (const store of Object.keys(STORES)) {
    const host = effective(settings, STORES[store].host);
    external[store] =
      Boolean(host) && STORES[store].bundledHosts.indexOf(host) === -1;
  }

  // DATABASE_HOST=pgbouncer is the scale overlay's PgBouncer, in front of
  // PGBOUNCER_BACKEND_HOST (postgres, Docker Compose's own, when empty).
  if (settings.get("DATABASE_HOST") === "pgbouncer") {
    const backend = settings.get("PGBOUNCER_BACKEND_HOST") || "postgres";
    pgbouncer = true;
    external.postgres = backend !== "postgres";
    settings = new Map(settings);
    settings.set("DATABASE_HOST", backend);
    settings.set(
      "DATABASE_PORT",
      settings.get("PGBOUNCER_BACKEND_PORT") || "5432",
    );
    carried.push({ key: "DATABASE_HOST", to: "pgbouncer.enabled" });
  }

  const keys = [];

  for (const key of defaults.keys()) {
    keys.push(key);
  }

  /*
   * An older name is read through the row of the newer one (fallback), so
   * that row is visited even when config.env holds only the older name: as
   * REDIS_TLS_CERT for VALKEY_TLS_CERT, which config.example.env leaves out.
   */
  for (const key of settings.keys()) {
    const name = ALIASES.indexOf(key) !== -1 ? readerOfAlias(key) : key;

    if (name && !defaults.has(name) && keys.indexOf(name) === -1) {
      keys.push(name);
    }
  }

  // What the settings carried turn on with them (also), set once all are in.
  const alsoSet = [];

  for (const key of keys) {
    if (ALIASES.indexOf(key) !== -1) {
      continue;
    }

    let spec = SETTINGS[key] || OTHER_SETTINGS[key];
    const text =
      spec && spec.fallback
        ? effective(settings, [key].concat(spec.fallback))
        : settings.get(key) || "";
    const shipped = defaults.has(key) ? defaults.get(key) : "";

    if (!spec) {
      const secret = secretOfFileSetting(key);

      if (text) {
        notCarried.push({
          key: key,
          reason: secret
            ? `OneUptime reads ${secret} from this file, at a path inside Docker Compose's containers that the chart's pods do not have: give the chart what the file holds as ${secret}'s value, or give the pods the file as ${SECRETS_ON_KUBERNETES} says`
            : "config.example.env has no such setting",
        });
      }

      continue;
    }

    /*
     * A datastore of your own is reached with its host, port, user and
     * database even at config.example.env's values (always on the external
     * side): the chart has no defaults of its own for them.
     */
    if (spec.store) {
      const side = external[spec.store] ? spec.external : spec.bundled;
      spec = Object.assign({}, side, {
        always: Boolean(spec.always || side.always),
      });
    }

    // OneUptime reads it from the file NAME_FILE names, not from config.env.
    if (isConfigValueUnused(settings, key)) {
      notCarried.push({
        key: key,
        reason: `OneUptime reads it from ${String(settings.get(`${key}_FILE`)).trim()}, the file ${key}_FILE names, and not from config.env: put what that file holds in ${pathsOf(spec).join(", ")}, or give the pods the file as ${SECRETS_ON_KUBERNETES} says`,
      });
      continue;
    }

    if (text === shipped && !(spec.always && text)) {
      unchanged++;
      continue;
    }

    if (!text) {
      notCarried.push({
        key: key,
        reason:
          "empty in config.env, where config.example.env sets it: the chart's default applies",
      });
      continue;
    }

    if (isPlaceholderValue(text)) {
      notCarried.push({
        key: key,
        reason:
          "still the placeholder config.example.env ships: the chart makes its own",
      });
      continue;
    }

    if (spec.clamav) {
      spec =
        text === "clamav"
          ? { path: "clamav.enabled", as: () => ({ value: true }) }
          : { path: "clamav.host" };
    }

    if (spec.reason) {
      notCarried.push({ key: key, reason: spec.reason });
      continue;
    }

    // A default an older config.example.env shipped, not chosen (#13082).
    const old = oldDefaults.get(key);

    if (old && old.value === text) {
      if (old.entry.migrate === "auto") {
        notCarried.push({ key: key, reason: leftAtOldDefault(old, settings) });
        continue;
      }

      toDecide.push({ key: key, value: text, entry: old.entry });
    }

    if (spec.extraEnv) {
      extraEnv.push({ name: key, value: text });
      carried.push({ key: key, to: "extraEnv" });
      continue;
    }

    const converted = (spec.as || asString)(text);

    if ("reason" in converted) {
      notCarried.push({ key: key, reason: converted.reason });
      continue;
    }

    const paths = pathsOf(spec).filter((dotted) => {
      return !spec.orUnset || !hasValueAt(values, dotted);
    });

    if (paths.length === 0) {
      notCarried.push({
        key: key,
        reason:
          "Docker Compose uses the settings beside it that name each proxy, which are set",
      });
      continue;
    }

    for (const dotted of paths) {
      setValueAt(values, dotted, converted.value);
    }

    for (const dotted of Object.keys(spec.also || {})) {
      alsoSet.push({ path: dotted, value: spec.also[dotted] });
    }

    carried.push({ key: key, to: paths.join(", ") });
  }

  /*
   * Set after every setting, so that none config.env lists later undoes
   * them: a CA, client certificate or key turns its datastore's TLS on
   * even beside *_TLS_ENABLED=false, as OneUptime turns TLS on for a CA,
   * or a certificate and its key, whatever *_TLS_ENABLED says, and the chart
   * gives the pods none of them with tls.enabled off.
   */
  for (const entry of alsoSet) {
    setValueAt(values, entry.path, entry.value);
  }

  // A datastore of your own: the chart's own turned off, for the chart to
  // use yours.
  for (const store of Object.keys(STORES)) {
    if (external[store]) {
      setValueAt(values, STORES[store].off, false);
    }
  }

  if (pgbouncer) {
    setValueAt(values, "pgbouncer.enabled", true);
  }

  if (extraEnv.length > 0) {
    values.extraEnv = extraEnv;
  }

  return {
    values: values,
    carried: carried,
    notCarried: notCarried,
    toDecide: toDecide,
    unchanged: unchanged,
  };
};

/*
 * values as YAML: every string double-quoted, which YAML reads back exactly
 * (a JSON string is a YAML double-quoted scalar), so no value is read as a
 * number, a boolean or a comment.
 */
const toYaml = (value, indent) => {
  const pad = " ".repeat(indent);

  if (Array.isArray(value)) {
    return value
      .map((item) => {
        const lines = toYaml(item, indent + 2).split("\n");
        return `${pad}- ${lines[0].trimStart()}${lines.length > 1 ? "\n" + lines.slice(1).join("\n") : ""}`;
      })
      .join("\n");
  }

  return Object.keys(value)
    .map((key) => {
      const item = value[key];

      if (item && typeof item === "object") {
        return `${pad}${key}:\n${toYaml(item, indent + 2)}`;
      }

      return `${pad}${key}: ${typeof item === "string" ? JSON.stringify(item) : String(item)}`;
    })
    .join("\n");
};

const HEADER = [
  "# The OneUptime Helm chart's values for the settings of a Docker Compose",
  "# install, written by `npm run export-helm-values` from its config.env.",
  "# They hold ENCRYPTION_SECRET and the install's other keys and passwords:",
  "# keep this file as safe as config.env, and out of version control unless",
  "# it is encrypted.",
  `# ${MOVE_GUIDE}`,
];

const describeExport = (result, output, configFile) => {
  const width = Math.max.apply(
    null,
    [0].concat(
      result.carried.concat(result.notCarried).map((entry) => entry.key.length),
    ),
  );
  const lines = [
    `Wrote ${output}: the Helm chart's values for ${result.carried.length} settings of ${configFile}.`,
    "It holds ENCRYPTION_SECRET and this install's other keys: keep it as safe as config.env.",
  ];

  if (result.carried.length > 0) {
    lines.push("", "Carried over, to the chart value named:");

    for (const entry of result.carried) {
      lines.push(`  ${entry.key.padEnd(width)}  ${entry.to}`);
    }
  }

  if (result.notCarried.length > 0) {
    lines.push("", "Not carried over:");

    for (const entry of result.notCarried) {
      lines.push(`  ${entry.key.padEnd(width)}  ${entry.reason}`);
    }
  }

  // Carried at a default an older config.example.env shipped (#13082).
  if ((result.toDecide || []).length > 0) {
    lines.push(
      "",
      "Carried over at a default an older OneUptime shipped, which npm run update leaves for you to decide:",
    );

    for (const entry of result.toDecide) {
      lines.push(
        `  ${entry.key.padEnd(width)}  ${shown(entry.value)}, the default up to OneUptime ${entry.entry.lastShippedIn}. OneUptime ships ${entry.entry.newDefault === "" ? "it empty" : entry.entry.newDefault} now: ${entry.entry.why}.`,
      );
    }

    lines.push(
      `To take OneUptime's default, take the setting out of ${output}. To keep yours, name it in ${KEEP_SETTING} in ${configFile}, and it is not named here again.`,
    );
  }

  lines.push(
    "",
    `${result.unchanged} other settings are at config.example.env's values: the chart's own defaults apply to them.`,
    `Next: install the chart with --values ${output}, as ${MOVE_GUIDE} says.`,
  );

  return lines.join("\n");
};

const main = (argv) => {
  const configFile = process.env.ONEUPTIME_CONFIG_FILE || "config.env";
  const templateFile = path.join(__dirname, "..", "..", "config.example.env");
  // OneUptime Cloud's settings, and those for developing and testing OneUptime: config.example.env leaves them out (#12851).
  const cloudTemplateFile = path.join(
    __dirname,
    "..",
    "..",
    "config.cloud.example.env",
  );
  const outputIndex = argv.indexOf("--output");
  const output = outputIndex === -1 ? DEFAULT_OUTPUT : argv[outputIndex + 1];
  const force = argv.indexOf("--force") !== -1;

  if (!output) {
    process.stderr.write("--output needs the file to write.\n");
    return 2;
  }

  if (!fs.existsSync(configFile)) {
    process.stderr.write(
      `${configFile} is not here: run this in the oneuptime folder of the Docker Compose install, or name the file with ONEUPTIME_CONFIG_FILE.\n`,
    );
    return 1;
  }

  if (fs.existsSync(output) && !force) {
    process.stderr.write(
      `${output} is already there, and is not replaced: move it away, or run this again with -- --force.\n`,
    );
    return 1;
  }

  const contents = fs.readFileSync(configFile, "utf8");
  const result = exportHelmValues(
    readSettings(contents),
    readSettings(
      fs.readFileSync(templateFile, "utf8") +
        "\n" +
        (fs.existsSync(cloudTemplateFile)
          ? fs.readFileSync(cloudTemplateFile, "utf8")
          : ""),
    ),
    // Its comments say which old defaults npm run update changed before (#13082).
    contents,
  );
  const yaml = HEADER.join("\n") + "\n" + toYaml(result.values, 0) + "\n";

  // Readable by its owner only, as it holds the keys; a file it replaces too.
  fs.writeFileSync(output, yaml, { mode: 0o600 });
  fs.chmodSync(output, 0o600);
  process.stdout.write(describeExport(result, output, configFile) + "\n");

  return 0;
};

if (require.main === module) {
  process.exitCode = main(process.argv.slice(2));
}

module.exports = {
  SETTINGS,
  OTHER_SETTINGS,
  SECRETS_READ_FROM_FILES,
  ALIASES,
  STORES,
  exportHelmValues,
  toYaml,
  describeExport,
  main,
};
