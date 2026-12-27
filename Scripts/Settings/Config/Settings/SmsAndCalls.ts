import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingTemplatePart,
  SettingType,
} from "../../../../packages/Common/Types/Configuration/Setting";

const SmsAndCallsSettings: SettingGroupDefinition = {
  id: "sms-and-calls",
  title: "SMS and calls: the server's Twilio account",
  template: SettingTemplatePart.Advanced,
  settings: [
    {
      name: "GLOBAL_TWILIO_ACCOUNT_SID",
      type: SettingType.String,
      overridesPage: "/admin/settings/call-and-sms",
      helm: "twilio.accountSid",
      template: {
        value: "",
        comment: [
          "The Twilio account this server sends SMS and makes calls with, for projects",
          "that have none of their own, set here instead of in the Admin Dashboard",
          "(Settings > Call and SMS): for an installation set up from code. Set",
          "GLOBAL_TWILIO_ACCOUNT_SID and the account is the one these settings",
          "describe: the one saved in the Admin Dashboard is not used, and the Admin",
          "Dashboard shows this one, read-only. Leave it empty to keep setting the",
          "account up there. Something wrong with them (a number that is not a phone",
          "number, no auth token) keeps the account from sending until it is fixed:",
          "the app's log and the Admin Dashboard say what. After a change, run",
          "`npm run start` to recreate the containers.",
          "https://oneuptime.com/docs/self-hosted/twilio-integration",
        ],
      },
    },
    {
      name: "GLOBAL_TWILIO_AUTH_TOKEN",
      type: SettingType.Secret,
      overridesPage: "/admin/settings/call-and-sms",
      helm: "twilio.authToken",
      template: {
        value: "",
      },
    },
    {
      name: "GLOBAL_TWILIO_USED_FOR",
      type: SettingType.String,
      overridesPage: "/admin/settings/call-and-sms",
      helm: "twilio.usedFor",
      template: {
        value: "",
        comment: ["calls-and-sms (what empty means), sms-only or calls-only."],
      },
    },
    {
      name: "GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER",
      type: SettingType.String,
      overridesPage: "/admin/settings/call-and-sms",
      helm: "twilio.primaryPhoneNumber",
      template: {
        value: "",
        comment: [
          "The number calls go out from, with its country code: +14155550100. Not",
          "needed for sms-only.",
        ],
      },
    },
    {
      name: "GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS",
      type: SettingType.String,
      overridesPage: "/admin/settings/call-and-sms",
      helm: "twilio.secondaryPhoneNumbers",
      template: {
        value: "",
        comment: [
          "More numbers, comma-separated (+441234567890,+461234567890): one is used",
          "instead of the primary number when it matches the recipient's country code.",
        ],
      },
    },
    {
      name: "GLOBAL_TWILIO_SMS_PHONE_NUMBERS",
      type: SettingType.String,
      overridesPage: "/admin/settings/call-and-sms",
      helm: "twilio.smsPhoneNumbers",
      template: {
        value: "",
        comment: [
          "The numbers every SMS goes out from, comma-separated, for phone numbers that",
          "can only make calls. Required for sms-only; left empty, SMS go out from the",
          "same numbers as calls.",
        ],
      },
    },
    {
      name: "GLOBAL_TWILIO_CALL_VOICE",
      type: SettingType.String,
      overridesPage: "/admin/settings/call-and-sms",
      helm: "twilio.callVoice",
      template: {
        value: "",
        comment: [
          "The voice the server's calls speak with, with GLOBAL_TWILIO_ACCOUNT_SID or",
          "without it: Polly.Joanna-Neural, Polly.Matthew-Neural, Polly.Amy-Neural,",
          "Polly.Brian-Neural, Google.en-US-Neural2-F or Google.en-US-Neural2-J. A call",
          "to someone who reads OneUptime in another language speaks it, in a voice of",
          "that language of the same kind. Twilio charges the account extra for these",
          "voices. Set, it is the voice, and the Admin Dashboard shows it read-only;",
          "leave it empty to choose the voice there. Any other value leaves calls in",
          "the account's default voice, and the app's log and the Admin Dashboard say so.",
        ],
      },
    },
    {
      name: "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE",
      type: SettingType.Boolean,
      overridesPage: "/admin/settings/call-and-sms",
      helm: "twilio.letProjectsChooseCallVoice",
      template: {
        value: "",
        comment: [
          "Whether each project chooses the voice of its own calls through this account,",
          "with GLOBAL_TWILIO_ACCOUNT_SID or without it: true or false. Twilio charges",
          "the account for each project's voice. Set, it is the \"Let projects choose",
          'their call voice" switch, and the Admin Dashboard shows it locked; leave it',
          "empty to flip the switch there. Any other value keeps every project on the",
          "server's voice, and the app's log and the Admin Dashboard say so.",
        ],
      },
    },
    {
      name: "GLOBAL_SMS_PROVIDER",
      type: SettingType.String,
      overridesPage: "/admin/settings/call-and-sms",
      helm: "smsProvider.provider",
      template: {
        value: "",
        comment: [
          "Override the server's SMS provider independently of calls (mix-and-match):",
          "twilio, gateway, http-template, smpp, snpp, aws-end-user-messaging, aws-sns,",
          "telnyx, vonage, plivo, azure-acs or sinch. Leave empty to configure in Admin",
          "Dashboard > Settings > Call and SMS.",
        ],
      },
    },
    {
      name: "GLOBAL_SMS_PROVIDER_CONFIG_JSON",
      type: SettingType.String,
      overridesPage: "/admin/settings/call-and-sms",
      helm: "smsProvider.configJson",
      template: {
        value: "",
        comment: [
          "Non-secret JSON configuration object for GLOBAL_SMS_PROVIDER (for example",
          '`{"host":"smsc.internal","port":2775,"fromNumber":"+14155550100"}`).',
        ],
      },
    },
    {
      name: "GLOBAL_SMS_PROVIDER_SECRETS_JSON",
      type: SettingType.Secret,
      overridesPage: "/admin/settings/call-and-sms",
      helm: "smsProvider.secretsJson",
      template: {
        value: "",
        comment: [
          "Secret JSON credentials object for GLOBAL_SMS_PROVIDER (for example",
          '`{"systemId":"oneuptime","password":"..."}`).',
        ],
      },
    },
    {
      name: "GLOBAL_CALL_PROVIDER",
      type: SettingType.String,
      overridesPage: "/admin/settings/call-and-sms",
      helm: "callProvider.provider",
      template: {
        value: "",
        comment: [
          "Override the server's voice call provider independently of SMS (mix-and-match):",
          "twilio, gateway, http-template, aws-end-user-messaging, telnyx, vonage, plivo,",
          "azure-acs, sinch or sip-voice-gateway. Leave empty to configure in Admin",
          "Dashboard > Settings > Call and SMS.",
        ],
      },
    },
    {
      name: "GLOBAL_CALL_PROVIDER_CONFIG_JSON",
      type: SettingType.String,
      overridesPage: "/admin/settings/call-and-sms",
      helm: "callProvider.configJson",
      template: {
        value: "",
        comment: [
          "Non-secret JSON configuration object for GLOBAL_CALL_PROVIDER (for example",
          '`{"gatewayUrl":"http://sip-voice-gateway:3500","fromNumber":"+14155550100"}`).',
        ],
      },
    },
    {
      name: "GLOBAL_CALL_PROVIDER_SECRETS_JSON",
      type: SettingType.Secret,
      overridesPage: "/admin/settings/call-and-sms",
      helm: "callProvider.secretsJson",
      template: {
        value: "",
        comment: [
          "Secret JSON credentials object for GLOBAL_CALL_PROVIDER (for example",
          '`{"sharedSecret":"..."}`).',
        ],
      },
    },
    {
      name: "GLOBAL_TWILIO_AUTH_TOKEN_FILE",
      type: SettingType.String,
      overridesPage: "/admin/settings/call-and-sms",
      isSecret: false,
    },
    {
      name: "TWILIO_ACCOUNT_SID",
      type: SettingType.String,
      description:
        "The Twilio account a new server sends SMS and makes calls with.",
      startingValueOf: "/admin/settings/call-and-sms",
      isReadOnce: true,
    },
    {
      name: "TWILIO_AUTH_TOKEN",
      type: SettingType.Secret,
      description: "The auth token of a new server's Twilio account.",
      startingValueOf: "/admin/settings/call-and-sms",
      isReadOnce: true,
    },
    {
      name: "TWILIO_CA_BUNDLE",
      type: SettingType.String,
    },
    {
      name: "TWILIO_PHONE_NUMBER",
      type: SettingType.String,
      description: "The number a new server's SMS and calls come from.",
      startingValueOf: "/admin/settings/call-and-sms",
      isReadOnce: true,
    },
  ] as Array<SettingDefinition>,
};

export default SmsAndCallsSettings;
