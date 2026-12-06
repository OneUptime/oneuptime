import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingTemplatePart,
  SettingType,
} from "../../../Types/Configuration/Setting";

const HttpsSettings: SettingGroupDefinition = {
  id: "https",
  title: "HTTPS",
  template: SettingTemplatePart.Start,
  settings: [
    {
      name: "PROVISION_SSL",
      type: SettingType.Boolean,
      description:
        "Whether OneUptime gets and renews a certificate for HOST from Let's Encrypt itself.",
      defaultValue: "false",
      isExact: true,
      isSecret: false,
      helm: "ssl.provision",
      template: {
        value: "false",
      },
    },
    {
      name: "HTTP_PROTOCOL",
      type: SettingType.Enum,
      description:
        "How people reach OneUptime: http, or https once it has a certificate.",
      defaultValue: "http",
      values: ["http", "https"],
      isExact: true,
      helm: "httpProtocol",
      template: {
        value: "http",
      },
    },
    {
      name: "HSTS_MAX_AGE_SECONDS",
      type: SettingType.String,
      description:
        "How long a browser keeps to HTTPS for HOST once OneUptime has told it to.",
      helm: null,
      template: {
        value: "31536000",
      },
    },
    {
      name: "LETS_ENCRYPT_NOTIFICATION_EMAIL",
      type: SettingType.String,
      description:
        "Where Let's Encrypt writes when a certificate is about to expire.",
      defaultValue: "notifications@example.com",
      helm: "letsEncrypt.email",
      template: {
        value: "",
      },
    },
    {
      name: "LETS_ENCRYPT_ACCOUNT_KEY",
      type: SettingType.Secret,
      description:
        "The Let's Encrypt account's key: npm start makes one when PROVISION_SSL=true.",
      helm: "letsEncrypt.accountKey",
      template: {
        value: "",
      },
    },
    {
      name: "LETS_ENCRYPT_ACCOUNT_KEY_FILE",
      type: SettingType.String,
      description:
        "A file that holds LETS_ENCRYPT_ACCOUNT_KEY, read in its place.",
      isSecret: false,
    },
  ] as Array<SettingDefinition>,
};

export default HttpsSettings;
