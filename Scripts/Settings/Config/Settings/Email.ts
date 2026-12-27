import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const EmailSettings: SettingGroupDefinition = {
  id: "email",
  title: "Email: the server's own email settings",
  template: SettingTemplatePart.Advanced,
  settings: [
    {
      name: "GLOBAL_EMAIL_SERVER_TYPE",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      helm: "email.serverType",
      template: {
        value: "",
        comment: [
          "How this server sends its own email, set here instead of in the Admin",
          "Dashboard (Settings > Notifications > Emails): for an installation set up",
          "from code. Set GLOBAL_EMAIL_SERVER_TYPE and the settings are the ones these",
          "describe: the ones saved in the Admin Dashboard are not used, and the Admin",
          "Dashboard shows these, read-only. Leave it empty to keep setting email up",
          "there. Only the settings the server type reads are used. Something wrong",
          "with them (a port that is not a number, a missing password) keeps the server",
          "from sending email until it is fixed: the app's log and the Admin Dashboard",
          "say what. After a change, run `npm run start` to recreate the containers.",
          "https://oneuptime.com/docs/emails/email-providers#set-the-servers-email-with-environment-variables",
          "custom-smtp (your own mail server, or Microsoft Graph), sendgrid,",
          "amazon-ses, mailgun, postmark or resend.",
        ],
      },
    },
    {
      name: "GLOBAL_EMAIL_FROM_EMAIL",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      helm: "email.fromEmail",
      template: {
        value: "",
        comment: [
          "The address every email comes from, such as alerts@example.com.",
        ],
      },
    },
    {
      name: "GLOBAL_EMAIL_FROM_NAME",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      helm: "email.fromName",
      template: {
        value: "",
        comment: [
          "The name every email comes from. Required for custom-smtp and sendgrid; the",
          "others send with the product's name when it is empty.",
        ],
      },
    },
    {
      name: "GLOBAL_EMAIL_SMTP_TRANSPORT",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      helm: "email.smtp.transport",
      template: {
        value: "",
        comment: [
          "custom-smtp: smtp (what empty means), or microsoft-graph to send through",
          "Microsoft Graph with the OAuth app below instead of a mail server.",
        ],
      },
    },
    {
      name: "GLOBAL_EMAIL_SMTP_HOST",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      helm: "email.smtp.host",
      template: {
        value: "",
        comment: [
          "The mail server, such as smtp.example.com, and its port, such as 587.",
        ],
      },
    },
    {
      name: "GLOBAL_EMAIL_SMTP_PORT",
      type: SettingType.Integer,
      overridesPage: "/admin/settings/smtp",
      helm: "email.smtp.port",
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_EMAIL_SMTP_REQUIRE_TLS",
      type: SettingType.Boolean,
      overridesPage: "/admin/settings/smtp",
      helm: "email.smtp.requireTls",
      template: {
        value: "",
        comment: [
          "true to send only over an encrypted connection with a valid certificate;",
          "empty means false. Port 465 is always encrypted.",
        ],
      },
    },
    {
      name: "GLOBAL_EMAIL_SMTP_AUTH_TYPE",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      isSecret: false,
      helm: "email.smtp.authType",
      template: {
        value: "",
        comment: [
          "username-and-password (what empty means), oauth or none. The username is",
          "the mailbox to sign in as, which oauth needs too. With",
          "username-and-password, leave both the username and the password empty to",
          "send without signing in.",
        ],
      },
    },
    {
      name: "GLOBAL_EMAIL_SMTP_USERNAME",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      isSecret: true,
      helm: "email.smtp.username",
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_EMAIL_SMTP_PASSWORD",
      type: SettingType.Secret,
      overridesPage: "/admin/settings/smtp",
      helm: "email.smtp.password",
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      isSecret: false,
      helm: "email.smtp.oauth.providerType",
      template: {
        value: "",
        comment: [
          "The OAuth app, for oauth or microsoft-graph. client-credentials (what empty",
          "means) or jwt-bearer; for jwt-bearer, the client secret is the private key",
          "in PEM format.",
        ],
      },
    },
    {
      name: "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      isSecret: true,
      helm: "email.smtp.oauth.clientId",
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET",
      type: SettingType.Secret,
      overridesPage: "/admin/settings/smtp",
      helm: "email.smtp.oauth.clientSecret",
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      isSecret: false,
      helm: "email.smtp.oauth.tokenUrl",
      template: {
        value: "",
        comment: [
          "Such as https://login.microsoftonline.com/<tenant>/oauth2/v2.0/token.",
        ],
      },
    },
    {
      name: "GLOBAL_EMAIL_SMTP_OAUTH_SCOPE",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      isSecret: false,
      helm: "email.smtp.oauth.scope",
      template: {
        value: "",
        comment: ["Such as https://outlook.office365.com/.default."],
      },
    },
    {
      name: "GLOBAL_EMAIL_SENDGRID_API_KEY",
      type: SettingType.Secret,
      overridesPage: "/admin/settings/smtp",
      helm: "email.sendgrid.apiKey",
      template: {
        value: "",
        comment: ["sendgrid: an API key with Mail Send access."],
      },
    },
    {
      name: "GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      isSecret: false,
      helm: "email.amazonSes.authenticationType",
      template: {
        value: "",
        comment: [
          "amazon-ses: access-key (what empty means), or server-iam-role to sign in as",
          "the IAM role AWS gives the server, with no key.",
        ],
      },
    },
    {
      name: "GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      isSecret: true,
      helm: "email.amazonSes.accessKeyId",
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY",
      type: SettingType.Secret,
      overridesPage: "/admin/settings/smtp",
      helm: "email.amazonSes.secretAccessKey",
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_EMAIL_AMAZON_SES_REGION",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      helm: "email.amazonSes.region",
      template: {
        value: "",
        comment: ["The Region your sender is verified in, such as us-east-1."],
      },
    },
    {
      name: "GLOBAL_EMAIL_MAILGUN_API_KEY",
      type: SettingType.Secret,
      overridesPage: "/admin/settings/smtp",
      helm: "email.mailgun.apiKey",
      template: {
        value: "",
        comment: [
          "mailgun: the API key, the sending domain (such as mg.example.com), and its",
          "region: us (what empty means) or eu.",
        ],
      },
    },
    {
      name: "GLOBAL_EMAIL_MAILGUN_DOMAIN",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      helm: "email.mailgun.domain",
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_EMAIL_MAILGUN_REGION",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      helm: "email.mailgun.region",
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN",
      type: SettingType.Secret,
      overridesPage: "/admin/settings/smtp",
      helm: "email.postmark.serverToken",
      template: {
        value: "",
        comment: ["postmark: the server API token."],
      },
    },
    {
      name: "GLOBAL_EMAIL_RESEND_API_KEY",
      type: SettingType.Secret,
      overridesPage: "/admin/settings/smtp",
      helm: "email.resend.apiKey",
      template: {
        value: "",
        comment: ["resend: an API key with sending access."],
      },
    },
    {
      name: "GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY_FILE",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      isSecret: false,
    },
    {
      name: "GLOBAL_EMAIL_MAILGUN_API_KEY_FILE",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      isSecret: false,
    },
    {
      name: "GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN_FILE",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      isSecret: false,
    },
    {
      name: "GLOBAL_EMAIL_RESEND_API_KEY_FILE",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      isSecret: false,
    },
    {
      name: "GLOBAL_EMAIL_SENDGRID_API_KEY_FILE",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      isSecret: false,
    },
    {
      name: "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET_FILE",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      isSecret: false,
    },
    {
      name: "GLOBAL_EMAIL_SMTP_PASSWORD_FILE",
      type: SettingType.String,
      overridesPage: "/admin/settings/smtp",
      isSecret: false,
    },
    {
      name: "MAIL_HTTP_MAX_IN_FLIGHT_PER_CONFIG",
      type: SettingType.Integer,
      description:
        "The requests to a mail service's API (Amazon SES, SendGrid, Postmark, Mailgun, Resend, Microsoft Graph) one mail configuration has in flight at once in a server process.",
      defaultValue: "10",
      min: 1,
    },
    {
      name: "SENDGRID_API_KEY",
      type: SettingType.Secret,
      description:
        "The SendGrid API key a new server sends its own email with.",
      startingValueOf: "/admin/settings/smtp",
      isReadOnce: true,
    },
    {
      name: "SMTP_EMAIL",
      type: SettingType.String,
      description:
        "The address a new server's own email comes from, when SMTP_FROM_EMAIL is not set.",
      startingValueOf: "/admin/settings/smtp",
      isReadOnce: true,
    },
    {
      name: "SMTP_FROM_EMAIL",
      type: SettingType.String,
      description: "The address a new server's own email comes from.",
      startingValueOf: "/admin/settings/smtp",
      isReadOnce: true,
    },
    {
      name: "SMTP_FROM_NAME",
      type: SettingType.String,
      description: "The name a new server's own email comes from.",
      startingValueOf: "/admin/settings/smtp",
      isReadOnce: true,
    },
    {
      name: "SMTP_HOST",
      type: SettingType.String,
      description: "The mail server a new server sends its own email through.",
      startingValueOf: "/admin/settings/smtp",
      isReadOnce: true,
    },
    {
      name: "SMTP_IS_SECURE",
      type: SettingType.Boolean,
      description:
        "Whether a new server sends its own email over an encrypted connection only.",
      defaultValue: "false",
      startingValueOf: "/admin/settings/smtp",
      isReadOnce: true,
    },
    {
      name: "SMTP_PASSWORD",
      type: SettingType.Secret,
      description:
        "The password a new server signs in to its mail server with.",
      startingValueOf: "/admin/settings/smtp",
      isReadOnce: true,
    },
    {
      name: "SMTP_PORT",
      type: SettingType.String,
      description: "The port of a new server's mail server.",
      startingValueOf: "/admin/settings/smtp",
      isReadOnce: true,
    },
    {
      name: "SMTP_USERNAME",
      type: SettingType.String,
      description:
        "The user name a new server signs in to its mail server with.",
      isSecret: true,
      startingValueOf: "/admin/settings/smtp",
      isReadOnce: true,
    },
  ] as Array<SettingDefinition>,
};

export default EmailSettings;
