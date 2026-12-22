import { JSONObject } from "../JSON";
import { TwilioMessageKind } from "../../Utils/Project/TwilioAccount";
import {
  ResolvedCallAndSmsProviderConfig,
  validateProviderConfiguration,
} from "./CallAndSmsProviderConfig";
import CallAndSmsProviderTypes, {
  CallAndSmsProviderType,
} from "./CallAndSmsProviderType";

/*
 * GLOBAL SMS AND CALL PROVIDER ENVIRONMENT OVERRIDES.
 *
 * Allows self-hosted, Helm, Terraform, and air-gapped deployments to configure
 * SMS and Voice Call providers independently (mix-and-match!) via environment
 * variables without storing secrets in Postgres:
 *
 *   GLOBAL_SMS_PROVIDER=smpp
 *   GLOBAL_SMS_PROVIDER_CONFIG_JSON='{"host":"smsc.internal","port":2775,"fromNumber":"+15550100"}'
 *   GLOBAL_SMS_PROVIDER_SECRETS_JSON='{"systemId":"oneuptime","password":"..."}'
 *
 *   GLOBAL_CALL_PROVIDER=sip-voice-gateway
 *   GLOBAL_CALL_PROVIDER_CONFIG_JSON='{"gatewayUrl":"http://sip-voice-gateway:3500"}'
 *   GLOBAL_CALL_PROVIDER_SECRETS_JSON='{"sharedSecret":"..."}'
 *
 * Pure, with no Node or browser APIs.
 */

export enum ServerCallAndSmsEnvironmentVariable {
  SmsProvider = "GLOBAL_SMS_PROVIDER",
  SmsProviderConfigJson = "GLOBAL_SMS_PROVIDER_CONFIG_JSON",
  SmsProviderSecretsJson = "GLOBAL_SMS_PROVIDER_SECRETS_JSON",
  CallProvider = "GLOBAL_CALL_PROVIDER",
  CallProviderConfigJson = "GLOBAL_CALL_PROVIDER_CONFIG_JSON",
  CallProviderSecretsJson = "GLOBAL_CALL_PROVIDER_SECRETS_JSON",
}

const PROVIDER_ALIASES: Readonly<Record<string, CallAndSmsProviderType>> = {
  twilio: CallAndSmsProviderType.Twilio,
  gateway: CallAndSmsProviderType.Gateway,
  "http-template": CallAndSmsProviderType.HttpTemplate,
  httptemplate: CallAndSmsProviderType.HttpTemplate,
  http_template: CallAndSmsProviderType.HttpTemplate,
  smseagle: CallAndSmsProviderType.HttpTemplate,
  teltonika: CallAndSmsProviderType.HttpTemplate,
  smpp: CallAndSmsProviderType.Smpp,
  snpp: CallAndSmsProviderType.Snpp,
  "aws-end-user-messaging": CallAndSmsProviderType.AwsEndUserMessaging,
  awsendusermessaging: CallAndSmsProviderType.AwsEndUserMessaging,
  aws_end_user_messaging: CallAndSmsProviderType.AwsEndUserMessaging,
  "aws-pinpoint": CallAndSmsProviderType.AwsEndUserMessaging,
  "aws-sns": CallAndSmsProviderType.AmazonSns,
  awssns: CallAndSmsProviderType.AmazonSns,
  aws_sns: CallAndSmsProviderType.AmazonSns,
  sns: CallAndSmsProviderType.AmazonSns,
  telnyx: CallAndSmsProviderType.Telnyx,
  vonage: CallAndSmsProviderType.Vonage,
  nexmo: CallAndSmsProviderType.Vonage,
  plivo: CallAndSmsProviderType.Plivo,
  "azure-acs": CallAndSmsProviderType.AzureCommunicationServices,
  azureacs: CallAndSmsProviderType.AzureCommunicationServices,
  azure_acs: CallAndSmsProviderType.AzureCommunicationServices,
  azure: CallAndSmsProviderType.AzureCommunicationServices,
  sinch: CallAndSmsProviderType.Sinch,
  "sip-voice-gateway": CallAndSmsProviderType.SipVoiceGateway,
  sipvoicegateway: CallAndSmsProviderType.SipVoiceGateway,
  sip_voice_gateway: CallAndSmsProviderType.SipVoiceGateway,
  sip: CallAndSmsProviderType.SipVoiceGateway,
};

export interface ServerChannelProviderEnvReading {
  isSet: boolean;
  providerType: CallAndSmsProviderType | null;
  resolved: ResolvedCallAndSmsProviderConfig | null;
  problems: Array<string>;
}

export interface ServerCallAndSmsEnvironmentReading {
  sms: ServerChannelProviderEnvReading;
  call: ServerChannelProviderEnvReading;
}

export function parseProviderTypeEnvValue(
  raw: string | undefined,
): CallAndSmsProviderType | null {
  if (!raw || !raw.trim()) {
    return null;
  }

  const trimmed: string = raw.trim();

  if (CallAndSmsProviderTypes.isProviderType(trimmed)) {
    return trimmed;
  }

  const normalized: string = trimmed.toLowerCase().replace(/\s+/g, "-");
  return PROVIDER_ALIASES[normalized] || null;
}

function parseJsonObjectEnv(data: {
  raw: string | undefined;
  varName: string;
  isSecret: boolean;
}): { value: JSONObject; error: string | null } {
  if (!data.raw || !data.raw.trim()) {
    return { value: {}, error: null };
  }

  try {
    const parsed: unknown = JSON.parse(data.raw);

    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return {
        value: {},
        error: `${data.varName} must be a JSON object.`,
      };
    }

    return { value: parsed as JSONObject, error: null };
  } catch {
    return {
      value: {},
      error: data.isSecret
        ? `${data.varName} is not valid JSON.`
        : `${data.varName} must be valid JSON.`,
    };
  }
}

function readChannelEnv(
  env: Readonly<Record<string, string | undefined>>,
  kind: TwilioMessageKind,
): ServerChannelProviderEnvReading {
  const providerVar: ServerCallAndSmsEnvironmentVariable =
    kind === TwilioMessageKind.SMS
      ? ServerCallAndSmsEnvironmentVariable.SmsProvider
      : ServerCallAndSmsEnvironmentVariable.CallProvider;
  const configVar: ServerCallAndSmsEnvironmentVariable =
    kind === TwilioMessageKind.SMS
      ? ServerCallAndSmsEnvironmentVariable.SmsProviderConfigJson
      : ServerCallAndSmsEnvironmentVariable.CallProviderConfigJson;
  const secretsVar: ServerCallAndSmsEnvironmentVariable =
    kind === TwilioMessageKind.SMS
      ? ServerCallAndSmsEnvironmentVariable.SmsProviderSecretsJson
      : ServerCallAndSmsEnvironmentVariable.CallProviderSecretsJson;

  const rawProvider: string | undefined = env[providerVar];

  if (!rawProvider || !rawProvider.trim()) {
    return {
      isSet: false,
      providerType: null,
      resolved: null,
      problems: [],
    };
  }

  const providerType: CallAndSmsProviderType | null =
    parseProviderTypeEnvValue(rawProvider);

  if (!providerType) {
    return {
      isSet: true,
      providerType: null,
      resolved: null,
      problems: [
        `${providerVar} is set to an unknown provider "${rawProvider.trim()}".`,
      ],
    };
  }

  if (!CallAndSmsProviderTypes.supportsKind(providerType, kind)) {
    const channelLabel: string =
      kind === TwilioMessageKind.SMS ? "SMS" : "Call";
    return {
      isSet: true,
      providerType,
      resolved: null,
      problems: [
        `${providerVar} is set to ${providerType}, which does not support ${channelLabel}.`,
      ],
    };
  }

  if (providerType === CallAndSmsProviderType.Twilio) {
    return {
      isSet: true,
      providerType,
      resolved: null,
      problems: [],
    };
  }

  const problems: Array<string> = [];
  const configParsed: { value: JSONObject; error: string | null } =
    parseJsonObjectEnv({
      raw: env[configVar],
      varName: configVar,
      isSecret: false,
    });
  const secretsParsed: { value: JSONObject; error: string | null } =
    parseJsonObjectEnv({
      raw: env[secretsVar],
      varName: secretsVar,
      isSecret: true,
    });

  if (configParsed.error) {
    problems.push(configParsed.error);
  }

  if (secretsParsed.error) {
    problems.push(secretsParsed.error);
  }

  if (problems.length > 0) {
    return {
      isSet: true,
      providerType,
      resolved: null,
      problems,
    };
  }

  const validationError: string | null = validateProviderConfiguration({
    providerType,
    config: configParsed.value,
    secrets: secretsParsed.value,
    scope: "global",
    kind,
    requireCredentials: true,
  });

  if (validationError) {
    return {
      isSet: true,
      providerType,
      resolved: null,
      problems: [`${providerVar} (${providerType}): ${validationError}`],
    };
  }

  const resolved: ResolvedCallAndSmsProviderConfig = {
    providerType,
    providerConfig: configParsed.value,
    providerSecrets: secretsParsed.value,
    callVoice:
      typeof configParsed.value["callVoice"] === "string"
        ? configParsed.value["callVoice"]
        : undefined,
  };

  if (providerType === CallAndSmsProviderType.Gateway) {
    const url: string =
      typeof configParsed.value["url"] === "string"
        ? configParsed.value["url"].trim()
        : "";
    resolved.gateway = {
      url,
      secret:
        typeof secretsParsed.value["secret"] === "string"
          ? secretsParsed.value["secret"]
          : "",
      ...(configParsed.value["enableStatusCallback"] === true
        ? { enableStatusCallback: true }
        : {}),
    };
  }

  return {
    isSet: true,
    providerType,
    resolved,
    problems: [],
  };
}

export default class ServerCallAndSmsEnvironment {
  public static read(
    env: Readonly<Record<string, string | undefined>>,
  ): ServerCallAndSmsEnvironmentReading {
    return {
      sms: readChannelEnv(env, TwilioMessageKind.SMS),
      call: readChannelEnv(env, TwilioMessageKind.Call),
    };
  }

  public static readChannel(
    env: Readonly<Record<string, string | undefined>>,
    kind: TwilioMessageKind,
  ): ServerChannelProviderEnvReading {
    return readChannelEnv(env, kind);
  }
}
