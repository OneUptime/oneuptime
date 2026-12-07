import CallStatus from "Common/Types/Call/CallStatus";
import { GatherInput, Say } from "Common/Types/Call/CallRequest";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import { CALL_DEFAULT_PROMPT_TIMEOUT_IN_SECONDS } from "Common/Utils/Call/CallKeypad";
import { buildProviderStatusCallbackUrl } from "../../Utils/ProviderCallbackUrl";
import ProviderHttpClient, {
  ProviderHttpResponse,
} from "../../Utils/ProviderHttpClient";
import {
  CallProviderSendInput,
  CallProviderSendResult,
  IOutboundCallProvider,
} from "../IOutboundCallProvider";
import {
  ParsedVonageConfig,
  readVonageConfig,
  signVonageJwt,
  stripLeadingPlus,
} from "./VonageAuth";

const VONAGE_VOICE_CALLS_URL: string = "https://api.nexmo.com/v1/calls";

export function buildVonageNcco(
  input: CallProviderSendInput,
  voice: string,
): Array<JSONObject> {
  const language: string = input.inLanguage?.language || "en-US";
  const actions: Array<JSONObject> = [];

  const makeTalkAction: (text: string, bargeIn: boolean) => JSONObject = (
    text: string,
    bargeIn: boolean,
  ): JSONObject => {
    const action: JSONObject = {
      action: "talk",
      text,
      language,
      bargeIn,
    };

    if (voice) {
      action["style"] = 0;
    }

    return action;
  };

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

      const preText: Array<string> = [];

      for (const s of pendingSays) {
        if (!s.afterPrompt) {
          preText.push(s.sayMessage);
        }
      }

      if (gather.introMessage) {
        preText.push(gather.introMessage);
      }

      for (const s of pendingSays) {
        if (s.afterPrompt) {
          preText.push(s.sayMessage);
        }
      }

      if (preText.length > 0) {
        actions.push(makeTalkAction(preText.join(" "), true));
      }

      const inputAction: JSONObject = {
        action: "input",
        type: ["dtmf"],
        dtmf: {
          maxDigits: gather.numDigits,
          timeOut:
            gather.timeoutInSeconds || CALL_DEFAULT_PROMPT_TIMEOUT_IN_SECONDS,
        },
      };

      if (gather.responseUrl) {
        inputAction["eventUrl"] = [gather.responseUrl.toString()];
        inputAction["eventMethod"] = "POST";
      }

      actions.push(inputAction);

      if (gather.noInputMessage) {
        actions.push(makeTalkAction(gather.noInputMessage, false));
      }

      pendingSays = [];
    }
  }

  if (pendingSays.length > 0) {
    actions.push(
      makeTalkAction(
        pendingSays
          .map((s: Say): string => {
            return s.sayMessage;
          })
          .join(" "),
        false,
      ),
    );
  }

  if (!hasGather && actions.length === 0 && input.spokenMessage) {
    actions.push(
      makeTalkAction(input.inLanguage?.message || input.spokenMessage, false),
    );
  }

  return actions;
}

export class VonageOutboundCallProvider implements IOutboundCallProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.Vonage;

  public async makeCall(
    input: CallProviderSendInput,
  ): Promise<CallProviderSendResult> {
    const cfg: ParsedVonageConfig = readVonageConfig(input.config);

    if (!cfg.applicationId || !cfg.privateKeyPem) {
      throw new BadDataException(
        "Vonage: Application ID and Private Key are required for voice calls.",
      ).asUserError();
    }

    if (!cfg.fromNumber) {
      throw new BadDataException(
        "Vonage: From Phone Number is required for voice calls.",
      ).asUserError();
    }

    const jwt: string = signVonageJwt({
      applicationId: cfg.applicationId,
      privateKeyPem: cfg.privateKeyPem,
    });

    const ncco: Array<JSONObject> = buildVonageNcco(input, cfg.callVoice);
    const statusCallbackUrl: string | undefined =
      buildProviderStatusCallbackUrl(
        input.statusCallbackUrl,
        "call",
        "vonage-status-callback",
      );

    const payload: JSONObject = {
      to: [
        {
          type: "phone",
          number: stripLeadingPlus(input.callRequest.to.toString()),
        },
      ],
      from: { type: "phone", number: stripLeadingPlus(cfg.fromNumber) },
      ncco,
    };

    if (statusCallbackUrl) {
      payload["event_url"] = [statusCallbackUrl];
      payload["event_method"] = "POST";
    }

    if (input.detectVoicemail) {
      payload["machine_detection"] = "continue";
    }

    const response: ProviderHttpResponse = await ProviderHttpClient.request({
      providerName: "Vonage Voice",
      mode: "public",
      url: VONAGE_VOICE_CALLS_URL,
      method: "POST",
      headers: {
        Authorization: `Bearer ${jwt}`,
        "Content-Type": "application/json",
        Accept: "application/json",
      },
      body: JSON.stringify(payload),
      slotKey: ProviderHttpClient.buildSlotKey(
        "VonageVoice",
        input.config.configId || cfg.applicationId,
      ),
      secretsToScrub: [jwt, cfg.privateKeyPem],
    });

    if (response.status < 200 || response.status >= 300) {
      const scrubbed: string = ProviderHttpClient.scrub(response.bodyText, [
        jwt,
        cfg.privateKeyPem,
      ]);
      const error: BadDataException = new BadDataException(
        `Vonage Voice returned HTTP ${response.status} (${scrubbed}).`,
      ).asUserError();
      (error as unknown as { statusCode?: number | undefined }).statusCode =
        response.status;
      throw error;
    }

    const parsed: JSONObject = (JSON.parse(response.bodyText || "{}") ||
      {}) as JSONObject;
    const callId: string =
      typeof parsed["uuid"] === "string" && parsed["uuid"].trim()
        ? parsed["uuid"].trim()
        : (input.callLogId || ObjectID.generate()).toString();

    let fromNumber: Phone | undefined = undefined;

    try {
      fromNumber = new Phone(cfg.fromNumber);
    } catch {
      fromNumber = undefined;
    }

    return {
      status: CallStatus.Success,
      statusMessage: `Accepted by Vonage Voice. Call UUID: ${callId}`,
      providerCallId: callId,
      fromNumber,
      awaitsCallback: Boolean(statusCallbackUrl),
    };
  }
}

export default new VonageOutboundCallProvider();
