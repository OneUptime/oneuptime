import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import CallStatus from "Common/Types/Call/CallStatus";
import { GatherInput, Say } from "Common/Types/Call/CallRequest";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import {
  CALL_DEFAULT_PROMPT_TIMEOUT_IN_SECONDS,
  CALL_PROMPT_REPEATS,
  CALL_PROMPT_REPEAT_PAUSE_IN_SECONDS,
} from "Common/Utils/Call/CallKeypad";
import { buildProviderStatusCallbackUrl } from "../../Utils/ProviderCallbackUrl";
import {
  CallProviderSendInput,
  CallProviderSendResult,
  IOutboundCallProvider,
} from "../IOutboundCallProvider";
import {
  escapePlivoXml,
  ParsedPlivoConfig,
  plivoApiRequest,
  readPlivoConfig,
} from "./PlivoClient";

const PLIVO_ANSWER_CACHE_NAMESPACE: string = "plivo-answer-xml";
const PLIVO_ANSWER_TTL_SECONDS: number = 600;
const inMemoryAnswerXml: Map<string, string> = new Map();

export async function storePlivoAnswerXml(
  cacheKey: string,
  xml: string,
): Promise<void> {
  inMemoryAnswerXml.set(cacheKey, xml);

  try {
    await GlobalCache.setString(PLIVO_ANSWER_CACHE_NAMESPACE, cacheKey, xml, {
      expiresInSeconds: PLIVO_ANSWER_TTL_SECONDS,
    });
  } catch {
    // Fallback to in-memory cache when Valkey is unavailable (e.g. unit tests).
  }
}

export async function loadPlivoAnswerXml(
  cacheKey: string,
): Promise<string | null> {
  try {
    const cached: string | null = await GlobalCache.getString(
      PLIVO_ANSWER_CACHE_NAMESPACE,
      cacheKey,
    );

    if (cached) {
      return cached;
    }
  } catch {
    // Ignore cache errors and check in-memory fallback.
  }

  return inMemoryAnswerXml.get(cacheKey) || null;
}

export function clearPlivoInMemoryAnswerCache(): void {
  inMemoryAnswerXml.clear();
}

function buildSpeakTag(text: string, voice: string, language: string): string {
  const attrs: Array<string> = [];

  if (voice) {
    attrs.push(`voice="${escapePlivoXml(voice)}"`);
  }

  if (language) {
    attrs.push(`language="${escapePlivoXml(language)}"`);
  }

  const attrStr: string = attrs.length > 0 ? ` ${attrs.join(" ")}` : "";
  return `<Speak${attrStr}>${escapePlivoXml(text)}</Speak>`;
}

export function buildPlivoVoiceXml(
  input: CallProviderSendInput,
  voice: string,
): string {
  const language: string = input.inLanguage?.language || "en-US";
  const parts: Array<string> = [
    '<?xml version="1.0" encoding="UTF-8"?>',
    "<Response>",
  ];

  let pendingSays: Array<Say> = [];
  let hasGather: boolean = false;

  for (const item of input.callRequest.data) {
    if ((item as Say).sayMessage) {
      pendingSays.push(item as Say);
      continue;
    }

    const gather: GatherInput = item as GatherInput;

    if (gather && gather.numDigits > 0) {
      hasGather = true;
      const timeout: number =
        gather.timeoutInSeconds || CALL_DEFAULT_PROMPT_TIMEOUT_IN_SECONDS;
      const actionUrl: string = gather.responseUrl
        ? gather.responseUrl.toString()
        : "";

      const attrs: Array<string> = [
        'inputType="dtmf"',
        `numDigits="${gather.numDigits}"`,
        `executionTimeout="${timeout}"`,
        'method="POST"',
        'redirect="true"',
      ];

      if (actionUrl) {
        attrs.push(`action="${escapePlivoXml(actionUrl)}"`);
      }

      parts.push(`<GetInput ${attrs.join(" ")}>`);

      for (const s of pendingSays) {
        if (!s.afterPrompt) {
          parts.push(buildSpeakTag(s.sayMessage, voice, language));
        }
      }

      if (gather.introMessage) {
        parts.push(buildSpeakTag(gather.introMessage, voice, language));
      }

      for (const s of pendingSays) {
        if (s.afterPrompt) {
          parts.push(buildSpeakTag(s.sayMessage, voice, language));
        }
      }

      for (let r: number = 0; r < CALL_PROMPT_REPEATS; r++) {
        parts.push(`<Wait length="${CALL_PROMPT_REPEAT_PAUSE_IN_SECONDS}"/>`);

        for (const s of pendingSays) {
          if (s.repeated) {
            parts.push(buildSpeakTag(s.sayMessage, voice, language));
          }
        }

        if (gather.introMessage) {
          parts.push(buildSpeakTag(gather.introMessage, voice, language));
        }
      }

      parts.push("</GetInput>");

      if (gather.noInputMessage) {
        parts.push(buildSpeakTag(gather.noInputMessage, voice, language));
      }

      pendingSays = [];
    }
  }

  for (const s of pendingSays) {
    parts.push(buildSpeakTag(s.sayMessage, voice, language));
  }

  if (
    !hasGather &&
    input.callRequest.data.length === 0 &&
    input.spokenMessage
  ) {
    parts.push(
      buildSpeakTag(
        input.inLanguage?.message || input.spokenMessage,
        voice,
        language,
      ),
    );
  }

  parts.push("<Hangup/>", "</Response>");
  return parts.join("");
}

export class PlivoOutboundCallProvider implements IOutboundCallProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.Plivo;

  public async makeCall(
    input: CallProviderSendInput,
  ): Promise<CallProviderSendResult> {
    const cfg: ParsedPlivoConfig = readPlivoConfig(input.config);

    if (!cfg.authId || !cfg.authToken) {
      throw new BadDataException(
        "Plivo: Auth ID and Auth Token are required.",
      ).asUserError();
    }

    if (!cfg.fromNumber) {
      throw new BadDataException(
        "Plivo: From Phone Number is required for voice calls.",
      ).asUserError();
    }

    const xml: string = buildPlivoVoiceXml(input, cfg.callVoice);
    const callLogKey: string = (
      input.callLogId || ObjectID.generate()
    ).toString();
    await storePlivoAnswerXml(callLogKey, xml);

    const statusCallbackUrl: string | undefined =
      buildProviderStatusCallbackUrl(
        input.statusCallbackUrl,
        "call",
        "plivo-status-callback",
      );
    const answerUrl: string | undefined = buildProviderStatusCallbackUrl(
      input.statusCallbackUrl,
      "call",
      "plivo-answer",
    );

    if (!answerUrl) {
      throw new BadDataException(
        "Plivo: Public Host URL is required to serve Plivo answer XML for outbound calls.",
      ).asUserError();
    }

    const payload: JSONObject = {
      from: cfg.fromNumber,
      to: input.callRequest.to.toString(),
      answer_url: answerUrl,
      answer_method: "POST",
    };

    if (statusCallbackUrl) {
      payload["hangup_url"] = statusCallbackUrl;
      payload["hangup_method"] = "POST";
    }

    if (input.detectVoicemail && statusCallbackUrl) {
      payload["machine_detection"] = "true";
      payload["machine_detection_time"] = 5000;
      payload["machine_detection_url"] = statusCallbackUrl;
      payload["machine_detection_method"] = "POST";
    }

    const res: JSONObject = await plivoApiRequest({
      authId: cfg.authId,
      authToken: cfg.authToken,
      method: "POST",
      path: "/Call/",
      body: payload,
      slotIdentifier: input.config.configId || cfg.authId,
    });

    const callId: string =
      (typeof res["request_uuid"] === "string" && res["request_uuid"].trim()) ||
      (Array.isArray(res["request_uuid"]) &&
        typeof res["request_uuid"][0] === "string" &&
        res["request_uuid"][0].trim()) ||
      callLogKey;

    let fromNumber: Phone | undefined = undefined;

    try {
      fromNumber = new Phone(cfg.fromNumber);
    } catch {
      fromNumber = undefined;
    }

    return {
      status: CallStatus.Success,
      statusMessage: `Accepted by Plivo Voice. Request UUID: ${callId}`,
      providerCallId: callId,
      fromNumber,
      awaitsCallback: Boolean(statusCallbackUrl),
    };
  }
}

export default new PlivoOutboundCallProvider();
