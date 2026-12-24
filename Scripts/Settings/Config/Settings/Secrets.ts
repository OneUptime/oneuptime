import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingRestart,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const SecretsSettings: SettingGroupDefinition = {
  id: "secrets",
  title: "Secrets",
  template: SettingTemplatePart.Start,
  settings: [
    {
      name: "ONEUPTIME_SECRET",
      type: SettingType.Secret,
      description:
        "Signs what OneUptime's services send each other: the same in every one of them.",
      helm: "oneuptimeSecret",
      template: {
        value: "please-change-this-to-random-value",
      },
    },
    {
      name: "REGISTER_PROBE_KEY",
      type: SettingType.Secret,
      description: "The key a probe of your own registers with.",
      readBy: [SettingReader.App, SettingReader.Probe],
      helm: "registerProbeKey",
      template: {
        value: "please-change-this-to-random-value",
      },
    },
    {
      name: "DATABASE_PASSWORD",
      type: SettingType.Secret,
      restart: SettingRestart.Recreate,
      guide: "/docs/installation/docker-compose#change-the-database-password",
      description: "PostgreSQL's password.",
      defaultValue: "password",
      readBy: [SettingReader.App, SettingReader.Datastore],
      helm: ["externalPostgres.password", "postgresql.auth.postgresPassword"],
      template: {
        value: "please-change-this-to-random-value",
      },
    },
    {
      name: "CLICKHOUSE_PASSWORD",
      type: SettingType.Secret,
      description: "ClickHouse's password.",
      defaultValue: "password",
      readBy: [SettingReader.App, SettingReader.Datastore],
      helm: ["externalClickhouse.password", "clickhouse.auth.password"],
      template: {
        value: "please-change-this-to-random-value",
      },
    },
    {
      name: "VALKEY_PASSWORD",
      type: SettingType.Secret,
      description: "Valkey's password.",
      readBy: [SettingReader.App, SettingReader.Datastore],
      helm: ["externalValkey.password", "valkey.auth.password"],
      template: {
        value: "please-change-this-to-random-value",
      },
    },
    {
      name: "ENCRYPTION_SECRET",
      type: SettingType.Secret,
      restart: SettingRestart.Recreate,
      guide: "/docs/self-hosted/secrets#rotate-encryption_secret",
      description:
        "Encrypts the credentials OneUptime stores: keep it, and back it up with the database.",
      defaultValue: "secret",
      helm: "encryptionSecret",
      template: {
        value: "please-change-this-to-random-value",
      },
    },
    {
      name: "GLOBAL_PROBE_1_KEY",
      type: SettingType.Secret,
      description: "The key of the first probe Docker Compose runs.",
      readBy: [SettingReader.Probe],
      helm: "probes.one.key",
      template: {
        value: "probe-1-please-change-this-to-random-value",
      },
    },
    {
      name: "GLOBAL_PROBE_2_KEY",
      type: SettingType.Secret,
      description: "The key of the second probe Docker Compose runs.",
      readBy: [SettingReader.Probe],
      template: {
        value: "probe-2-please-change-this-to-random-value",
      },
    },
    {
      name: "ONEUPTIME_SETUP_TOKEN",
      type: SettingType.Secret,
      description:
        "Only a sign-up link that holds it creates a new server's first account.",
      readBy: [SettingReader.App, SettingReader.Scripts],
      template: {
        value: "please-change-this-to-random-value",
      },
    },
    {
      name: "ALLOW_ENCRYPTION_SECRET_MISMATCH",
      type: SettingType.Boolean,
      description:
        "Starts OneUptime even when ENCRYPTION_SECRET does not match the one the data was written with.",
      isSecret: false,
    },
    {
      name: "CLICKHOUSE_PASSWORD_FILE",
      type: SettingType.String,
      description: "A file that holds CLICKHOUSE_PASSWORD, read in its place.",
      isSecret: false,
    },
    {
      name: "DATABASE_PASSWORD_FILE",
      type: SettingType.String,
      restart: SettingRestart.Recreate,
      guide: "/docs/installation/docker-compose#change-the-database-password",
      description: "A file that holds DATABASE_PASSWORD, read in its place.",
      isSecret: false,
    },
    {
      name: "ENCRYPTION_SECRET_FILE",
      type: SettingType.String,
      restart: SettingRestart.Recreate,
      guide: "/docs/self-hosted/secrets#rotate-encryption_secret",
      description: "A file that holds ENCRYPTION_SECRET, read in its place.",
      isSecret: false,
    },
    {
      name: "ENCRYPTION_SECRET_PREVIOUS",
      type: SettingType.Secret,
      description:
        "The ENCRYPTION_SECRET before a rotation, read while the rotation runs.",
    },
    {
      name: "ENCRYPTION_SECRET_PREVIOUS_FILE",
      type: SettingType.String,
      description:
        "A file that holds ENCRYPTION_SECRET_PREVIOUS, read in its place.",
      helm: "encryptionSecretRotation.previousSecret.file",
      isSecret: false,
    },
    {
      name: "ONEUPTIME_SECRET_FILE",
      type: SettingType.String,
      description: "A file that holds ONEUPTIME_SECRET, read in its place.",
      isSecret: false,
    },
    {
      name: "REGISTER_PROBE_KEY_FILE",
      type: SettingType.String,
      description: "A file that holds REGISTER_PROBE_KEY, read in its place.",
      isSecret: false,
    },
    {
      name: "VALKEY_PASSWORD_FILE",
      type: SettingType.String,
      description: "A file that holds VALKEY_PASSWORD, read in its place.",
      isSecret: false,
    },
  ] as Array<SettingDefinition>,
};

export default SecretsSettings;
