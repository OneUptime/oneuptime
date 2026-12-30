import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingOwner,
  SettingReader,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const PlatformSettings: SettingGroupDefinition = {
  id: "platform",
  title: "Set by the system OneUptime runs on",
  template: null,
  settings: [
    {
      name: "AI_EVAL_JUDGE_API_KEY",
      type: SettingType.Secret,
      owner: SettingOwner.Platform,
    },
    {
      name: "AI_EVAL_JUDGE_BASE_URL",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "AI_EVAL_LLM_API_KEY",
      type: SettingType.Secret,
      owner: SettingOwner.Platform,
    },
    {
      name: "AI_EVAL_LLM_BASE_URL",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "ALL_PROXY",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "APP_VERSION",
      type: SettingType.String,
      defaultValue: "unknown",
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_ACCESS_KEY_ID",
      type: SettingType.String,
      isSecret: true,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_CONFIG_FILE",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_CONTAINER_AUTHORIZATION_TOKEN",
      type: SettingType.Secret,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
      type: SettingType.String,
      isSecret: false,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_CONTAINER_CREDENTIALS_FULL_URI",
      type: SettingType.String,
      isSecret: false,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
      type: SettingType.String,
      isSecret: false,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_DEFAULT_REGION",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_EC2_METADATA_DISABLED",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_EC2_METADATA_SERVICE_ENDPOINT",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_PROFILE",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_REGION",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_ROLE_ARN",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_ROLE_SESSION_NAME",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_SECRET_ACCESS_KEY",
      type: SettingType.Secret,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_SESSION_TOKEN",
      type: SettingType.Secret,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_SHARED_CREDENTIALS_FILE",
      type: SettingType.String,
      isSecret: false,
      owner: SettingOwner.Platform,
    },
    {
      name: "AWS_WEB_IDENTITY_TOKEN_FILE",
      type: SettingType.String,
      isSecret: false,
      owner: SettingOwner.Platform,
    },
    {
      name: "AZURE_CLIENT_ID",
      type: SettingType.String,
      isSecret: false,
      owner: SettingOwner.Platform,
    },
    {
      name: "AZURE_CLIENT_SECRET",
      type: SettingType.Secret,
      owner: SettingOwner.Platform,
    },
    {
      name: "AZURE_FEDERATED_TOKEN_FILE",
      type: SettingType.String,
      isSecret: false,
      owner: SettingOwner.Platform,
    },
    {
      name: "AZURE_TENANT_ID",
      type: SettingType.String,
      isSecret: false,
      owner: SettingOwner.Platform,
    },
    {
      name: "BACKUP_POSTGRES_BIN_DIR",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "CHART_FINDINGS_FILE",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      // The Helm chart's, behind its PgBouncer; on Docker Compose DATABASE_HOST=pgbouncer says it (#12913).
      name: "DATABASE_POOLER",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "DATA_SECURITY_MODEL_DIRECTORY",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "GIT_SHA",
      type: SettingType.String,
      defaultValue: "unknown",
      owner: SettingOwner.Platform,
    },
    {
      name: "HELM_RELEASE_NAME",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "HOME",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "HOSTNAME",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "IDENTITY_HEADER",
      type: SettingType.Secret,
      owner: SettingOwner.Platform,
    },
    {
      name: "JEST_WORKER_ID",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "K8S_CLUSTER_NAME",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "K8S_DEPLOYMENT_NAME",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "KUBERNETES_SERVICE_HOST",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "KUBERNETES_SERVICE_PORT",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "LD_LIBRARY_PATH",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "NODE_NAME",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "NODE_OPTIONS",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "NODE_TLS_REJECT_UNAUTHORIZED",
      type: SettingType.String,
      isSecret: false,
      readBy: [SettingReader.App, SettingReader.Scripts],
      owner: SettingOwner.Platform,
    },
    {
      // What the Helm chart tells the capacity plan on OneUptime Health > Capacity of ClickHouse (#12915).
      name: "ONEUPTIME_CLICKHOUSE_SHARDS",
      type: SettingType.Integer,
      description:
        "The shards ClickHouse spreads its data over, as the Helm chart tells the capacity plan on OneUptime Health > Capacity.",
      defaultValue: "1",
      min: 1,
      isAnyNumberForm: true,
      owner: SettingOwner.Platform,
    },
    {
      name: "ONEUPTIME_CLICKHOUSE_VOLUME_SETTING",
      type: SettingType.Enum,
      description:
        "The Helm chart's value that sizes ClickHouse's volume, for the helm upgrade the capacity plan on OneUptime Health > Capacity prints.",
      defaultValue: "",
      values: [
        "clickhouse.persistence.size",
        "clickhouseOperator.altinity.persistence.size",
      ],
      isExact: true,
      owner: SettingOwner.Platform,
    },
    {
      name: "ONEUPTIME_CLICKHOUSE_VOLUME_SIZE",
      type: SettingType.String,
      description:
        "The size the Helm chart's values give ClickHouse's volume, for the capacity plan on OneUptime Health > Capacity.",
      owner: SettingOwner.Platform,
    },
    {
      name: "ONEUPTIME_EDITION",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "ONEUPTIME_EE_DIR",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      // The Helm chart's version and scale profile, for the capacity plan on OneUptime Health > Capacity (#12915).
      name: "ONEUPTIME_HELM_CHART_VERSION",
      type: SettingType.String,
      description:
        "The Helm chart's version, for the helm upgrade the capacity plan on OneUptime Health > Capacity prints.",
      owner: SettingOwner.Platform,
    },
    {
      name: "ONEUPTIME_SCALE",
      type: SettingType.Enum,
      description:
        "The Helm chart's scale value as set: empty for the chart's stock defaults, auto or a profile.",
      defaultValue: "",
      values: ["auto", "small", "medium", "large", "petabyte"],
      owner: SettingOwner.Platform,
    },
    {
      name: "ONEUPTIME_SCALE_PROFILE",
      type: SettingType.Enum,
      description:
        "The scale profile the Helm chart runs: the one set, or the one auto chose; none for the chart's stock defaults.",
      defaultValue: "",
      values: ["none", "small", "medium", "large", "petabyte"],
      owner: SettingOwner.Platform,
    },
    {
      name: "OTEL_BLRP_EXPORT_TIMEOUT",
      type: SettingType.Integer,
      description:
        "The most milliseconds sending a batch of OneUptime's own log lines over OTLP may take.",
      defaultValue: "30000",
      min: 1000,
      max: 300000,
      isAnyNumberForm: true,
      owner: SettingOwner.Platform,
      readBy: [SettingReader.App, SettingReader.Ingress],
    },
    {
      name: "OTEL_BLRP_MAX_EXPORT_BATCH_SIZE",
      type: SettingType.Integer,
      description:
        "How many of its own log lines OneUptime sends over OTLP at once, at most as many as wait.",
      defaultValue: "1024",
      min: 64,
      max: 16384,
      isAnyNumberForm: true,
      owner: SettingOwner.Platform,
      readBy: [SettingReader.App, SettingReader.Ingress],
    },
    {
      name: "OTEL_BLRP_MAX_QUEUE_SIZE",
      type: SettingType.Integer,
      description:
        "How many of OneUptime's own log lines wait at most to be sent over OTLP. One more takes the place of the oldest, which is lost.",
      defaultValue: "16384",
      min: 2048,
      max: 262144,
      isAnyNumberForm: true,
      owner: SettingOwner.Platform,
      readBy: [SettingReader.App, SettingReader.Ingress],
    },
    {
      name: "OTEL_BLRP_SCHEDULE_DELAY",
      type: SettingType.Integer,
      description:
        "How many milliseconds OneUptime's own log lines wait for more, to be sent over OTLP together.",
      defaultValue: "1000",
      min: 100,
      max: 60000,
      isAnyNumberForm: true,
      owner: SettingOwner.Platform,
      readBy: [SettingReader.App, SettingReader.Ingress],
    },
    {
      name: "OTEL_BSP_EXPORT_TIMEOUT",
      type: SettingType.Integer,
      description:
        "The most milliseconds sending a batch of OneUptime's own spans over OTLP may take.",
      defaultValue: "30000",
      min: 1000,
      max: 300000,
      isAnyNumberForm: true,
      owner: SettingOwner.Platform,
    },
    {
      name: "OTEL_BSP_MAX_EXPORT_BATCH_SIZE",
      type: SettingType.Integer,
      description:
        "How many of its own spans OneUptime sends over OTLP at once, at most as many as wait.",
      defaultValue: "2048",
      min: 64,
      max: 16384,
      isAnyNumberForm: true,
      owner: SettingOwner.Platform,
    },
    {
      name: "OTEL_BSP_MAX_QUEUE_SIZE",
      type: SettingType.Integer,
      description:
        "How many of OneUptime's own spans wait at most to be sent over OTLP. One more takes the place of the oldest, which is lost.",
      defaultValue: "32768",
      min: 2048,
      max: 262144,
      isAnyNumberForm: true,
      owner: SettingOwner.Platform,
    },
    {
      name: "OTEL_BSP_SCHEDULE_DELAY",
      type: SettingType.Integer,
      description:
        "How many milliseconds OneUptime's own spans wait for more, to be sent over OTLP together.",
      defaultValue: "1000",
      min: 100,
      max: 60000,
      isAnyNumberForm: true,
      owner: SettingOwner.Platform,
    },
    {
      name: "OTEL_EXPORTER_OTLP_HEADERS",
      type: SettingType.String,
      isSecret: true,
      owner: SettingOwner.Platform,
    },
    {
      name: "OTEL_METRIC_EXPORT_INTERVAL",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "OTEL_METRIC_EXPORT_TIMEOUT",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "PATH",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "PGOPTIONS",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "PGSSLMODE",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "PLAYWRIGHT_BROWSERS_PATH",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "POD_NAME",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "POD_NAMESPACE",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "POD_UID",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      // The Helm value that sizes PostgreSQL's volume, which config.env does not have (#12766).
      name: "POSTGRES_VOLUME_SIZE_SETTING",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "TZ",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "UV_THREADPOOL_SIZE",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "all_proxy",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "http_proxy",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "https_proxy",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
    {
      name: "no_proxy",
      type: SettingType.String,
      owner: SettingOwner.Platform,
    },
  ] as Array<SettingDefinition>,
};

export default PlatformSettings;
