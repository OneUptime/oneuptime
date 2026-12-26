import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingOwner,
  SettingReader,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const InternalSettings: SettingGroupDefinition = {
  id: "internal",
  title: "Set by OneUptime for each container",
  template: null,
  settings: [
    {
      name: "APP_ROLE",
      type: SettingType.String,
      owner: SettingOwner.Internal,
    },
    {
      name: "DISABLE_TELEMETRY",
      type: SettingType.Boolean,
      description:
        "Whether a service leaves out sending its own traces, logs and metrics. OneUptime sets it for each service from DISABLE_TELEMETRY_FOR_APP, DISABLE_TELEMETRY_FOR_PROBE and the like.",
      defaultValue: "false",
      owner: SettingOwner.Internal,
    },
    {
      name: "ENABLED_FEATURES",
      type: SettingType.String,
      owner: SettingOwner.Internal,
    },
    {
      name: "ENABLE_PROFILING",
      type: SettingType.Boolean,
      description:
        "Whether a service sends profiles of its own code. OneUptime sets it for each service from ENABLE_PROFILING_FOR_APP, ENABLE_PROFILING_FOR_PROBE and the like.",
      defaultValue: "false",
      owner: SettingOwner.Internal,
    },
    {
      name: "ENTERPRISE_MARKETPLACE",
      type: SettingType.String,
      owner: SettingOwner.Internal,
    },
    {
      name: "ENTERPRISE_MARKETPLACE_AWS_PRODUCT_CODE",
      type: SettingType.String,
      owner: SettingOwner.Internal,
    },
    {
      name: "ENTERPRISE_MARKETPLACE_AWS_REGION",
      type: SettingType.String,
      owner: SettingOwner.Internal,
    },
    {
      name: "ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID",
      type: SettingType.String,
      owner: SettingOwner.Internal,
    },
    {
      name: "ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID",
      type: SettingType.String,
      owner: SettingOwner.Internal,
    },
    {
      name: "ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID",
      type: SettingType.String,
      owner: SettingOwner.Internal,
    },
    {
      name: "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_CONSUMER_ID",
      type: SettingType.String,
      owner: SettingOwner.Internal,
    },
    {
      name: "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_ENTITLEMENT_ID",
      type: SettingType.String,
      owner: SettingOwner.Internal,
    },
    {
      name: "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_REPORTING_KEY",
      type: SettingType.Secret,
      owner: SettingOwner.Internal,
    },
    {
      name: "ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_SERVICE_NAME",
      type: SettingType.String,
      owner: SettingOwner.Internal,
    },
    {
      name: "GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS",
      type: SettingType.String,
      description:
        "How long a service has to finish its work as it stops, in milliseconds. OneUptime sets it for each service, inside the time Docker Compose or Kubernetes gives it before stopping it.",
      owner: SettingOwner.Internal,
    },
    {
      name: "INSTALLED_WITH",
      type: SettingType.String,
      description:
        "How this server was installed, for the guides it links to: the compose files and the Helm chart each set it.",
      owner: SettingOwner.Internal,
    },
    {
      name: "NGINX_PROXY_PROTOCOL",
      type: SettingType.Boolean,
      isExact: true,
      readBy: [SettingReader.Ingress],
      owner: SettingOwner.Internal,
    },
    {
      name: "NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES",
      type: SettingType.String,
      readBy: [SettingReader.Ingress],
      owner: SettingOwner.Internal,
    },
    {
      name: "NGINX_TRUSTED_EDGE_ADDRESSES",
      type: SettingType.String,
      readBy: [SettingReader.Ingress],
      owner: SettingOwner.Internal,
    },
    {
      name: "NGINX_TRUSTED_EDGE_ONLY",
      type: SettingType.Boolean,
      isExact: true,
      readBy: [SettingReader.Ingress],
      owner: SettingOwner.Internal,
    },
    {
      name: "NODE_ENV",
      type: SettingType.String,
      defaultValue: "production",
      owner: SettingOwner.Internal,
    },
    {
      name: "NODE_EXTRA_CA_CERTS",
      type: SettingType.String,
      // Names a file of public certificates.
      isSecret: false,
      readBy: [
        SettingReader.App,
        SettingReader.Probe,
        SettingReader.Runner,
        SettingReader.Ingress,
        SettingReader.Scripts,
      ],
      owner: SettingOwner.Internal,
    },
    {
      // How npm start ran Docker Compose, for the capacity plan on OneUptime Health > Capacity (#12915, #15298).
      name: "ONEUPTIME_COMPOSE_FILE",
      type: SettingType.String,
      description:
        "The COMPOSE_FILE npm start ran Docker Compose with: docker-compose.base.yml hands it to the app, for the config.env lines the capacity plan on OneUptime Health > Capacity prints.",
      owner: SettingOwner.Internal,
    },
    {
      name: "ONEUPTIME_COMPOSE_PATH_SEPARATOR",
      type: SettingType.String,
      description:
        "The COMPOSE_PATH_SEPARATOR npm start ran Docker Compose with, for the capacity plan on OneUptime Health > Capacity.",
      owner: SettingOwner.Internal,
    },
    {
      name: "ONEUPTIME_COMPOSE_PROFILES",
      type: SettingType.String,
      description:
        "The COMPOSE_PROFILES npm start ran Docker Compose with, for the capacity plan on OneUptime Health > Capacity.",
      owner: SettingOwner.Internal,
    },
    {
      name: "ONEUPTIME_COMPOSE_SCALE_OVERLAY",
      type: SettingType.Boolean,
      description:
        "Whether the app runs with the scale overlay, docker-compose.scale.yml, which sets it: for the capacity plan on OneUptime Health > Capacity.",
      defaultValue: "false",
      owner: SettingOwner.Internal,
    },
    {
      name: "ONEUPTIME_URL",
      type: SettingType.String,
      owner: SettingOwner.Internal,
    },
    {
      name: "PORT",
      type: SettingType.String,
      description:
        "The port a service listens on inside its container. OneUptime sets it for each service: ONEUPTIME_HTTP_PORT is the port OneUptime is published on.",
      owner: SettingOwner.Internal,
    },
    {
      name: "PROBE_INGEST_URL",
      type: SettingType.String,
      owner: SettingOwner.Internal,
    },
    {
      name: "RUN_DATABASE_MIGRATIONS_ON_BOOT",
      type: SettingType.Boolean,
      defaultValue: "true",
      owner: SettingOwner.Internal,
    },
    {
      name: "TELEMETRY_WAL_HANDOFF_URL",
      type: SettingType.Url,
      description:
        "Where a pod hands the telemetry its write-ahead log still holds as it stops, when ClickHouse did not take it (#14872): the Kubernetes Service of pods that take telemetry, which keep it in their logs and write it to ClickHouse. The Helm chart sets it on the app's, the ingest's and the workers' pods; Docker Compose keeps the log on a volume instead (TELEMETRY_WAL_DIR).",
      owner: SettingOwner.Internal,
    },
    {
      name: "UPDATE_CHANNEL",
      type: SettingType.String,
      description:
        "The release channel the update check offers releases of (#12895): Docker Compose sets it to APP_TAG, the chart to updateCheck.channel.",
      helm: "updateCheck.channel",
      owner: SettingOwner.Internal,
    },
  ] as Array<SettingDefinition>,
};

export default InternalSettings;
