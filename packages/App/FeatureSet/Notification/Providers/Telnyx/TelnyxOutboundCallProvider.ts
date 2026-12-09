import CallStatus from "Common/Types/Call/CallStatus";
import { GatherInput, Say } from "Common/Types/Call/CallRequest";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import {
  CALL_DEFAULT_PROMPT_TIMEOUT_IN_SECONDS,
  CALL_KEYPAD_FINISH_ON_KEY,
  CALL_PROMPT_REPEATS,
  CALL_PROMPT_REPEAT_PAUSE_IN_SECONDS,
} from "Common/Utils/Call/CallKeypad";
import {
  CallProviderSendInput,
  CallProviderSendResult,
  IOutboundCallProvider,
} from "../IOutboundCallProvider";
import { buildProviderStatusCallbackUrl } from "../../Utils/ProviderCallbackUrl";
import {
  escapeXml,
  ParsedTelnyxConfig,
  readTelnyxConfig,
  telnyxApiRequest,
} from "./TelnyxClient";

function buildSayTag(text: string, voice: string, language: string): string {
  const attrs: Array<string> = [];

  if (voice) {
    attrs.push(`voice="${escapeXml(voice)}"`);
  }

  if (language) {
    attrs.push(`language="${escapeXml(language)}"`);
  }

  const attrStr: string = attrs.length > 0 ? ` ${attrs.join(" ")}` : "";
  return `<Say${attrStr}>${escapeXml(text)}</Say>`;
}

export function buildTelnyxTeXml(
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

      const gatherAttrs: Array<string> = [
        'input="dtmf"',
        `numDigits="${gather.numDigits}"`,
        `timeout="${timeout}"`,
        'method="POST"',
        `finishOnKey="${escapeXml(CALL_KEYPAD_FINISH_ON_KEY)}"`,
      ];

      if (actionUrl) {
        gatherAttrs.push(`action="${escapeXml(actionUrl)}"`);
      }

      parts.push(`<Gather ${gatherAttrs.join(" ")}>`);

      for (const s of pendingSays) {
        if (!s.afterPrompt) {
          parts.push(buildSayTag(s.sayMessage, voice, language));
        }
      }

      if (gather.introMessage) {
        parts.push(buildSayTag(gather.introMessage, voice, language));
      }

      for (const s of pendingSays) {
        if (s.afterPrompt) {
          parts.push(buildSayTag(s.sayMessage, voice, language));
        }
      }

      for (let r: number = 0; r < CALL_PROMPT_REPEATS; r++) {
        parts.push(`<Pause length="${CALL_PROMPT_REPEAT_PAUSE_IN_SECONDS}"/>`);

        for (const s of pendingSays) {
          if (s.repeated) {
            parts.push(buildSayTag(s.sayMessage, voice, language));
          }
        }

        if (gather.introMessage) {
          parts.push(buildSayTag(gather.introMessage, voice, language));
        }
      }

      parts.push("</Gather>");

      if (gather.noInputMessage) {
        parts.push(buildSayTag(gather.noInputMessage, voice, language));
      }

      pendingSays = [];
    }
  }

  for (const s of pendingSays) {
    parts.push(buildSayTag(s.sayMessage, voice, language));
  }

  if (
    !hasGather &&
    input.callRequest.data.length === 0 &&
    input.spokenMessage
  ) {
    parts.push(
      buildSayTag(
        input.inLanguage?.message || input.spokenMessage,
        voice,
        language,
      ),
    );
  }

  parts.push("<Hangup/>", "</Response>");
  return parts.join("");
}

export class TelnyxOutboundCallProvider implements IOutboundCallProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.Telnyx;

  public async makeCall(
    input: CallProviderSendInput,
  ): Promise<CallProviderSendResult> {
    const cfg: ParsedTelnyxConfig = readTelnyxConfig(input.config);

    if (!cfg.apiKey) {
      throw new BadDataException("Telnyx: API Key is required.").asUserError();
    }

    if (!cfg.fromNumber) {
      throw new BadDataException(
        "Telnyx: From Phone Number is required for voice calls.",
      ).asUserError();
    }

    const appId: string = cfg.texmlApplicationId || cfg.connectionId;

    if (!appId) {
      throw new BadDataException(
        "Telnyx: TeXML Application ID (or Connection ID) is required for voice calls.",
      ).asUserError();
    }

    const texml: string = buildTelnyxTeXml(input, cfg.callVoice);

    const payload: JSONObject = {
      To: input.callRequest.to.toString(),
      From: cfg.fromNumber,
      Texml: texml,
    };

    const statusCallbackUrl: string | undefined =
      buildProviderStatusCallbackUrl(
        input.statusCallbackUrl,
        "call",
        "telnyx-status-callback",
      );

    if (statusCallbackUrl) {
      payload["StatusCallback"] = statusCallbackUrl;
      payload["StatusCallbackEvent"] = "initiated ringing answered completed";
      payload["StatusCallbackMethod"] = "POST";
    }

    if (input.detectVoicemail) {
      payload["MachineDetection"] = "DetectMessageEnd";
    }

    const res: JSONObject = await telnyxApiRequest({
      apiKey: cfg.apiKey,
      method: "POST",
      path: `/texml/calls/${encodeURIComponent(appId)}`,
      body: payload,
      slotIdentifier: input.config.configId || appId,
    });

    const dataObj: JSONObject =
      res["data"] && typeof res["data"] === "object"
        ? (res["data"] as JSONObject)
        : res;

    const callId: string =
      (typeof dataObj["call_sid"] === "string" && dataObj["call_sid"].trim()) ||
      (typeof dataObj["sid"] === "string" && dataObj["sid"].trim()) ||
      (typeof dataObj["call_control_id"] === "string" &&
        dataObj["call_control_id"].trim()) ||
      (input.callLogId || ObjectID.generate()).toString();

    let fromNumber: Phone | undefined = undefined;

    try {
      fromNumber = new Phone(cfg.fromNumber);
    } catch {
      fromNumber = undefined;
    }

    return {
      status: CallStatus.Success,
      statusMessage: `Accepted by Telnyx TeXML. Call ID: ${callId}`,
      providerCallId: callId,
      fromNumber,
      awaitsCallback: Boolean(input.statusCallbackUrl),
    };
  }
}

export default new TelnyxOutboundCallProvider();
