import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const DockerComposeSettings: SettingGroupDefinition = {
  id: "docker-compose",
  title: "Docker Compose",
  template: SettingTemplatePart.Advanced,
  settings: [
    /*
     * The server's IsDevelopment and IsTest, and the ingress's certificate
     * checks: Compose hands it to the containers beside NODE_ENV, and the
     * chart sets both from nodeEnvironment (#13036).
     */
    {
      name: "ENVIRONMENT",
      type: SettingType.String,
      readBy: [SettingReader.Compose, SettingReader.App, SettingReader.Ingress],
      helm: "nodeEnvironment",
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
    // npm start schedules npm run doctor -- --report (Scripts/Install/DoctorSchedule.js, #12820).
    {
      name: "DOCTOR_SCHEDULE",
      type: SettingType.String,
      description:
        "How often npm run doctor -- --report checks this server and tells OneUptime Health what it found: 5m, 10m, 15m, 30m or 1h, or off.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "15m",
        isNewBlock: true,
        comment: [
          "How often `npm run doctor -- --report` checks this server - its containers,",
          "its disk, the certificate people get - and tells OneUptime Health what it",
          "found (Admin Dashboard > OneUptime Health > Seen from the host), which says",
          "when its reports stop: 5m, 10m, 15m, 30m or 1h. npm start schedules it: a",
          "systemd timer (oneuptime-doctor.timer) as root, else",
          "/etc/cron.d/oneuptime-doctor, else your crontab. off removes the schedule",
          "at the next npm start. See",
          "https://oneuptime.com/docs/self-hosted/oneuptime-health#seen-from-the-host-and-the-cluster",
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
    // npm run update and npm run rollback (Scripts/Install/OldImages.js, #12845).
    {
      name: "ONEUPTIME_KEEP_OLD_IMAGES",
      type: SettingType.String,
      description:
        "true keeps the images of the release npm run update or npm run rollback left behind.",
      readBy: [SettingReader.Scripts],
    },
    // npm run update (Scripts/Install/Update.js), for one run (#13036).
    {
      name: "ONEUPTIME_RUN_BACKUP",
      type: SettingType.String,
      description:
        "true has npm run update back up the database before it changes anything.",
      readBy: [SettingReader.Scripts],
      forOneRunOf: "npm run update",
    },
    // npm run finish-setup (Scripts/Install/FinishSetup.js, #12847).
    {
      name: "ONEUPTIME_SETUP_WAIT_SECONDS",
      type: SettingType.Duration,
      defaultValue: "300",
      min: 0,
      description:
        "How long npm run finish-setup waits for the certificate, a global probe and the admin account, in seconds.",
      readBy: [SettingReader.Scripts],
      forOneRunOf: "npm run finish-setup",
    },
    {
      name: "ONEUPTIME_SKIP_BACKUP",
      type: SettingType.String,
      description:
        "true has npm run update go on without the backup it takes first.",
      readBy: [SettingReader.Scripts],
      forOneRunOf: "npm run update",
    },
    // npm run update (Scripts/Install/OldImages.js, #12845).
    {
      name: "ONEUPTIME_SKIP_DISK_CHECK",
      type: SettingType.String,
      description:
        "true lets npm run update pull the new release's images when the disk has less room than they need.",
      readBy: [SettingReader.Scripts],
    },
    // npm run upgrade (Scripts/Install/Upgrade.js, #12894).
    {
      name: "ONEUPTIME_UPGRADE_ACCEPT_FINDINGS",
      type: SettingType.String,
      description:
        "true lets npm run upgrade start when npm run doctor finds something to fix.",
      readBy: [SettingReader.Scripts],
      forOneRunOf: "npm run upgrade",
    },
    /*
     * npm start (Scripts/Install/Preflight.js): from config.env too (#13036).
     * npm run update, npm run rollback and npm run upgrade read it too, for
     * the checks they run before they pull (Scripts/Install/PullImages.js,
     * #13109).
     */
    {
      name: "ONEUPTIME_SKIP_PREFLIGHT",
      type: SettingType.String,
      description:
        "true starts OneUptime without npm start's checks of this server, and skips the checks npm run update, npm run rollback and npm run upgrade run before they pull the images: in config.env for every run, or for one run, ONEUPTIME_SKIP_PREFLIGHT=true npm start.",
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
      description:
        "The release npm run update moves to, such as 18.3.0, instead of the newest one APP_TAG follows.",
      readBy: [SettingReader.Scripts],
      forOneRunOf: "npm run update",
    },
    {
      // npm run update and rollback from a release bundle (Scripts/Install/ReleaseBundle.js, #12978).
      name: "ONEUPTIME_UPDATE_BUNDLE",
      type: SettingType.String,
      description:
        "The folder of a release bundle air-gap.sh save --compose made, which npm run update and npm run rollback take the release from, with no network.",
      readBy: [SettingReader.Scripts],
      forOneRunOf: "npm run update",
      guide: "/docs/installation/air-gapped#update-from-a-bundle",
    },
  ] as Array<SettingDefinition>,
};

export default DockerComposeSettings;
