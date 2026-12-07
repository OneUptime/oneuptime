import CallStatus from "Common/Types/Call/CallStatus";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import {
  CallProviderSendInput,
  CallProviderSendResult,
  IOutboundCallProvider,
} from "../IOutboundCallProvider";
import {
  resolveAwsMessagingCredentials,
  ResolvedAwsCallContext,
  sendAwsJsonRpcRequest,
} from "./AwsMessagingClient";

const AWS_EUM_SIGNING_SERVICE: string = "sms-voice";
const AWS_EUM_HOST_SERVICE: string = "sms-voice";
const AWS_EUM_SEND_VOICE_TARGET: string = "PinpointSMSVoiceV2.SendVoiceMessage";

const LANGUAGE_TO_POLLY_VOICE: Readonly<Record<string, string>> = {
  en: "MATTHEW",
  de: "VICKI",
  fr: "LEA",
  es: "LUCIA",
  pt: "CAMILA",
  it: "BIANCA",
  nl: "LOTTE",
  ja: "MIZUKI",
  zh: "ZHIYU",
  ko: "SEOYEON",
  hi: "ADITI",
  pl: "EWA",
  ru: "TATYANA",
  sv: "ASTRID",
  da: "NAJA",
  nb: "LIV",
  no: "LIV",
  tr: "FILIZ",
  ar: "ZEINA",
};

function readStr(obj: JSONObject | undefined, key: string): string {
  if (!obj) {
    return "";
  }

  const val: unknown = obj[key];
  return typeof val === "string" ? val.trim() : "";
}

export function escapeXmlForSsml(text: string): string {
  return (text || "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}

export function buildPollySsml(spokenMessage: string): string {
  const sentences: Array<string> = (spokenMessage || "")
    .split(/\n+/)
    .map((line: string): string => {
      return line.trim();
    })
    .filter((line: string): boolean => {
      return line.length > 0;
    });

  if (sentences.length === 0) {
    return "<speak>OneUptime alert notification.</speak>";
  }

  const escaped: Array<string> = sentences.map((s: string): string => {
    return escapeXmlForSsml(s);
  });

  return `<speak>${escaped.join('<break time="400ms"/>')}</speak>`;
}

export function resolvePollyVoiceId(
  explicitVoice: string | undefined,
  languageCode: string | undefined,
): string {
  if (explicitVoice && explicitVoice.trim()) {
    return explicitVoice.trim().toUpperCase();
  }

  const primaryLang: string = (languageCode || "")
    .trim()
    .toLowerCase()
    .split(/[-_]/)[0]!;

  return LANGUAGE_TO_POLLY_VOICE[primaryLang] || "MATTHEW";
}

export class AwsEndUserMessagingCallProvider implements IOutboundCallProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.AwsEndUserMessaging;

  public async makeCall(
    input: CallProviderSendInput,
  ): Promise<CallProviderSendResult> {
    const config: JSONObject = input.config.providerConfig || {};
    const secrets: JSONObject = input.config.providerSecrets || {};

    const context: ResolvedAwsCallContext =
      await resolveAwsMessagingCredentials({
        providerLabel: "AWS End User Messaging Voice",
        config,
        secrets,
        projectId: input.projectId,
        configId: input.config.configId,
      });

    const originationIdentity: string =
      readStr(config, "voiceOriginationIdentity") ||
      readStr(config, "originationIdentity");

    if (!originationIdentity) {
      throw new BadDataException(
        "AWS End User Messaging: Origination Identity (phone number or pool ARN) is required for voice calls.",
      ).asUserError();
    }

    const configurationSetName: string = readStr(
      config,
      "configurationSetName",
    );
    const maxPricePerMinute: string = readStr(config, "maxPricePerMinute");
    const explicitVoice: string =
      readStr(config, "voiceId") || input.config.callVoice || "";

    const messageText: string =
      input.inLanguage?.message || input.spokenMessage;
    const voiceId: string = resolvePollyVoiceId(
      explicitVoice,
      input.inLanguage?.language,
    );
    const ssmlBody: string = buildPollySsml(messageText);

    const payload: JSONObject = {
      DestinationPhoneNumber: input.callRequest.to.toString(),
      OriginationIdentity: originationIdentity,
      MessageBody: ssmlBody,
      MessageBodyTextType: "SSML",
      VoiceId: voiceId,
    };

    if (configurationSetName) {
      payload["ConfigurationSetName"] = configurationSetName;
    }

    if (maxPricePerMinute) {
      payload["MaxPricePerMinute"] = maxPricePerMinute;
    }

    if (input.callLogId) {
      payload["Context"] = {
        oneuptimeCallLogId: input.callLogId.toString(),
      };
    }

    const result: JSONObject = await sendAwsJsonRpcRequest({
      providerLabel: "AWS End User Messaging Voice",
      signingService: AWS_EUM_SIGNING_SERVICE,
      hostService: AWS_EUM_HOST_SERVICE,
      target: AWS_EUM_SEND_VOICE_TARGET,
      payload,
      context,
      slotIdentifier:
        input.config.configId ||
        `aws-eum-voice:${context.region}:${originationIdentity}`,
    });

    const messageId: string =
      typeof result["MessageId"] === "string" && result["MessageId"].trim()
        ? result["MessageId"].trim()
        : (input.callLogId || ObjectID.generate()).toString();

    let fromNumber: Phone | undefined = undefined;

    if (originationIdentity.startsWith("+")) {
      try {
        fromNumber = new Phone(originationIdentity);
      } catch {
        fromNumber = undefined;
      }
    }

    return {
      status: CallStatus.Success,
      statusMessage: `Accepted by AWS End User Messaging Voice (${context.region}, Polly ${voiceId}). Call ID: ${messageId}`,
      providerCallId: messageId,
      fromNumber,
      awaitsCallback: Boolean(configurationSetName),
    };
  }
}

export default new AwsEndUserMessagingCallProvider();
