import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const VersionSettings: SettingGroupDefinition = {
  id: "version",
  title: "Version and edition",
  template: SettingTemplatePart.Start,
  settings: [
    {
      name: "APP_TAG",
      type: SettingType.String,
      description:
        "The release of OneUptime's images to run, and with it the edition.",
      readBy: [SettingReader.Scripts],
      helm: "image.type",
      template: {
        value: "release",
      },
    },
    {
      name: "IS_ENTERPRISE_EDITION",
      type: SettingType.Boolean,
      description:
        "No longer read: the image APP_TAG picks decides the edition.",
      defaultValue: "false",
      isExact: true,
      helm: "image.type",
      template: {
        value: "false",
      },
    },
    {
      // Docker Compose's image names and the scripts' backup images (#12978).
      name: "IMAGE_REGISTRY",
      type: SettingType.String,
      description:
        "The registry every image is pulled from instead of Docker Hub, each under its own name: for a server that cannot reach Docker Hub.",
      readBy: [SettingReader.Compose, SettingReader.Scripts],
      helm: "global.imageRegistry",
      guide: "/docs/installation/air-gapped#use-your-own-registry",
      template: {
        value: "",
      },
    },
    {
      name: "ENTERPRISE_LICENSE_SERVER_URL",
      type: SettingType.String,
      description: "Where the Enterprise Edition checks its license.",
    },
    {
      name: "ENTERPRISE_LICENSE_TOKEN",
      type: SettingType.String,
      isSecret: true,
      description:
        "A signed Ed25519 offline Enterprise license token supplied declaratively via environment variable instead of the Admin Dashboard.",
      guide:
        "/docs/self-hosted/enterprise#declarative-gitops-offline-licensing",
    },
    {
      name: "ENTERPRISE_LICENSE_TOKEN_FILE",
      type: SettingType.String,
      description:
        "Path to a mounted file holding a signed Ed25519 offline Enterprise license token; re-read every 60 seconds for zero-downtime secret rotation.",
      helm: "enterpriseLicense.offlineToken.existingSecret.name",
      guide:
        "/docs/self-hosted/enterprise#declarative-gitops-offline-licensing",
    },
    {
      name: "ONEUPTIME_ALLOW_MAJOR_SKIP",
      type: SettingType.String,
      description: "Lets npm run update skip a major release.",
      readBy: [SettingReader.App, SettingReader.Scripts],
      // On Kubernetes, migrate.allowMajorSkip sets it on the migrate Job.
      forOneRunOf: "npm run update",
    },
    {
      name: "SKIP_PRE_UPGRADE_BACKUP",
      type: SettingType.Boolean,
      description:
        "Lets an upgrade migrate without the backup the Enterprise Edition's backups take before its migrations.",
      defaultValue: "false",
      readBy: [SettingReader.App, SettingReader.Scripts],
      helm: "migrate.preUpgradeBackup.skip",
    },
  ] as Array<SettingDefinition>,
};

export default VersionSettings;
