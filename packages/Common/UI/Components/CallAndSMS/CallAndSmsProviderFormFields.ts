import { JSONObject } from "../../../Types/JSON";
import IconProp from "../../../Types/Icon/IconProp";
import CallAndSmsProviderTypes, {
  CallAndSmsProviderCapabilities,
  CallAndSmsProviderType,
} from "../../../Types/CallAndSMS/CallAndSmsProviderType";
import { TwilioMessageKind } from "../../../Utils/Project/TwilioAccount";
import SavedCredentials, {
  removeStoredFieldName,
} from "../../../Utils/SavedCredentials";
import { CardSelectOption } from "../CardSelect/CardSelect";

export type ProviderFieldInputType =
  | "text"
  | "password"
  | "number"
  | "url"
  | "textarea"
  | "select"
  | "toggle";

export interface ProviderFieldSelectOption {
  value: string;
  label: string;
}

export interface CallAndSmsProviderFieldSpec {
  key: string;
  title: string;
  exampleValue?: string | undefined;
  inputType: ProviderFieldInputType;
  isSecret: boolean;
  required?: boolean | undefined;
  advanced?: boolean | undefined;
  options?: ReadonlyArray<ProviderFieldSelectOption> | undefined;
  channel?: "both" | "sms" | "call" | undefined;
  showIf?:
    | ((
        values: Record<string, string | number | boolean | undefined>,
      ) => boolean)
    | undefined;
}

const isTokenExchangeEnabled: (
  values: Record<string, string | number | boolean | undefined>,
) => boolean = (
  values: Record<string, string | number | boolean | undefined>,
): boolean => {
  const mode: string = String(values["tokenAuthMode"] || "none").trim();
  return mode === "oauth2-client-credentials" || mode === "custom-login";
};

const isOAuth2ClientCredentials: (
  values: Record<string, string | number | boolean | undefined>,
) => boolean = (
  values: Record<string, string | number | boolean | undefined>,
): boolean => {
  return (
    String(values["tokenAuthMode"] || "none").trim() ===
    "oauth2-client-credentials"
  );
};

const isCustomLoginTokenAuth: (
  values: Record<string, string | number | boolean | undefined>,
) => boolean = (
  values: Record<string, string | number | boolean | undefined>,
): boolean => {
  return String(values["tokenAuthMode"] || "none").trim() === "custom-login";
};

const PROVIDER_ICONS: Readonly<Record<CallAndSmsProviderType, IconProp>> = {
  [CallAndSmsProviderType.Twilio]: IconProp.Phone,
  [CallAndSmsProviderType.Gateway]: IconProp.GlobeAlt,
  [CallAndSmsProviderType.HttpTemplate]: IconProp.Code,
  [CallAndSmsProviderType.Smpp]: IconProp.Server,
  [CallAndSmsProviderType.Snpp]: IconProp.Bell,
  [CallAndSmsProviderType.AwsEndUserMessaging]: IconProp.Cloud,
  [CallAndSmsProviderType.AmazonSns]: IconProp.Cloud,
  [CallAndSmsProviderType.Telnyx]: IconProp.Phone,
  [CallAndSmsProviderType.Vonage]: IconProp.Phone,
  [CallAndSmsProviderType.Plivo]: IconProp.Phone,
  [CallAndSmsProviderType.AzureCommunicationServices]: IconProp.Cloud,
  [CallAndSmsProviderType.Sinch]: IconProp.Phone,
  [CallAndSmsProviderType.SipVoiceGateway]: IconProp.Call,
};

const PRODUCT_NAME_PROVIDERS: ReadonlySet<CallAndSmsProviderType> = new Set([
  CallAndSmsProviderType.Twilio,
  CallAndSmsProviderType.Smpp,
  CallAndSmsProviderType.Snpp,
  CallAndSmsProviderType.AwsEndUserMessaging,
  CallAndSmsProviderType.AmazonSns,
  CallAndSmsProviderType.Telnyx,
  CallAndSmsProviderType.Vonage,
  CallAndSmsProviderType.Plivo,
  CallAndSmsProviderType.AzureCommunicationServices,
  CallAndSmsProviderType.Sinch,
]);

export function isProviderTitleProductName(
  providerType: CallAndSmsProviderType,
): boolean {
  return PRODUCT_NAME_PROVIDERS.has(providerType);
}

export function getProviderChannelLabel(
  cap: CallAndSmsProviderCapabilities,
): string {
  if (cap.supportsSms && cap.supportsCall) {
    return "Calls and SMS";
  }

  if (cap.supportsSms) {
    return "SMS only";
  }

  return "Calls only";
}

export function getProviderCardOption(
  providerType: CallAndSmsProviderType,
): CardSelectOption {
  const cap: CallAndSmsProviderCapabilities =
    CallAndSmsProviderTypes.getCapabilities(providerType);

  return {
    value: providerType,
    title: cap.label,
    isTitleProductName: isProviderTitleProductName(providerType),
    description: getProviderChannelLabel(cap),
    icon: PROVIDER_ICONS[providerType],
  };
}

export function getSmsProviderCardOptions(options?: {
  excludeTwilio?: boolean | undefined;
}): Array<CardSelectOption> {
  return CallAndSmsProviderTypes.getSmsProviders()
    .filter((providerType: CallAndSmsProviderType): boolean => {
      return options?.excludeTwilio
        ? providerType !== CallAndSmsProviderType.Twilio
        : true;
    })
    .map(getProviderCardOption);
}

export function getCallProviderCardOptions(options?: {
  excludeTwilio?: boolean | undefined;
}): Array<CardSelectOption> {
  return CallAndSmsProviderTypes.getCallProviders()
    .filter((providerType: CallAndSmsProviderType): boolean => {
      return options?.excludeTwilio
        ? providerType !== CallAndSmsProviderType.Twilio
        : true;
    })
    .map(getProviderCardOption);
}

export function getProvidersByCategory(
  kind?: TwilioMessageKind | undefined,
  options?: { excludeTwilio?: boolean | undefined },
): {
  cloud: Array<CallAndSmsProviderType>;
  selfHosted: Array<CallAndSmsProviderType>;
} {
  const list: Array<CallAndSmsProviderType> =
    kind === TwilioMessageKind.SMS
      ? CallAndSmsProviderTypes.getSmsProviders()
      : kind === TwilioMessageKind.Call
        ? CallAndSmsProviderTypes.getCallProviders()
        : CallAndSmsProviderTypes.listAll().map(
            (c: CallAndSmsProviderCapabilities): CallAndSmsProviderType => {
              return c.type;
            },
          );

  const filtered: Array<CallAndSmsProviderType> = list.filter(
    (providerType: CallAndSmsProviderType): boolean => {
      return options?.excludeTwilio
        ? providerType !== CallAndSmsProviderType.Twilio
        : true;
    },
  );

  return {
    cloud: filtered.filter((providerType: CallAndSmsProviderType): boolean => {
      return (
        CallAndSmsProviderTypes.getCapabilities(providerType).category ===
        "cloud"
      );
    }),
    selfHosted: filtered.filter(
      (providerType: CallAndSmsProviderType): boolean => {
        return (
          CallAndSmsProviderTypes.getCapabilities(providerType).category ===
          "self-hosted"
        );
      },
    ),
  };
}

const PROVIDER_FIELDS: Readonly<
  Record<CallAndSmsProviderType, ReadonlyArray<CallAndSmsProviderFieldSpec>>
> = {
  [CallAndSmsProviderType.Twilio]: [],
  [CallAndSmsProviderType.Gateway]: [
    {
      key: "url",
      title: "Gateway URL",
      exampleValue: "https://sms-gateway.internal.example.com/oneuptime",
      inputType: "url",
      isSecret: false,
      required: true,
    },
    {
      key: "secret",
      title: "Signing Secret",
      exampleValue: "Optional HMAC-SHA256 signing secret",
      inputType: "password",
      isSecret: true,
      required: false,
      advanced: true,
    },
    {
      key: "enableStatusCallback",
      title: "Status Callback",
      inputType: "toggle",
      isSecret: false,
      required: false,
      advanced: true,
    },
  ],
  [CallAndSmsProviderType.HttpTemplate]: [
    {
      key: "preset",
      title: "Preset",
      inputType: "select",
      isSecret: false,
      required: false,
      options: [
        { value: "Custom", label: "Custom" },
        { value: "SMSEagle", label: "SMSEagle" },
        { value: "Teltonika", label: "Teltonika" },
        { value: "FarazSms", label: "Faraz SMS" },
      ],
    },
    {
      key: "url",
      title: "Endpoint URL",
      exampleValue: "https://192.168.1.50/api/v2/messages/sms",
      inputType: "url",
      isSecret: false,
      required: true,
    },
    {
      key: "fromNumber",
      title: "From Number",
      exampleValue: "3000505",
      inputType: "text",
      isSecret: false,
      required: true,
      channel: "sms",
      showIf: (
        values: Record<string, string | number | boolean | undefined>,
      ): boolean => {
        return values["preset"] === "FarazSms";
      },
    },
    {
      key: "method",
      title: "HTTP Method",
      inputType: "select",
      isSecret: false,
      required: false,
      options: [
        { value: "POST", label: "POST" },
        { value: "GET", label: "GET" },
        { value: "PUT", label: "PUT" },
      ],
    },
    {
      key: "authToken",
      title: "API Token",
      exampleValue: "Token or Bearer secret",
      inputType: "password",
      isSecret: true,
      required: false,
    },
    {
      key: "bodyTemplate",
      title: "Body Template",
      exampleValue: '{"to":["{{to}}"],"text":"{{message}}"}',
      inputType: "textarea",
      isSecret: false,
      required: false,
    },
    {
      key: "username",
      title: "Username",
      exampleValue: "Optional Basic Auth username",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
    },
    {
      key: "password",
      title: "Password",
      exampleValue: "Optional Basic Auth password",
      inputType: "password",
      isSecret: true,
      required: false,
      advanced: true,
    },
    {
      key: "contentType",
      title: "Content Type",
      exampleValue: "application/json",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
    },
    {
      key: "customCaPem",
      title: "Custom CA Certificate",
      exampleValue: "-----BEGIN CERTIFICATE-----",
      inputType: "textarea",
      isSecret: false,
      required: false,
      advanced: true,
    },
    {
      key: "tokenAuthMode",
      title: "Token Authentication",
      inputType: "select",
      isSecret: false,
      required: false,
      advanced: true,
      options: [
        { value: "none", label: "None (Static Auth)" },
        {
          value: "oauth2-client-credentials",
          label: "OAuth 2.0 Client Credentials",
        },
        { value: "custom-login", label: "Custom Sign-In Endpoint" },
      ],
    },
    {
      key: "tokenUrl",
      title: "Token Endpoint URL",
      exampleValue:
        "https://idp.internal/realms/ops/protocol/openid-connect/token",
      inputType: "url",
      isSecret: false,
      required: false,
      advanced: true,
      showIf: isTokenExchangeEnabled,
    },
    {
      key: "oauth2ClientId",
      title: "OAuth 2.0 Client ID",
      exampleValue: "oneuptime-sms",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
      showIf: isOAuth2ClientCredentials,
    },
    {
      key: "oauth2ClientSecret",
      title: "OAuth 2.0 Client Secret",
      exampleValue: "Client secret",
      inputType: "password",
      isSecret: true,
      required: false,
      advanced: true,
      showIf: isOAuth2ClientCredentials,
    },
    {
      key: "oauth2Scope",
      title: "OAuth 2.0 Scope",
      exampleValue: "sms:send",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
      showIf: isOAuth2ClientCredentials,
    },
    {
      key: "tokenMethod",
      title: "Token HTTP Method",
      inputType: "select",
      isSecret: false,
      required: false,
      advanced: true,
      showIf: isCustomLoginTokenAuth,
      options: [
        { value: "POST", label: "POST" },
        { value: "PUT", label: "PUT" },
        { value: "GET", label: "GET" },
      ],
    },
    {
      key: "tokenContentType",
      title: "Token Content Type",
      inputType: "select",
      isSecret: false,
      required: false,
      advanced: true,
      showIf: isTokenExchangeEnabled,
      options: [
        {
          value: "application/x-www-form-urlencoded",
          label: "application/x-www-form-urlencoded",
        },
        { value: "application/json", label: "application/json" },
      ],
    },
    {
      key: "tokenBodyTemplate",
      title: "Token Request Body Template",
      exampleValue: '{"username":"{{username}}","password":"{{password}}"}',
      inputType: "textarea",
      isSecret: false,
      required: false,
      advanced: true,
      showIf: isCustomLoginTokenAuth,
    },
    {
      key: "tokenResponseJsonPath",
      title: "Token Response JSON Path",
      exampleValue: "access_token",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
      showIf: isTokenExchangeEnabled,
    },
    {
      key: "tokenExpiresInJsonPath",
      title: "Token Expiry JSON Path",
      exampleValue: "expires_in",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
      showIf: isTokenExchangeEnabled,
    },
    {
      key: "tokenHeaderName",
      title: "Token Header Name",
      exampleValue: "Authorization",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
      showIf: isTokenExchangeEnabled,
    },
    {
      key: "tokenHeaderPrefix",
      title: "Token Header Prefix",
      exampleValue: "Bearer ",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
      showIf: isTokenExchangeEnabled,
    },
  ],
  [CallAndSmsProviderType.Smpp]: [
    {
      key: "host",
      title: "Host",
      exampleValue: "smsc.internal.example.com",
      inputType: "text",
      isSecret: false,
      required: true,
    },
    {
      key: "port",
      title: "Port",
      exampleValue: "2775",
      inputType: "number",
      isSecret: false,
      required: true,
    },
    {
      key: "systemId",
      title: "System ID",
      exampleValue: "oneuptime",
      inputType: "text",
      isSecret: false,
      required: true,
    },
    {
      key: "password",
      title: "Password",
      exampleValue: "SMPP bind password",
      inputType: "password",
      isSecret: true,
      required: true,
    },
    {
      key: "fromNumber",
      title: "Sender ID",
      exampleValue: "+14155550100",
      inputType: "text",
      isSecret: false,
      required: false,
    },
    {
      key: "useTls",
      title: "Use TLS",
      inputType: "toggle",
      isSecret: false,
      required: false,
      advanced: true,
    },
    {
      key: "systemType",
      title: "System Type",
      exampleValue: "Optional SMPP system_type",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
    },
    {
      key: "bindMode",
      title: "Bind Mode",
      inputType: "select",
      isSecret: false,
      required: false,
      advanced: true,
      options: [
        { value: "transceiver", label: "Transceiver" },
        { value: "transmitter", label: "Transmitter" },
      ],
    },
    {
      key: "customCaPem",
      title: "Custom CA Certificate",
      exampleValue: "-----BEGIN CERTIFICATE-----",
      inputType: "textarea",
      isSecret: false,
      required: false,
      advanced: true,
    },
  ],
  [CallAndSmsProviderType.Snpp]: [
    {
      key: "host",
      title: "Host",
      exampleValue: "snpp.internal.example.com",
      inputType: "text",
      isSecret: false,
      required: true,
    },
    {
      key: "port",
      title: "Port",
      exampleValue: "444",
      inputType: "number",
      isSecret: false,
      required: true,
    },
    {
      key: "loginId",
      title: "Login ID",
      exampleValue: "Optional SNPP LOGI user",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
    },
    {
      key: "password",
      title: "Password",
      exampleValue: "Optional SNPP password",
      inputType: "password",
      isSecret: true,
      required: false,
      advanced: true,
    },
    {
      key: "useTls",
      title: "Use TLS",
      inputType: "toggle",
      isSecret: false,
      required: false,
      advanced: true,
    },
  ],
  [CallAndSmsProviderType.AwsEndUserMessaging]: [
    {
      key: "region",
      title: "AWS Region",
      exampleValue: "us-east-1",
      inputType: "text",
      isSecret: false,
      required: true,
    },
    {
      key: "authenticationType",
      title: "Authentication Type",
      inputType: "select",
      isSecret: false,
      required: false,
      options: [
        { value: "Access Key", label: "Access Key" },
        { value: "IAM Role", label: "IAM Role" },
      ],
    },
    {
      key: "accessKeyId",
      title: "Access Key ID",
      exampleValue: "AKIA...",
      inputType: "text",
      isSecret: false,
      required: false,
    },
    {
      key: "secretAccessKey",
      title: "Secret Access Key",
      exampleValue: "AWS Secret Access Key",
      inputType: "password",
      isSecret: true,
      required: false,
    },
    {
      key: "originationIdentity",
      title: "Origination Identity",
      exampleValue: "+14155550100 or Pool ARN",
      inputType: "text",
      isSecret: false,
      required: true,
    },
    {
      key: "roleArn",
      title: "IAM Role ARN",
      exampleValue: "arn:aws:iam::123456789012:role/OneUptimeMessaging",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
    },
    {
      key: "configurationSetName",
      title: "Configuration Set",
      exampleValue: "Optional AWS Configuration Set",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
    },
    {
      key: "webhookVerifyToken",
      title: "Delivery Report Secret",
      exampleValue: "Generated automatically when saved if left blank",
      inputType: "password",
      isSecret: true,
      required: false,
      advanced: true,
      channel: "sms",
    },
    {
      key: "voiceId",
      title: "Polly Voice",
      exampleValue: "Joanna",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
      channel: "call",
    },
  ],
  [CallAndSmsProviderType.AmazonSns]: [
    {
      key: "region",
      title: "AWS Region",
      exampleValue: "us-east-1",
      inputType: "text",
      isSecret: false,
      required: true,
    },
    {
      key: "authenticationType",
      title: "Authentication Type",
      inputType: "select",
      isSecret: false,
      required: false,
      options: [
        { value: "Access Key", label: "Access Key" },
        { value: "IAM Role", label: "IAM Role" },
      ],
    },
    {
      key: "accessKeyId",
      title: "Access Key ID",
      exampleValue: "AKIA...",
      inputType: "text",
      isSecret: false,
      required: false,
    },
    {
      key: "secretAccessKey",
      title: "Secret Access Key",
      exampleValue: "AWS Secret Access Key",
      inputType: "password",
      isSecret: true,
      required: false,
    },
    {
      key: "senderId",
      title: "Sender ID",
      exampleValue: "OneUptime",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
    },
    {
      key: "originationNumber",
      title: "Origination Number",
      exampleValue: "+14155550100",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
    },
    {
      key: "roleArn",
      title: "IAM Role ARN",
      exampleValue: "arn:aws:iam::123456789012:role/OneUptimeSns",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
    },
    {
      key: "webhookVerifyToken",
      title: "Delivery Report Secret",
      exampleValue: "Generated automatically when saved if left blank",
      inputType: "password",
      isSecret: true,
      required: false,
      advanced: true,
      channel: "sms",
    },
  ],
  [CallAndSmsProviderType.Telnyx]: [
    {
      key: "apiKey",
      title: "API Key",
      exampleValue: "KEY...",
      inputType: "password",
      isSecret: true,
      required: true,
    },
    {
      key: "fromNumber",
      title: "From Number",
      exampleValue: "+14155550100",
      inputType: "text",
      isSecret: false,
      required: true,
    },
    {
      key: "messagingProfileId",
      title: "Messaging Profile ID",
      exampleValue: "Optional Telnyx Messaging Profile UUID",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
      channel: "sms",
    },
    {
      key: "connectionId",
      title: "TeXML Application ID",
      exampleValue: "Telnyx TeXML / Call Control Application ID",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
      channel: "call",
    },
    {
      key: "publicKey",
      title: "Webhook Public Key",
      exampleValue: "Ed25519 public key (Base64)",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
    },
  ],
  [CallAndSmsProviderType.Vonage]: [
    {
      key: "apiKey",
      title: "API Key",
      exampleValue: "Vonage API Key",
      inputType: "text",
      isSecret: false,
      required: false,
      channel: "sms",
    },
    {
      key: "apiSecret",
      title: "API Secret",
      exampleValue: "Vonage API Secret",
      inputType: "password",
      isSecret: true,
      required: false,
      channel: "sms",
    },
    {
      key: "fromNumber",
      title: "From Number",
      exampleValue: "+14155550100",
      inputType: "text",
      isSecret: false,
      required: true,
    },
    {
      key: "applicationId",
      title: "Application ID",
      exampleValue: "Vonage Application UUID (for Voice)",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
      channel: "call",
    },
    {
      key: "privateKeyPem",
      title: "Private Key",
      exampleValue: "-----BEGIN PRIVATE KEY-----",
      inputType: "textarea",
      isSecret: true,
      required: false,
      advanced: true,
      channel: "call",
    },
    {
      key: "signatureSecret",
      title: "Signature Secret",
      exampleValue: "Optional webhook signature secret",
      inputType: "password",
      isSecret: true,
      required: false,
      advanced: true,
    },
  ],
  [CallAndSmsProviderType.Plivo]: [
    {
      key: "authId",
      title: "Auth ID",
      exampleValue: "MA...",
      inputType: "text",
      isSecret: false,
      required: true,
    },
    {
      key: "authToken",
      title: "Auth Token",
      exampleValue: "Plivo Auth Token",
      inputType: "password",
      isSecret: true,
      required: true,
    },
    {
      key: "fromNumber",
      title: "From Number",
      exampleValue: "+14155550100",
      inputType: "text",
      isSecret: false,
      required: true,
    },
    {
      key: "powerpackUuid",
      title: "Powerpack UUID",
      exampleValue: "Optional Plivo Powerpack UUID",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
      channel: "sms",
    },
  ],
  [CallAndSmsProviderType.AzureCommunicationServices]: [
    {
      key: "endpoint",
      title: "Endpoint URL",
      exampleValue: "https://my-acs.communication.azure.com",
      inputType: "url",
      isSecret: false,
      required: true,
    },
    {
      key: "accessKey",
      title: "Access Key",
      exampleValue: "Azure ACS Access Key (Base64)",
      inputType: "password",
      isSecret: true,
      required: true,
    },
    {
      key: "fromNumber",
      title: "From Number",
      exampleValue: "+14155550100",
      inputType: "text",
      isSecret: false,
      required: true,
    },
    {
      key: "cognitiveServicesEndpoint",
      title: "Azure AI Services Endpoint",
      exampleValue: "https://my-speech.cognitiveservices.azure.com",
      inputType: "url",
      isSecret: false,
      required: false,
      advanced: true,
      channel: "call",
    },
    {
      key: "webhookSecret",
      title: "Delivery Report Secret",
      exampleValue: "Generated automatically when saved if left blank",
      inputType: "password",
      isSecret: true,
      required: false,
      advanced: true,
      channel: "sms",
    },
  ],
  [CallAndSmsProviderType.Sinch]: [
    {
      key: "region",
      title: "Region",
      inputType: "select",
      isSecret: false,
      required: false,
      options: [
        { value: "us", label: "US" },
        { value: "eu", label: "EU" },
        { value: "au", label: "AU" },
        { value: "br", label: "BR" },
        { value: "ca", label: "CA" },
      ],
    },
    {
      key: "servicePlanId",
      title: "Service Plan ID",
      exampleValue: "Sinch SMS Service Plan ID",
      inputType: "text",
      isSecret: false,
      required: false,
      channel: "sms",
    },
    {
      key: "apiToken",
      title: "API Token",
      exampleValue: "Sinch SMS API Token",
      inputType: "password",
      isSecret: true,
      required: false,
      channel: "sms",
    },
    {
      key: "applicationKey",
      title: "Voice Application Key",
      exampleValue: "Sinch Voice Application Key",
      inputType: "text",
      isSecret: false,
      required: false,
      channel: "call",
    },
    {
      key: "applicationSecret",
      title: "Voice Application Secret",
      exampleValue: "Sinch Voice Application Secret",
      inputType: "password",
      isSecret: true,
      required: false,
      channel: "call",
    },
    {
      key: "fromNumber",
      title: "From Number",
      exampleValue: "+14155550100",
      inputType: "text",
      isSecret: false,
      required: true,
    },
  ],
  [CallAndSmsProviderType.SipVoiceGateway]: [
    {
      key: "gatewayUrl",
      title: "SIP Gateway URL",
      exampleValue: "http://sip-voice-gateway:3500",
      inputType: "url",
      isSecret: false,
      required: true,
    },
    {
      key: "sharedSecret",
      title: "Shared Secret",
      exampleValue: "HMAC-SHA256 shared secret",
      inputType: "password",
      isSecret: true,
      required: true,
    },
    {
      key: "callerId",
      title: "Caller ID",
      exampleValue: "+14155550100",
      inputType: "text",
      isSecret: false,
      required: false,
    },
    {
      key: "voice",
      title: "TTS Voice",
      exampleValue: "en_US-lessac-medium",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
    },
    {
      key: "inboundPhoneNumbers",
      title: "Inbound SIP DIDs",
      exampleValue: "+14155550100, +14155550101",
      inputType: "text",
      isSecret: false,
      required: false,
      advanced: true,
    },
    {
      key: "customCaPem",
      title: "Custom CA Certificate",
      exampleValue: "-----BEGIN CERTIFICATE-----",
      inputType: "textarea",
      isSecret: false,
      required: false,
      advanced: true,
    },
  ],
};

export function getProviderFieldSpecs(
  providerType: CallAndSmsProviderType,
  kind?: TwilioMessageKind | undefined,
): Array<CallAndSmsProviderFieldSpec> {
  const all: ReadonlyArray<CallAndSmsProviderFieldSpec> =
    PROVIDER_FIELDS[providerType] || [];

  if (!kind) {
    return [...all];
  }

  return all.filter((field: CallAndSmsProviderFieldSpec): boolean => {
    if (!field.channel || field.channel === "both") {
      return true;
    }

    if (kind === TwilioMessageKind.SMS) {
      return field.channel === "sms";
    }

    return field.channel === "call";
  });
}

export function splitProviderFormValues(
  providerType: CallAndSmsProviderType,
  values: Record<string, string | number | boolean | undefined>,
): { providerConfig: JSONObject; providerSecrets: JSONObject } {
  const specs: ReadonlyArray<CallAndSmsProviderFieldSpec> =
    PROVIDER_FIELDS[providerType] || [];
  const providerConfig: JSONObject = {};
  const providerSecrets: JSONObject = {};

  for (const spec of specs) {
    const raw: string | number | boolean | undefined = values[spec.key];

    if (raw === undefined || raw === null) {
      continue;
    }

    if (spec.inputType === "toggle") {
      providerConfig[spec.key] = Boolean(raw);
      continue;
    }

    if (spec.inputType === "number") {
      const parsed: number = typeof raw === "number" ? raw : Number(raw);

      if (Number.isFinite(parsed) && parsed > 0) {
        providerConfig[spec.key] = parsed;
      }

      continue;
    }

    const strVal: string = String(raw).trim();

    if (!strVal) {
      continue;
    }

    if (spec.isSecret) {
      providerSecrets[spec.key] = strVal;
    } else {
      providerConfig[spec.key] = strVal;
    }
  }

  return { providerConfig, providerSecrets };
}

type ProviderFormValues = Record<string, string | number | boolean | undefined>;

export function isProviderValueBlank(
  values: ProviderFormValues,
  key: string,
): boolean {
  return String(values[key] ?? "").trim() === "";
}

/*
 * Whether the form sends a provider's credentials to another address than the
 * saved settings do: the stored ones are not sent there. A gateway's signing
 * secret signs what is sent to it, and is not sent itself.
 */
export function isProviderMoved(data: {
  providerType: CallAndSmsProviderType;
  // Set to edit; left out to add one.
  savedConfig?: JSONObject | undefined;
  values: ProviderFormValues;
}): boolean {
  if (
    !data.savedConfig ||
    data.providerType === CallAndSmsProviderType.Gateway
  ) {
    return false;
  }

  return SavedCredentials.isMoved({
    tableName: "ProjectCallSMSConfig",
    saved: data.savedConfig,
    changed: splitProviderFormValues(data.providerType, data.values)
      .providerConfig,
  });
}

/*
 * The credentials an edit sends: those typed in, which replace the stored
 * ones, and at another address none in the place of each that is removed, or
 * that the form does not ask for there.
 */
export function getChangedProviderSecrets(data: {
  providerType: CallAndSmsProviderType;
  savedConfig?: JSONObject | undefined;
  values: ProviderFormValues;
  kind?: TwilioMessageKind | undefined;
}): JSONObject {
  const secrets: JSONObject = splitProviderFormValues(
    data.providerType,
    data.values,
  ).providerSecrets;

  if (!isProviderMoved(data)) {
    return secrets;
  }

  const shown: Set<string> = new Set<string>(
    getProviderFieldSpecs(data.providerType, data.kind)
      .filter((spec: CallAndSmsProviderFieldSpec): boolean => {
        return !spec.showIf || spec.showIf(data.values);
      })
      .map((spec: CallAndSmsProviderFieldSpec): string => {
        return spec.key;
      }),
  );

  for (const spec of getProviderFieldSpecs(data.providerType)) {
    if (
      spec.isSecret &&
      !isDeliveryReportSecretKey(spec.key) &&
      isProviderValueBlank(data.values, spec.key) &&
      (!shown.has(spec.key) ||
        data.values[removeStoredFieldName(spec.key)] === true)
    ) {
      secrets[spec.key] = null;
    }
  }

  return secrets;
}

const DELIVERY_REPORT_SECRET_KEYS: ReadonlySet<string> = new Set([
  "webhookVerifyToken",
  "webhookSecret",
]);

export function isDeliveryReportSecretKey(key: string): boolean {
  return DELIVERY_REPORT_SECRET_KEYS.has(key);
}

export function getDeliveryReportSecretFieldKey(
  providerType: CallAndSmsProviderType,
): string | null {
  switch (providerType) {
    case CallAndSmsProviderType.AwsEndUserMessaging:
    case CallAndSmsProviderType.AmazonSns:
      return "webhookVerifyToken";
    case CallAndSmsProviderType.AzureCommunicationServices:
      return "webhookSecret";
    default:
      return null;
  }
}

export function getDeliveryReportCallbackPathPrefix(
  providerType: CallAndSmsProviderType,
): string | null {
  switch (providerType) {
    case CallAndSmsProviderType.AwsEndUserMessaging:
    case CallAndSmsProviderType.AmazonSns:
      return "/sms/aws-status-callback";
    case CallAndSmsProviderType.AzureCommunicationServices:
      return "/sms/azure-acs-events";
    default:
      return null;
  }
}

export function buildDeliveryReportCallbackUrl(data: {
  notificationBaseUrl: string;
  providerType: CallAndSmsProviderType;
  secret?: string | undefined;
}): string | null {
  const prefix: string | null = getDeliveryReportCallbackPathPrefix(
    data.providerType,
  );
  const token: string = String(data.secret ?? "").trim();

  if (!prefix || !token) {
    return null;
  }

  const base: string = data.notificationBaseUrl.trim().replace(/\/+$/, "");

  if (!base) {
    return null;
  }

  return `${base}${prefix}/${encodeURIComponent(token)}`;
}

export function extractInitialProviderFormValues(
  providerType: CallAndSmsProviderType,
  providerConfig: JSONObject | undefined,
): Record<string, string | number | boolean> {
  const result: Record<string, string | number | boolean> = {};
  const specs: ReadonlyArray<CallAndSmsProviderFieldSpec> =
    PROVIDER_FIELDS[providerType] || [];

  if (!providerConfig || typeof providerConfig !== "object") {
    return result;
  }

  for (const spec of specs) {
    if (spec.isSecret) {
      continue;
    }

    const val: unknown = providerConfig[spec.key];

    if (typeof val === "boolean" || typeof val === "number") {
      result[spec.key] = val;
    } else if (typeof val === "string" && val.trim()) {
      result[spec.key] = val;
    }
  }

  return result;
}

export function getProviderSummaryText(
  _providerType: CallAndSmsProviderType,
  providerConfig: JSONObject | undefined,
): string {
  if (!providerConfig || typeof providerConfig !== "object") {
    return "";
  }

  const parts: Array<string> = [];

  for (const key of [
    "fromNumber",
    "originationIdentity",
    "originationNumber",
    "senderId",
    "callerId",
    "host",
    "url",
    "gatewayUrl",
    "endpoint",
    "region",
  ]) {
    const val: unknown = providerConfig[key];

    if (typeof val === "string" && val.trim()) {
      if (key === "host" && providerConfig["port"]) {
        parts.push(`${val.trim()}:${String(providerConfig["port"])}`);
      } else {
        parts.push(val.trim());
      }
    }
  }

  return parts.slice(0, 2).join(" · ");
}
