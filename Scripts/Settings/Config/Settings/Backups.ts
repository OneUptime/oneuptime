import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const BackupsSettings: SettingGroupDefinition = {
  id: "backups",
  title: "Backups",
  template: SettingTemplatePart.Start,
  settings: [
    {
      name: "DATABASE_PUBLISHED_PORT",
      type: SettingType.Integer,
      description:
        "The port PostgreSQL is published on, on this server's loopback address only.",
      defaultValue: "5400",
      readBy: [SettingReader.Compose, SettingReader.Scripts],
      template: {
        value: "5400",
      },
    },
    {
      name: "DATABASE_BACKUP_DIRECTORY",
      type: SettingType.String,
      description: "Where npm run backup writes its dumps.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "./Backups",
      },
    },
    {
      name: "DATABASE_BACKUP_HOST",
      type: SettingType.String,
      description: "The PostgreSQL npm run backup dumps.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "localhost",
      },
    },
    {
      name: "DATABASE_BACKUP_PORT",
      type: SettingType.String,
      description: "The port of the PostgreSQL npm run backup dumps.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "DATABASE_BACKUP_NAME",
      type: SettingType.String,
      description: "The database npm run backup dumps.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "oneuptimedb",
      },
    },
    {
      name: "DATABASE_BACKUP_USERNAME",
      type: SettingType.String,
      description: "The user npm run backup dumps the database as.",
      isSecret: true,
      readBy: [SettingReader.Scripts],
      template: {
        value: "postgres",
      },
    },
    {
      name: "DATABASE_BACKUP_PASSWORD",
      type: SettingType.Secret,
      description: "That user's password.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "BACKUP_KEEP_DAYS",
      type: SettingType.String,
      description: "How many days of backups npm run backup keeps.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "14",
      },
    },
    {
      name: "BACKUP_SCHEDULE",
      type: SettingType.String,
      description: "Whether npm start schedules npm run backup every day.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "daily",
      },
    },
    {
      name: "BACKUP_AT",
      type: SettingType.String,
      description:
        "When the daily backup runs, as HH:MM in this server's time.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "03:00",
      },
    },
    {
      name: "BACKUP_VERIFY",
      type: SettingType.String,
      description:
        "Whether npm run backup checks once a week that a backup restores: weekly, or empty for never.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "BACKUP_OFFSITE_DESTINATION",
      type: SettingType.String,
      description: "Where each backup is copied off this server.",
      isSecret: true,
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "BACKUP_OFFSITE_ENDPOINT",
      type: SettingType.String,
      description: "The S3-compatible endpoint of that destination.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "BACKUP_OFFSITE_REGION",
      type: SettingType.String,
      description: "The region of that destination.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "BACKUP_OFFSITE_ACCESS_KEY_ID",
      type: SettingType.String,
      description: "The access key of that destination.",
      isSecret: true,
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "BACKUP_OFFSITE_SECRET_ACCESS_KEY",
      type: SettingType.Secret,
      description: "The secret of that access key.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "BACKUP_OFFSITE_SSH_KEY",
      type: SettingType.Secret,
      description: "The SSH key for an SFTP destination.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "BACKUP_OFFSITE_INCLUDE_CONFIG",
      type: SettingType.String,
      description: "Whether config.env is copied there too, encrypted.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "false",
      },
    },
    {
      name: "BACKUP_OFFSITE_PASSPHRASE",
      type: SettingType.String,
      description: "The passphrase config.env is encrypted with there.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "CLICKHOUSE_NATIVE_BACKUP",
      type: SettingType.String,
      description: "Whether npm run backup backs up ClickHouse too.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "false",
      },
    },
    {
      name: "CLICKHOUSE_BACKUP_DESTINATION",
      type: SettingType.String,
      description: "Where ClickHouse's backup goes.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "DATABASE_RESTORE_HOST",
      type: SettingType.String,
      description: "The PostgreSQL npm run restore restores into.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "host.docker.internal",
      },
    },
    {
      name: "DATABASE_RESTORE_DIRECTORY",
      type: SettingType.String,
      description: "Where npm run restore finds the dump.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "./Backups",
      },
    },
    {
      name: "DATABASE_RESTORE_PORT",
      type: SettingType.String,
      description: "The port of the PostgreSQL npm run restore restores into.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "DATABASE_RESTORE_NAME",
      type: SettingType.String,
      description: "The database npm run restore restores into.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "oneuptimedb",
      },
    },
    {
      name: "DATABASE_RESTORE_USERNAME",
      type: SettingType.String,
      description: "The user npm run restore restores as.",
      isSecret: true,
      readBy: [SettingReader.Scripts],
      template: {
        value: "postgres",
      },
    },
    {
      name: "DATABASE_RESTORE_PASSWORD",
      type: SettingType.Secret,
      description: "That user's password.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
    {
      name: "DATABASE_RESTORE_FILENAME",
      type: SettingType.String,
      description: "The dump npm run restore restores.",
      readBy: [SettingReader.Scripts],
      template: {
        value: "",
      },
    },
  ] as Array<SettingDefinition>,
};

export default BackupsSettings;
