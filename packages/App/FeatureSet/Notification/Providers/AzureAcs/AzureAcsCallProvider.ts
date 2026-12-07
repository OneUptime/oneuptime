import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import CallStatus from "Common/Types/Call/CallStatus";
import { GatherInput, Say } from "Common/Types/Call/CallRequest";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import { CALL_DEFAULT_PROMPT_TIMEOUT_IN_SECONDS } from "Common/Utils/Call/CallKeypad";
import { buildProviderStatusCallbackUrl } from "../../Utils/ProviderCallbackUrl";
import {
  CallProviderSendInput,
  CallProviderSendResult,
  IOutboundCallProvider,
} from "../IOutboundCallProvider";
import {
  azureAcsApiRequest,
  ParsedAzureAcsConfig,
  readAzureAcsConfig,
} from "./AzureAcsAuth";

const ACS_CALL_AUTOMATION_API_VERSION: string = "2024-04-15";
const ACS_CALL_STATE_NAMESPACE: string = "azure-acs-call-state";
const ACS_CALL_STATE_TTL_SECONDS: number = 900;

export interface AzureAcsCallSessionState {
  callLogId: string;
  endpoint: string;
  targetPhone: string;
  spokenText: string;
  voiceName: string;
  gatherNumDigits?: number | undefined;
  gatherTimeoutSeconds?: number | undefined;
  gatherResponseUrl?: string | undefined;
}

const inMemoryCallState: Map<string, AzureAcsCallSessionState> = new Map();

const LANGUAGE_TO_AZURE_NEURAL_VOICE: Readonly<Record<string, string>> = {
  en: "en-US-JennyNeural",
  de: "de-DE-KatjaNeural",
  fr: "fr-FR-DeniseNeural",
  es: "es-ES-ElviraNeural",
  pt: "pt-BR-FranciscaNeural",
  it: "it-IT-ElsaNeural",
  nl: "nl-NL-ColetteNeural",
  ja: "ja-JP-NanamiNeural",
  zh: "zh-CN-XiaoxiaoNeural",
  ko: "ko-KR-SunHiNeural",
  hi: "hi-IN-SwaraNeural",
  pl: "pl-PL-ZofiaNeural",
  ru: "ru-RU-SvetlanaNeural",
  sv: "sv-SE-SofieNeural",
  da: "da-DK-ChristelNeural",
  nb: "nb-NO-PernilleNeural",
  no: "nb-NO-PernilleNeural",
  tr: "tr-TR-EmelNeural",
  ar: "ar-SA-ZariyahNeural",
};

export function resolveAzureNeuralVoice(
  explicitVoice: string | undefined,
  languageCode: string | undefined,
): string {
  if (explicitVoice && explicitVoice.trim()) {
    return explicitVoice.trim();
  }

  const primaryLang: string = (languageCode || "")
    .trim()
    .toLowerCase()
    .split(/[-_]/)[0]!;

  return LANGUAGE_TO_AZURE_NEURAL_VOICE[primaryLang] || "en-US-JennyNeural";
}

export async function storeAzureAcsCallState(
  state: AzureAcsCallSessionState,
): Promise<void> {
  inMemoryCallState.set(state.callLogId, state);

  try {
    await GlobalCache.setString(
      ACS_CALL_STATE_NAMESPACE,
      state.callLogId,
      JSON.stringify(state),
      { expiresInSeconds: ACS_CALL_STATE_TTL_SECONDS },
    );
  } catch {
    // Fallback to in-memory map in test environments without Valkey.
  }
}

export async function loadAzureAcsCallState(
  callLogId: string,
): Promise<AzureAcsCallSessionState | null> {
  try {
    const raw: string | null = await GlobalCache.getString(
      ACS_CALL_STATE_NAMESPACE,
      callLogId,
    );

    if (raw) {
      return JSON.parse(raw) as AzureAcsCallSessionState;
    }
  } catch {
    // Ignore cache errors and fall back to in-memory state.
  }

  return inMemoryCallState.get(callLogId) || null;
}

export function clearAzureAcsInMemoryCallState(): void {
  inMemoryCallState.clear();
}

export function buildAzureAcsCallSessionState(
  input: CallProviderSendInput,
  cfg: ParsedAzureAcsConfig,
  callLogId: string,
): AzureAcsCallSessionState {
  const voiceName: string = resolveAzureNeuralVoice(
    cfg.callVoice,
    input.inLanguage?.language,
  );

  const spokenParts: Array<string> = [];
  let gatherNumDigits: number | undefined = undefined;
  let gatherTimeoutSeconds: number | undefined = undefined;
  let gatherResponseUrl: string | undefined = undefined;

  for (const item of input.callRequest.data) {
    if ((item as Say).sayMessage) {
      spokenParts.push((item as Say).sayMessage);
    } else if ((item as GatherInput) && (item as GatherInput).numDigits > 0) {
      const g: GatherInput = item as GatherInput;
      if (g.introMessage) {
        spokenParts.push(g.introMessage);
      }
      gatherNumDigits = g.numDigits;
      gatherTimeoutSeconds =
        g.timeoutInSeconds || CALL_DEFAULT_PROMPT_TIMEOUT_IN_SECONDS;
      gatherResponseUrl = g.responseUrl ? g.responseUrl.toString() : undefined;
    }
  }

  const spokenText: string =
    input.inLanguage?.message ||
    (spokenParts.length > 0 ? spokenParts.join(" ") : input.spokenMessage);

  return {
    callLogId,
    endpoint: cfg.endpoint,
    targetPhone: input.callRequest.to.toString(),
    spokenText,
    voiceName,
    gatherNumDigits,
    gatherTimeoutSeconds,
    gatherResponseUrl,
  };
}

export async function triggerAzureAcsConnectedAction(data: {
  state: AzureAcsCallSessionState;
  callConnectionId: string;
  accessKey: string;
}): Promise<void> {
  if (data.state.gatherNumDigits && data.state.gatherNumDigits > 0) {
    await azureAcsApiRequest({
      endpoint: data.state.endpoint,
      accessKey: data.accessKey,
      method: "POST",
      pathAndQuery: `/calling/callConnections/${encodeURIComponent(data.callConnectionId)}:recognize?api-version=${ACS_CALL_AUTOMATION_API_VERSION}`,
      body: {
        recognizeInputType: "dtmf",
        playPrompt: {
          kind: "text",
          text: {
            text: data.state.spokenText,
            voiceName: data.state.voiceName,
          },
        },
        interruptPrompt: true,
        recognizeOptions: {
          interruptPrompt: true,
          initialSilenceTimeoutInSeconds: data.state.gatherTimeoutSeconds || 10,
          targetParticipant: {
            kind: "phoneNumber",
            phoneNumber: { value: data.state.targetPhone },
          },
          dtmfOptions: {
            interToneTimeoutInSeconds: 5,
            maxTonesToCollect: data.state.gatherNumDigits,
          },
        },
      },
    });
    return;
  }

  await azureAcsApiRequest({
    endpoint: data.state.endpoint,
    accessKey: data.accessKey,
    method: "POST",
    pathAndQuery: `/calling/callConnections/${encodeURIComponent(data.callConnectionId)}:play?api-version=${ACS_CALL_AUTOMATION_API_VERSION}`,
    body: {
      playSources: [
        {
          kind: "text",
          text: {
            text: data.state.spokenText,
            voiceName: data.state.voiceName,
          },
        },
      ],
      playTo: [
        {
          kind: "phoneNumber",
          phoneNumber: { value: data.state.targetPhone },
        },
      ],
    },
  });
}

export async function terminateAzureAcsCall(data: {
  endpoint: string;
  callConnectionId: string;
  accessKey: string;
}): Promise<void> {
  await azureAcsApiRequest({
    endpoint: data.endpoint,
    accessKey: data.accessKey,
    method: "DELETE",
    pathAndQuery: `/calling/callConnections/${encodeURIComponent(data.callConnectionId)}:terminate?api-version=${ACS_CALL_AUTOMATION_API_VERSION}`,
  });
}

export class AzureAcsCallProvider implements IOutboundCallProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.AzureCommunicationServices;

  public async makeCall(
    input: CallProviderSendInput,
  ): Promise<CallProviderSendResult> {
    const cfg: ParsedAzureAcsConfig = readAzureAcsConfig(input.config);

    if (!cfg.fromNumber) {
      throw new BadDataException(
        "Azure Communication Services: From Phone Number is required for voice calls.",
      ).asUserError();
    }

    const callLogId: string = (
      input.callLogId || ObjectID.generate()
    ).toString();
    const callbackUri: string | undefined = buildProviderStatusCallbackUrl(
      input.statusCallbackUrl,
      "call",
      "azure-acs-events",
    );

    if (!callbackUri) {
      throw new BadDataException(
        "Azure Communication Services: Public Host URL is required for Call Automation event callbacks.",
      ).asUserError();
    }

    const sessionState: AzureAcsCallSessionState =
      buildAzureAcsCallSessionState(input, cfg, callLogId);
    await storeAzureAcsCallState(sessionState);

    const payload: JSONObject = {
      targets: [
        {
          kind: "phoneNumber",
          phoneNumber: { value: input.callRequest.to.toString() },
        },
      ],
      sourceCallerIdNumber: { value: cfg.fromNumber },
      callbackUri,
    };

    if (cfg.cognitiveServicesEndpoint) {
      payload["callIntelligenceOptions"] = {
        cognitiveServicesEndpoint: cfg.cognitiveServicesEndpoint,
      };
    }

    const res: JSONObject = await azureAcsApiRequest({
      endpoint: cfg.endpoint,
      accessKey: cfg.accessKey,
      method: "POST",
      pathAndQuery: `/calling/callConnections?api-version=${ACS_CALL_AUTOMATION_API_VERSION}`,
      body: payload,
      slotIdentifier: input.config.configId || cfg.endpoint,
    });

    const callConnectionId: string =
      typeof res["callConnectionId"] === "string" &&
      res["callConnectionId"].trim()
        ? res["callConnectionId"].trim()
        : callLogId;

    let fromNumber: Phone | undefined = undefined;

    try {
      fromNumber = new Phone(cfg.fromNumber);
    } catch {
      fromNumber = undefined;
    }

    return {
      status: CallStatus.Success,
      statusMessage: `Accepted by Azure Communication Services Call Automation. Connection ID: ${callConnectionId}`,
      providerCallId: callConnectionId,
      fromNumber,
      awaitsCallback: true,
    };
  }
}

export default new AzureAcsCallProvider();
