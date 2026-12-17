import { JSONObject } from "../JSON";
import { isAwsRegion } from "../Cloud/AwsRegionCode";
import { isAwsRoleArn } from "../Cloud/AwsRoleArn";
import { TwilioMessageKind } from "../../Utils/Project/TwilioAccount";
import { CallAndSmsGateway } from "./CallAndSmsProvider";
import CallAndSmsProviderTypes, {
  CallAndSmsProviderType,
} from "./CallAndSmsProviderType";
import TwilioConfig from "./TwilioConfig";
import { TwilioConfigUse } from "./TwilioConfigUse";

/*
 * TYPED CONFIG & SECRET SHAPES + PURE VALIDATION FOR EVERY SMS & CALL PROVIDER.
 *
 * Non-secret settings live in `providerConfig` / `smsProviderConfig` /
 * `callProviderConfig` (JSON). Credentials live in encrypted `providerSecrets` /
 * `smsProviderSecrets` / `callProviderSecrets` (encrypted JSON string).
 *
 * Kept pure (no Node or browser APIs).
 */

export type ProviderScope = "global" | "project";

export type AwsMessagingAuthType =
  | "Access Key"
  | "Server IAM Role"
  | "IAM Role";

export type HttpTemplatePresetKind = "smseagle" | "teltonika" | "custom";

export type HttpTemplateMethod = "POST" | "GET" | "PUT";

export type HttpTemplateAuthType = "None" | "Bearer" | "Basic" | "CustomHeader";

export type HttpTemplateContentType =
  | "application/json"
  | "application/x-www-form-urlencoded"
  | "text/plain";

export type HttpTemplateTokenAuthMode =
  | "none"
  | "oauth2-client-credentials"
  | "custom-login";

export type HttpTemplateTokenContentType =
  | "application/x-www-form-urlencoded"
  | "application/json";

export type SmppBindMode = "transceiver" | "transmitter";

export type SinchRegion = "us" | "eu" | "au" | "br" | "ca";

export interface GatewayProviderConfig {
  url: string;
}

export interface GatewayProviderSecrets {
  secret?: string | undefined;
}

export interface HttpTemplateProviderConfig {
  preset?: HttpTemplatePresetKind | undefined;
  url: string;
  callUrl?: string | undefined;
  method?: HttpTemplateMethod | undefined;
  contentType?: HttpTemplateContentType | undefined;
  authType?: HttpTemplateAuthType | undefined;
  authHeaderName?: string | undefined;
  authUsername?: string | undefined;
  customHeaders?: Record<string, string> | undefined;
  bodyTemplate?: string | undefined;
  callBodyTemplate?: string | undefined;
  fromNumber?: string | undefined;
  responseIdJsonPath?: string | undefined;
  successBodyPattern?: string | undefined;
  timeoutMs?: number | undefined;
  rejectUnauthorized?: boolean | undefined;
  tokenAuthMode?: HttpTemplateTokenAuthMode | undefined;
  tokenUrl?: string | undefined;
  tokenMethod?: HttpTemplateMethod | undefined;
  tokenContentType?: HttpTemplateTokenContentType | undefined;
  tokenBodyTemplate?: string | undefined;
  oauth2Scope?: string | undefined;
  oauth2ClientId?: string | undefined;
  tokenResponseJsonPath?: string | undefined;
  tokenExpiresInJsonPath?: string | undefined;
  tokenHeaderName?: string | undefined;
  tokenHeaderPrefix?: string | undefined;
}

export interface HttpTemplateProviderSecrets {
  authToken?: string | undefined;
  authPassword?: string | undefined;
  oauth2ClientSecret?: string | undefined;
  customCaPem?: string | undefined;
}

export interface SmppProviderConfig {
  host: string;
  port?: number | undefined;
  useTls?: boolean | undefined;
  systemId: string;
  systemType?: string | undefined;
  sourceAddr?: string | undefined;
  sourceAddrTon?: number | undefined;
  sourceAddrNpi?: number | undefined;
  destAddrTon?: number | undefined;
  destAddrNpi?: number | undefined;
  bindMode?: SmppBindMode | undefined;
  enquireLinkIntervalMs?: number | undefined;
  rejectUnauthorized?: boolean | undefined;
}

export interface SmppProviderSecrets {
  password: string;
  customCaPem?: string | undefined;
}

export interface SnppProviderConfig {
  host: string;
  port?: number | undefined;
  useTls?: boolean | undefined;
  loginId?: string | undefined;
  useMultiLineData?: boolean | undefined;
  timeoutMs?: number | undefined;
  rejectUnauthorized?: boolean | undefined;
}

export interface SnppProviderSecrets {
  password?: string | undefined;
  customCaPem?: string | undefined;
}

export interface AwsEndUserMessagingProviderConfig {
  region: string;
  authenticationType?: AwsMessagingAuthType | undefined;
  accessKeyId?: string | undefined;
  roleArn?: string | undefined;
  originationIdentity?: string | undefined;
  voiceOriginationIdentity?: string | undefined;
  configurationSetName?: string | undefined;
  messageType?: "TRANSACTIONAL" | "PROMOTIONAL" | undefined;
  maxPrice?: string | undefined;
  maxPricePerMinute?: string | undefined;
  voiceId?: string | undefined;
}

export interface AwsEndUserMessagingProviderSecrets {
  secretAccessKey?: string | undefined;
  webhookVerifyToken?: string | undefined;
}

export interface AmazonSnsProviderConfig {
  region: string;
  authenticationType?: AwsMessagingAuthType | undefined;
  accessKeyId?: string | undefined;
  roleArn?: string | undefined;
  senderId?: string | undefined;
  smsType?: "Transactional" | "Promotional" | undefined;
  maxPrice?: string | undefined;
}

export interface AmazonSnsProviderSecrets {
  secretAccessKey?: string | undefined;
}

export interface TelnyxProviderConfig {
  fromNumber?: string | undefined;
  smsPhoneNumbers?: string | undefined;
  messagingProfileId?: string | undefined;
  texmlApplicationId?: string | undefined;
  connectionId?: string | undefined;
  callVoice?: string | undefined;
}

export interface TelnyxProviderSecrets {
  apiKey: string;
  publicKey?: string | undefined;
}

export interface VonageProviderConfig {
  apiKey?: string | undefined;
  applicationId?: string | undefined;
  fromNumber?: string | undefined;
  smsFrom?: string | undefined;
  callVoice?: string | undefined;
}

export interface VonageProviderSecrets {
  apiSecret?: string | undefined;
  privateKey?: string | undefined;
  signatureSecret?: string | undefined;
}

export interface PlivoProviderConfig {
  authId: string;
  fromNumber?: string | undefined;
  smsPhoneNumbers?: string | undefined;
  appId?: string | undefined;
  callVoice?: string | undefined;
}

export interface PlivoProviderSecrets {
  authToken: string;
}

export interface AzureAcsProviderConfig {
  endpoint: string;
  fromNumber: string;
  smsPhoneNumbers?: string | undefined;
  cognitiveServicesEndpoint?: string | undefined;
  callVoice?: string | undefined;
}

export interface AzureAcsProviderSecrets {
  accessKey: string;
  webhookSecret?: string | undefined;
}

export interface SinchProviderConfig {
  region?: SinchRegion | undefined;
  servicePlanId?: string | undefined;
  applicationKey?: string | undefined;
  fromNumber?: string | undefined;
  smsFrom?: string | undefined;
  callVoice?: string | undefined;
}

export interface SinchProviderSecrets {
  apiToken?: string | undefined;
  applicationSecret?: string | undefined;
}

export interface SipVoiceGatewayProviderConfig {
  gatewayUrl: string;
  fromNumber?: string | undefined;
  inboundPhoneNumbers?: string | undefined;
  sipPbxHost?: string | undefined;
  sipPbxPort?: number | undefined;
  sipTransport?: "udp" | "tcp" | "tls" | undefined;
  sipUsername?: string | undefined;
  sipDomain?: string | undefined;
  voiceLanguage?: string | undefined;
  timeoutMs?: number | undefined;
}

export interface SipVoiceGatewayProviderSecrets {
  gatewaySecret?: string | undefined;
  sipPassword?: string | undefined;
}

export interface ResolvedCallAndSmsProviderConfig {
  providerType: CallAndSmsProviderType;
  configId?: string | undefined;
  use?: TwilioConfigUse | undefined;
  twilioConfig?: TwilioConfig | undefined;
  gateway?: CallAndSmsGateway | undefined;
  providerConfig?: JSONObject | undefined;
  providerSecrets?: JSONObject | undefined;
  callVoice?: string | undefined;
}

const readStr: (obj: JSONObject | undefined, key: string) => string = (
  obj: JSONObject | undefined,
  key: string,
): string => {
  if (!obj) {
    return "";
  }

  const val: unknown = obj[key];
  return typeof val === "string" ? val.trim() : "";
};

const readNum: (
  obj: JSONObject | undefined,
  key: string,
) => number | undefined = (
  obj: JSONObject | undefined,
  key: string,
): number | undefined => {
  if (!obj) {
    return undefined;
  }

  const val: unknown = obj[key];

  if (typeof val === "number" && Number.isFinite(val)) {
    return val;
  }

  if (typeof val === "string" && val.trim().length > 0) {
    const parsed: number = Number(val);
    return Number.isFinite(parsed) ? parsed : undefined;
  }

  return undefined;
};

export const VALID_SINCH_REGIONS: ReadonlyArray<SinchRegion> = [
  "us",
  "eu",
  "au",
  "br",
  "ca",
];

export const VALID_HTTP_TEMPLATE_METHODS: ReadonlyArray<HttpTemplateMethod> = [
  "POST",
  "GET",
  "PUT",
];

export const VALID_HTTP_TEMPLATE_AUTH_TYPES: ReadonlyArray<HttpTemplateAuthType> =
  ["None", "Bearer", "Basic", "CustomHeader"];

export const VALID_HTTP_TEMPLATE_CONTENT_TYPES: ReadonlyArray<HttpTemplateContentType> =
  ["application/json", "application/x-www-form-urlencoded", "text/plain"];

export const VALID_HTTP_TEMPLATE_TOKEN_AUTH_MODES: ReadonlyArray<HttpTemplateTokenAuthMode> =
  ["none", "oauth2-client-credentials", "custom-login"];

export const VALID_HTTP_TEMPLATE_TOKEN_CONTENT_TYPES: ReadonlyArray<HttpTemplateTokenContentType> =
  ["application/x-www-form-urlencoded", "application/json"];

const HTTP_HEADER_NAME_PATTERN: RegExp = /^[!#$%&'*+\-.^_`|~0-9a-zA-Z]+$/;

export const VALID_SMPP_BIND_MODES: ReadonlyArray<SmppBindMode> = [
  "transceiver",
  "transmitter",
];

export function isValidHttpUrl(raw: string): boolean {
  try {
    const parsed: globalThis.URL = new globalThis.URL(raw);
    return parsed.protocol === "http:" || parsed.protocol === "https:";
  } catch {
    return false;
  }
}

export function isValidPort(port: number | undefined): boolean {
  if (port === undefined) {
    return true;
  }

  return Number.isInteger(port) && port >= 1 && port <= 65535;
}

function validateAwsAuth(data: {
  providerLabel: string;
  config: JSONObject;
  secrets: JSONObject;
  scope: ProviderScope;
  requireCredentials: boolean;
}): string | null {
  const region: string = readStr(data.config, "region");

  if (!region) {
    return `${data.providerLabel}: AWS Region is required.`;
  }

  if (!isAwsRegion(region)) {
    return `${data.providerLabel}: "${region}" is not a valid AWS Region code (for example us-east-1 or us-gov-west-1).`;
  }

  const authType: string =
    readStr(data.config, "authenticationType") || "Access Key";

  if (data.scope === "project") {
    if (authType === "Server IAM Role") {
      return `${data.providerLabel}: Project configs cannot use "Server IAM Role". Use "Access Key" or "IAM Role" with a Role ARN.`;
    }

    if (authType !== "Access Key" && authType !== "IAM Role") {
      return `${data.providerLabel}: Authentication Type must be "Access Key" or "IAM Role".`;
    }

    if (authType === "IAM Role") {
      const roleArn: string = readStr(data.config, "roleArn");

      if (!roleArn) {
        return `${data.providerLabel}: IAM Role ARN is required when using IAM Role authentication.`;
      }

      if (!isAwsRoleArn(roleArn)) {
        return `${data.providerLabel}: IAM Role ARN is not valid (expected arn:aws:iam::<account>:role/<name>).`;
      }

      return null;
    }
  } else {
    if (authType !== "Access Key" && authType !== "Server IAM Role") {
      return `${data.providerLabel}: Authentication Type must be "Access Key" or "Server IAM Role".`;
    }

    if (authType === "Server IAM Role") {
      return null;
    }
  }

  if (data.requireCredentials) {
    if (!readStr(data.config, "accessKeyId")) {
      return `${data.providerLabel}: AWS Access Key ID is required when using Access Key authentication.`;
    }

    if (!readStr(data.secrets, "secretAccessKey")) {
      return `${data.providerLabel}: AWS Secret Access Key is required when using Access Key authentication.`;
    }
  }

  return null;
}

/*
 * Validates provider-specific configuration and secrets for non-Twilio providers.
 * Returns null if valid, or a clear human-readable error message.
 * When `requireCredentials` is false (e.g. partial save without credentials yet
 * on a draft GlobalConfig), only structural/format checks run; when true (before
 * sending or on ProjectCallSMSConfig create), required fields are enforced.
 */
export function validateProviderConfiguration(data: {
  providerType: CallAndSmsProviderType;
  config?: JSONObject | undefined;
  secrets?: JSONObject | undefined;
  scope: ProviderScope;
  kind?: TwilioMessageKind | undefined;
  requireCredentials?: boolean | undefined;
}): string | null {
  const config: JSONObject = data.config || {};
  const secrets: JSONObject = data.secrets || {};
  const requireCreds: boolean = data.requireCredentials !== false;
  const label: string = CallAndSmsProviderTypes.getCapabilities(
    data.providerType,
  ).label;

  if (
    data.kind &&
    !CallAndSmsProviderTypes.supportsKind(data.providerType, data.kind)
  ) {
    const channelName: string =
      data.kind === TwilioMessageKind.SMS ? "SMS" : "voice calls";
    return `${label} does not support ${channelName}.`;
  }

  switch (data.providerType) {
    case CallAndSmsProviderType.Twilio:
      // Validated by existing TwilioConfigWrite / TwilioPhoneNumbers rules.
      return null;

    case CallAndSmsProviderType.Gateway: {
      const url: string = readStr(config, "url");

      if (requireCreds && !url) {
        return "Gateway URL is required.";
      }

      if (url && !isValidHttpUrl(url)) {
        return "Gateway URL must be a valid http:// or https:// URL.";
      }

      return null;
    }

    case CallAndSmsProviderType.HttpTemplate: {
      const url: string = readStr(config, "url");
      const callUrl: string = readStr(config, "callUrl");
      const targetUrl: string =
        data.kind === TwilioMessageKind.Call ? callUrl || url : url;

      if (requireCreds && !targetUrl) {
        return `${label}: Endpoint URL is required.`;
      }

      if (url && !isValidHttpUrl(url)) {
        return `${label}: Endpoint URL must be a valid http:// or https:// URL.`;
      }

      if (callUrl && !isValidHttpUrl(callUrl)) {
        return `${label}: Call Endpoint URL must be a valid http:// or https:// URL.`;
      }

      const method: string = readStr(config, "method");

      if (
        method &&
        !(VALID_HTTP_TEMPLATE_METHODS as ReadonlyArray<string>).includes(method)
      ) {
        return `${label}: HTTP Method must be POST, GET, or PUT.`;
      }

      const authType: string = readStr(config, "authType") || "None";

      if (
        !(VALID_HTTP_TEMPLATE_AUTH_TYPES as ReadonlyArray<string>).includes(
          authType,
        )
      ) {
        return `${label}: Auth Type must be None, Bearer, Basic, or CustomHeader.`;
      }

      if (
        requireCreds &&
        authType === "Bearer" &&
        !readStr(secrets, "authToken")
      ) {
        return `${label}: Bearer Token is required when Auth Type is Bearer.`;
      }

      if (
        requireCreds &&
        authType === "Basic" &&
        (!readStr(config, "authUsername") || !readStr(secrets, "authPassword"))
      ) {
        return `${label}: Username and Password are required when Auth Type is Basic.`;
      }

      if (
        requireCreds &&
        authType === "CustomHeader" &&
        (!readStr(config, "authHeaderName") || !readStr(secrets, "authToken"))
      ) {
        return `${label}: Header Name and Token are required when Auth Type is CustomHeader.`;
      }

      const contentType: string = readStr(config, "contentType");

      if (
        contentType &&
        !(VALID_HTTP_TEMPLATE_CONTENT_TYPES as ReadonlyArray<string>).includes(
          contentType,
        )
      ) {
        return `${label}: Content-Type must be application/json, application/x-www-form-urlencoded, or text/plain.`;
      }

      const tokenAuthMode: string = readStr(config, "tokenAuthMode") || "none";

      if (
        !(
          VALID_HTTP_TEMPLATE_TOKEN_AUTH_MODES as ReadonlyArray<string>
        ).includes(tokenAuthMode)
      ) {
        return `${label}: Token Auth Mode must be none, oauth2-client-credentials, or custom-login.`;
      }

      const tokenUrl: string = readStr(config, "tokenUrl");

      if (tokenUrl && !isValidHttpUrl(tokenUrl)) {
        return `${label}: Token Endpoint URL must be a valid http:// or https:// URL.`;
      }

      const tokenMethod: string = readStr(config, "tokenMethod").toUpperCase();

      if (
        tokenMethod &&
        !(VALID_HTTP_TEMPLATE_METHODS as ReadonlyArray<string>).includes(
          tokenMethod,
        )
      ) {
        return `${label}: Token HTTP Method must be POST, GET, or PUT.`;
      }

      const tokenContentType: string = readStr(config, "tokenContentType");

      if (
        tokenContentType &&
        !(
          VALID_HTTP_TEMPLATE_TOKEN_CONTENT_TYPES as ReadonlyArray<string>
        ).includes(tokenContentType)
      ) {
        return `${label}: Token Content-Type must be application/x-www-form-urlencoded or application/json.`;
      }

      const tokenHeaderName: string = readStr(config, "tokenHeaderName");

      if (tokenHeaderName && !HTTP_HEADER_NAME_PATTERN.test(tokenHeaderName)) {
        return `${label}: Token Header Name "${tokenHeaderName}" is not a valid HTTP header name.`;
      }

      if (tokenAuthMode !== "none") {
        if (requireCreds && !tokenUrl) {
          return `${label}: Token Endpoint URL is required when Token Auth Mode is enabled.`;
        }

        if (
          requireCreds &&
          tokenAuthMode === "oauth2-client-credentials" &&
          (!readStr(config, "oauth2ClientId") ||
            !readStr(secrets, "oauth2ClientSecret"))
        ) {
          return `${label}: OAuth2 Client ID and Client Secret are required for oauth2-client-credentials authentication.`;
        }
      }

      return null;
    }

    case CallAndSmsProviderType.Smpp: {
      const host: string = readStr(config, "host");
      const port: number | undefined = readNum(config, "port");
      const systemId: string = readStr(config, "systemId");
      const bindMode: string = readStr(config, "bindMode");

      if (requireCreds && !host) {
        return "SMPP: Host is required.";
      }

      if (!isValidPort(port)) {
        return "SMPP: Port must be an integer between 1 and 65535.";
      }

      if (requireCreds && !systemId) {
        return "SMPP: System ID is required.";
      }

      if (requireCreds && !readStr(secrets, "password")) {
        return "SMPP: Password is required.";
      }

      if (
        bindMode &&
        !(VALID_SMPP_BIND_MODES as ReadonlyArray<string>).includes(bindMode)
      ) {
        return 'SMPP: Bind Mode must be "transceiver" or "transmitter".';
      }

      return null;
    }

    case CallAndSmsProviderType.Snpp: {
      const host: string = readStr(config, "host");
      const port: number | undefined = readNum(config, "port");

      if (requireCreds && !host) {
        return "SNPP: Host is required.";
      }

      if (!isValidPort(port)) {
        return "SNPP: Port must be an integer between 1 and 65535.";
      }

      return null;
    }

    case CallAndSmsProviderType.AwsEndUserMessaging: {
      const authError: string | null = validateAwsAuth({
        providerLabel: label,
        config,
        secrets,
        scope: data.scope,
        requireCredentials: requireCreds,
      });

      if (authError) {
        return authError;
      }

      if (requireCreds && data.kind === TwilioMessageKind.Call) {
        if (
          !readStr(config, "voiceOriginationIdentity") &&
          !readStr(config, "originationIdentity")
        ) {
          return `${label}: Origination Identity (phone number ARN or pool ID) is required for voice calls.`;
        }
      }

      return null;
    }

    case CallAndSmsProviderType.AmazonSns: {
      return validateAwsAuth({
        providerLabel: label,
        config,
        secrets,
        scope: data.scope,
        requireCredentials: requireCreds,
      });
    }

    case CallAndSmsProviderType.Telnyx: {
      if (requireCreds && !readStr(secrets, "apiKey")) {
        return "Telnyx: API Key is required.";
      }

      if (requireCreds && data.kind === TwilioMessageKind.SMS) {
        if (
          !readStr(config, "fromNumber") &&
          !readStr(config, "smsPhoneNumbers") &&
          !readStr(config, "messagingProfileId")
        ) {
          return "Telnyx: From Phone Number or Messaging Profile ID is required for SMS.";
        }
      }

      if (requireCreds && data.kind === TwilioMessageKind.Call) {
        if (!readStr(config, "fromNumber")) {
          return "Telnyx: From Phone Number is required for voice calls.";
        }

        if (
          !readStr(config, "texmlApplicationId") &&
          !readStr(config, "connectionId")
        ) {
          return "Telnyx: TeXML Application ID (or Connection ID) is required for voice calls.";
        }
      }

      return null;
    }

    case CallAndSmsProviderType.Vonage: {
      if (requireCreds && data.kind === TwilioMessageKind.SMS) {
        const hasApiKeyAuth: boolean =
          Boolean(readStr(config, "apiKey")) &&
          Boolean(readStr(secrets, "apiSecret"));
        const hasAppAuth: boolean =
          Boolean(readStr(config, "applicationId")) &&
          Boolean(readStr(secrets, "privateKey"));

        if (!hasApiKeyAuth && !hasAppAuth) {
          return "Vonage: API Key & API Secret (or Application ID & Private Key) are required for SMS.";
        }

        if (!readStr(config, "smsFrom") && !readStr(config, "fromNumber")) {
          return "Vonage: From Number or Sender ID is required for SMS.";
        }
      }

      if (requireCreds && data.kind === TwilioMessageKind.Call) {
        if (
          !readStr(config, "applicationId") ||
          !readStr(secrets, "privateKey")
        ) {
          return "Vonage: Application ID and Private Key are required for voice calls.";
        }

        if (!readStr(config, "fromNumber")) {
          return "Vonage: From Phone Number is required for voice calls.";
        }
      }

      return null;
    }

    case CallAndSmsProviderType.Plivo: {
      if (requireCreds && !readStr(config, "authId")) {
        return "Plivo: Auth ID is required.";
      }

      if (requireCreds && !readStr(secrets, "authToken")) {
        return "Plivo: Auth Token is required.";
      }

      if (
        requireCreds &&
        data.kind === TwilioMessageKind.SMS &&
        !readStr(config, "smsPhoneNumbers") &&
        !readStr(config, "fromNumber")
      ) {
        return "Plivo: From Phone Number is required for SMS.";
      }

      if (
        requireCreds &&
        data.kind === TwilioMessageKind.Call &&
        !readStr(config, "fromNumber")
      ) {
        return "Plivo: From Phone Number is required for voice calls.";
      }

      return null;
    }

    case CallAndSmsProviderType.AzureCommunicationServices: {
      const endpoint: string = readStr(config, "endpoint");

      if (requireCreds && !endpoint) {
        return "Azure Communication Services: Endpoint URL is required.";
      }

      if (endpoint && !isValidHttpUrl(endpoint)) {
        return "Azure Communication Services: Endpoint must be a valid https:// URL.";
      }

      if (requireCreds && !readStr(secrets, "accessKey")) {
        return "Azure Communication Services: Access Key is required.";
      }

      if (
        requireCreds &&
        !readStr(config, "fromNumber") &&
        !(
          data.kind === TwilioMessageKind.SMS &&
          readStr(config, "smsPhoneNumbers")
        )
      ) {
        return "Azure Communication Services: From Phone Number is required.";
      }

      return null;
    }

    case CallAndSmsProviderType.Sinch: {
      const region: string = readStr(config, "region") || "us";

      if (!(VALID_SINCH_REGIONS as ReadonlyArray<string>).includes(region)) {
        return `Sinch: Region must be one of ${VALID_SINCH_REGIONS.join(", ")}.`;
      }

      if (requireCreds && data.kind === TwilioMessageKind.SMS) {
        if (
          !readStr(config, "servicePlanId") ||
          !readStr(secrets, "apiToken")
        ) {
          return "Sinch: Service Plan ID and API Token are required for SMS.";
        }

        if (!readStr(config, "smsFrom") && !readStr(config, "fromNumber")) {
          return "Sinch: From Number or Sender ID is required for SMS.";
        }
      }

      if (requireCreds && data.kind === TwilioMessageKind.Call) {
        if (
          !readStr(config, "applicationKey") ||
          !readStr(secrets, "applicationSecret")
        ) {
          return "Sinch: Application Key and Application Secret are required for voice calls.";
        }

        if (!readStr(config, "fromNumber")) {
          return "Sinch: From Phone Number (CLI) is required for voice calls.";
        }
      }

      return null;
    }

    case CallAndSmsProviderType.SipVoiceGateway: {
      const gatewayUrl: string = readStr(config, "gatewayUrl");

      if (requireCreds && !gatewayUrl) {
        return "SIP Voice Gateway: Gateway URL is required.";
      }

      if (gatewayUrl && !isValidHttpUrl(gatewayUrl)) {
        return "SIP Voice Gateway: Gateway URL must be a valid http:// or https:// URL.";
      }

      const sipPort: number | undefined = readNum(config, "sipPbxPort");

      if (!isValidPort(sipPort)) {
        return "SIP Voice Gateway: SIP PBX Port must be an integer between 1 and 65535.";
      }

      return null;
    }

    default:
      return `Unsupported provider type: ${String(data.providerType)}.`;
  }
}

/*
 * Returns every user-supplied URL inside a provider config that OneUptime will
 * send outbound HTTP requests to, so callers can run SSRFProtection checks.
 */
export function extractProviderOutboundUrls(
  providerType: CallAndSmsProviderType,
  config: JSONObject | undefined,
): Array<string> {
  if (!config) {
    return [];
  }

  const urls: Array<string> = [];

  const pushIfPresent: (key: string) => void = (key: string): void => {
    const val: string = readStr(config, key);

    if (val) {
      urls.push(val);
    }
  };

  switch (providerType) {
    case CallAndSmsProviderType.Gateway:
      pushIfPresent("url");
      break;
    case CallAndSmsProviderType.HttpTemplate:
      pushIfPresent("url");
      pushIfPresent("callUrl");
      pushIfPresent("tokenUrl");
      break;
    case CallAndSmsProviderType.SipVoiceGateway:
      pushIfPresent("gatewayUrl");
      break;
    case CallAndSmsProviderType.AzureCommunicationServices:
      pushIfPresent("endpoint");
      pushIfPresent("cognitiveServicesEndpoint");
      break;
    default:
      break;
  }

  return urls;
}

export interface ProviderTcpTarget {
  host: string;
  port: number;
  label: string;
}

export function extractProviderTcpTargets(
  providerType: CallAndSmsProviderType,
  config: JSONObject | undefined,
): Array<ProviderTcpTarget> {
  if (!config) {
    return [];
  }

  if (providerType === CallAndSmsProviderType.Smpp) {
    const host: string = readStr(config, "host");
    if (!host) {
      return [];
    }

    const port: number = readNum(config, "port") ?? 2775;
    return [{ host, port, label: "SMPP server" }];
  }

  if (providerType === CallAndSmsProviderType.Snpp) {
    const host: string = readStr(config, "host");
    if (!host) {
      return [];
    }

    const port: number = readNum(config, "port") ?? 444;
    return [{ host, port, label: "SNPP server" }];
  }

  return [];
}
