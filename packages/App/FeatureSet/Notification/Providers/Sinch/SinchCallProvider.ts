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
} from "Common/Utils/Call/CallKeypad";
import ProviderHttpClient, {
  ProviderHttpResponse,
} from "../../Utils/ProviderHttpClient";
import {
  CallProviderSendInput,
  CallProviderSendResult,
  IOutboundCallProvider,
} from "../IOutboundCallProvider";
import {
  getSinchVoiceBaseUrl,
  ParsedSinchConfig,
  readSinchConfig,
  signSinchVoiceRequest,
} from "./SinchAuth";

const SINCH_CALLOUT_PATH: string = "/calling/v1/callouts";
const SINCH_CALL_STATE_NAMESPACE: string = "sinch-voice-call-state";
const SINCH_CALL_STATE_TTL_SECONDS: number = 900;

export interface SinchVoiceCallState {
  callLogId: string;
  projectId?: string | undefined;
  applicationKey?: string | undefined;
  locale: string;
  spokenText: string;
  gatherNumDigits?: number | undefined;
  gatherTimeoutMs?: number | undefined;
  gatherResponseUrl?: string | undefined;
  noInputMessage?: string | undefined;
}

const inMemorySinchState: Map<string, SinchVoiceCallState> = new Map();

export async function storeSinchVoiceCallState(
  state: SinchVoiceCallState,
): Promise<void> {
  inMemorySinchState.set(state.callLogId, state);

  try {
    await GlobalCache.setString(
      SINCH_CALL_STATE_NAMESPACE,
      state.callLogId,
      JSON.stringify(state),
      { expiresInSeconds: SINCH_CALL_STATE_TTL_SECONDS },
    );
  } catch {
    // Fallback to in-memory map in test environments without Valkey.
  }
}

export async function loadSinchVoiceCallState(
  callLogId: string,
): Promise<SinchVoiceCallState | null> {
  try {
    const raw: string | null = await GlobalCache.getString(
      SINCH_CALL_STATE_NAMESPACE,
      callLogId,
    );

    if (raw) {
      return JSON.parse(raw) as SinchVoiceCallState;
    }
  } catch {
    // Fallback to in-memory map.
  }

  return inMemorySinchState.get(callLogId) || null;
}

export function clearSinchInMemoryCallState(): void {
  inMemorySinchState.clear();
}

export function buildSinchSvamlRunMenu(state: SinchVoiceCallState): JSONObject {
  if (!state.gatherNumDigits || state.gatherNumDigits <= 0) {
    return {
      instructions: [
        {
          name: "say",
          text: state.spokenText,
          locale: state.locale,
        },
      ],
      action: {
        name: "hangup",
      },
    };
  }

  return {
    action: {
      name: "runMenu",
      locale: state.locale,
      mainMenu: "main",
      enableVoice: false,
      barge: true,
      menus: [
        {
          id: "main",
          mainPrompt: `#tts[${state.spokenText}]`,
          repeatPrompt: `#tts[${state.spokenText}]`,
          repeats: CALL_PROMPT_REPEATS,
          maxDigits: state.gatherNumDigits,
          timeoutMills: state.gatherTimeoutMs || 10_000,
          options: [
            { dtmf: 1, action: "return(1)" },
            { dtmf: 2, action: "return(2)" },
          ],
        },
      ],
    },
  };
}

export class SinchCallProvider implements IOutboundCallProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.Sinch;

  public async makeCall(
    input: CallProviderSendInput,
  ): Promise<CallProviderSendResult> {
    const cfg: ParsedSinchConfig = readSinchConfig(input.config);

    if (!cfg.applicationKey || !cfg.applicationSecret) {
      throw new BadDataException(
        "Sinch: Application Key and Application Secret are required for voice calls.",
      ).asUserError();
    }

    if (!cfg.fromNumber) {
      throw new BadDataException(
        "Sinch: From Phone Number (CLI) is required for voice calls.",
      ).asUserError();
    }

    const locale: string = input.inLanguage?.language || "en-US";
    const spokenParts: Array<string> = [];
    let gatherNumDigits: number | undefined = undefined;
    let gatherTimeoutMs: number | undefined = undefined;
    let gatherResponseUrl: string | undefined = undefined;
    let noInputMessage: string | undefined = undefined;

    for (const item of input.callRequest.data) {
      if ((item as Say).sayMessage) {
        spokenParts.push((item as Say).sayMessage);
      } else if ((item as GatherInput) && (item as GatherInput).numDigits > 0) {
        const g: GatherInput = item as GatherInput;
        if (g.introMessage) {
          spokenParts.push(g.introMessage);
        }
        gatherNumDigits = g.numDigits;
        gatherTimeoutMs =
          (g.timeoutInSeconds || CALL_DEFAULT_PROMPT_TIMEOUT_IN_SECONDS) * 1000;
        gatherResponseUrl = g.responseUrl
          ? g.responseUrl.toString()
          : undefined;
        noInputMessage = g.noInputMessage;
      }
    }

    const spokenText: string =
      input.inLanguage?.message ||
      (spokenParts.length > 0 ? spokenParts.join(" ") : input.spokenMessage);

    const callLogId: string = (
      input.callLogId || ObjectID.generate()
    ).toString();
    const state: SinchVoiceCallState = {
      callLogId,
      projectId: input.projectId?.toString(),
      applicationKey: cfg.applicationKey,
      locale,
      spokenText,
      gatherNumDigits,
      gatherTimeoutMs,
      gatherResponseUrl,
      noInputMessage,
    };

    await storeSinchVoiceCallState(state);

    const customPayload: string = JSON.stringify({ callLogId });

    const hasDtmf: boolean = Boolean(gatherNumDigits && gatherNumDigits > 0);
    const bodyObj: JSONObject = hasDtmf
      ? {
          method: "customCallout",
          customCallout: {
            cli: cfg.fromNumber,
            destination: {
              type: "number",
              endpoint: input.callRequest.to.toString(),
            },
            custom: customPayload,
            ace: JSON.stringify(buildSinchSvamlRunMenu(state)),
            pie: "true",
          },
        }
      : {
          method: "ttsCallout",
          ttsCallout: {
            cli: cfg.fromNumber,
            destination: {
              type: "number",
              endpoint: input.callRequest.to.toString(),
            },
            locale,
            text: spokenText,
            custom: customPayload,
            enableAce: false,
            enableDice: true,
            enablePie: false,
          },
        };

    const bodyStr: string = JSON.stringify(bodyObj);
    const contentType: string = "application/json; charset=UTF-8";
    const signed: {
      headers: Record<string, string>;
      signature: string;
      timestamp: string;
    } = signSinchVoiceRequest({
      method: "POST",
      path: SINCH_CALLOUT_PATH,
      body: bodyStr,
      contentType,
      applicationKey: cfg.applicationKey,
      applicationSecret: cfg.applicationSecret,
    });

    const url: string = `${getSinchVoiceBaseUrl(cfg.region)}${SINCH_CALLOUT_PATH}`;

    const response: ProviderHttpResponse = await ProviderHttpClient.request({
      providerName: "Sinch Voice",
      mode: "public",
      url,
      method: "POST",
      headers: {
        ...signed.headers,
        Accept: "application/json",
      },
      body: bodyStr,
      slotKey: ProviderHttpClient.buildSlotKey(
        "SinchVoice",
        input.config.configId || cfg.applicationKey,
      ),
      secretsToScrub: [cfg.applicationSecret, signed.signature],
    });

    if (response.status < 200 || response.status >= 300) {
      const scrubbed: string = ProviderHttpClient.scrub(response.bodyText, [
        cfg.applicationSecret,
        signed.signature,
      ]);
      const error: BadDataException = new BadDataException(
        `Sinch Voice returned HTTP ${response.status}${scrubbed ? ` (${scrubbed})` : ""}.`,
      ).asUserError();
      (error as unknown as { statusCode?: number | undefined }).statusCode =
        response.status;
      throw error;
    }

    const parsed: JSONObject = (JSON.parse(response.bodyText || "{}") ||
      {}) as JSONObject;
    const callId: string =
      typeof parsed["callId"] === "string" && parsed["callId"].trim()
        ? parsed["callId"].trim()
        : callLogId;

    let fromNumber: Phone | undefined = undefined;

    try {
      fromNumber = new Phone(cfg.fromNumber);
    } catch {
      fromNumber = undefined;
    }

    return {
      status: CallStatus.Success,
      statusMessage: `Accepted by Sinch Voice (${cfg.region.toUpperCase()}). Call ID: ${callId}`,
      providerCallId: callId,
      fromNumber,
      awaitsCallback: true,
    };
  }
}

export default new SinchCallProvider();
