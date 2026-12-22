import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingReader,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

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
    /*
     * Your own certificate for HOST (#12971), which the ingress serves in
     * place of one from Let's Encrypt (Nginx/HostCertificate.js). The app
     * reads only whether it is set: it then orders none for HOST.
     */
    {
      name: "SSL_CERTIFICATE_FILE",
      type: SettingType.String,
      description:
        "Your own certificate for HOST, followed by its chain: a PEM file in the certs folder beside config.env, which the ingress serves HOST over HTTPS with.",
      // A path to a public certificate, not a secret.
      isSecret: false,
      readBy: [
        SettingReader.App,
        SettingReader.Ingress,
        SettingReader.Scripts,
        SettingReader.Compose,
      ],
      helm: "ssl.certificate.existingSecret",
      template: {
        value: "",
      },
    },
    {
      name: "SSL_CERTIFICATE_KEY_FILE",
      type: SettingType.String,
      description:
        "The private key of SSL_CERTIFICATE_FILE, without a passphrase: a PEM file in the certs folder beside config.env.",
      // A path, not the key.
      isSecret: false,
      readBy: [
        SettingReader.Ingress,
        SettingReader.Scripts,
        SettingReader.Compose,
      ],
      helm: "ssl.certificate.existingSecret",
      template: {
        value: "",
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
        "The Let's Encrypt account's key: left empty, OneUptime makes one and keeps it in its database.",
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
