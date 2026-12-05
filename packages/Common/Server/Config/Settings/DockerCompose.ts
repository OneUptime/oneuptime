import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../Types/Configuration/Setting";

const DockerComposeSettings: SettingGroupDefinition = {
  id: "docker-compose",
  title: "Docker Compose",
  template: SettingTemplatePart.Advanced,
  settings: [
    {
      name: "ENVIRONMENT",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "production",
        comment: [
          "This supports test | production | development | ci. ",
          "Development is used for local development. Test is used for insider / beta / staging builds. Production is used for production ready app. ci is for testing in the CI/CD. ",
        ],
      },
    },
    {
      name: "COMPOSE_PROJECT_NAME",
      type: SettingType.String,
      readBy: [SettingReader.Compose],
      template: {
        value: "oneuptime",
        isNewBlock: true,
        comment: [
          "What is the name of the docker compose project. This is used to prefix the docker containers.",
        ],
      },
    },
    {
      name: "ONEUPTIME_COMPOSE_OVERLAY",
      type: SettingType.String,
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
        isNewBlock: true,
        comment: [
          "low-ram runs the low-RAM profile, docker-compose.low-ram.yml, for a server",
          "with 4 to 8 GB: monitoring, status pages, incidents and on-call, without",
          "telemetry, with SERVER_PRODUCTS=monitoring-and-status-pages. Every npm",
          "script, npm start and npm run update among them, adds it to",
          "docker-compose.yml (Scripts/Install/WithConfig.sh). Where Docker has less",
          "than 8 GB, the installer and npm start offer it and write the answer here:",
          "none keeps the full stack and is not asked again. Empty: the full stack. See",
          "https://oneuptime.com/docs/installation/docker-compose#low-ram-overlay-48-gb-servers",
        ],
      },
    },
    {
      name: "ONEUPTIME_CONFIG_FILE",
      type: SettingType.String,
      readBy: [SettingReader.Scripts],
    },
    {
      name: "ONEUPTIME_KEEP_OLD_DEFAULTS",
      type: SettingType.String,
      readBy: [SettingReader.Scripts],
    },
    {
      name: "ONEUPTIME_RUN_BACKUP",
      type: SettingType.String,
      readBy: [SettingReader.Scripts],
    },
    {
      name: "ONEUPTIME_SKIP_BACKUP",
      type: SettingType.String,
      readBy: [SettingReader.Scripts],
    },
    {
      name: "ONEUPTIME_SKIP_PREFLIGHT",
      type: SettingType.String,
      readBy: [SettingReader.Scripts],
    },
    {
      name: "ONEUPTIME_TIERS_ON_OTHER_HOSTS",
      type: SettingType.String,
      readBy: [SettingReader.Scripts],
    },
    {
      name: "ONEUPTIME_UPDATE_TO",
      type: SettingType.String,
      readBy: [SettingReader.Scripts],
    },
  ] as Array<SettingDefinition>,
};

export default DockerComposeSettings;
