import crypto from "crypto";
import CallStatus from "Common/Types/Call/CallStatus";
import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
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
import { buildProviderStatusCallbackUrl } from "../../Utils/ProviderCallbackUrl";
import ProviderHttpClient, {
  ProviderHttpError,
  ProviderHttpResponse,
} from "../../Utils/ProviderHttpClient";

/*
 * NATIVE CALL PROVIDER FOR ONEUPTIME'S STANDALONE OFFLINE SIP VOICE GATEWAY.
 *
 * Sends HMAC-SHA256 authenticated call requests to an on-premises or sidecar
 * SipVoiceGateway container (packages/SipVoiceGateway) via ProviderHttpClient
 * in "private" mode (DNS-pinned, private/RFC1918 targets allowed, custom CA
 * supported, secrets scrubbed from all error paths).
 */

const DEFAULT_TIMEOUT_MS: number = 30_000;
const TRAILING_SLASHES_PATTERN: RegExp = /\/+$/;

export function signSipVoiceGatewayPayload(
  rawBody: string,
  secret: string,
): string {
  return (
    "sha256=" +
    crypto.createHmac("sha256", secret).update(rawBody, "utf8").digest("hex")
  );
}

export function verifySipVoiceGatewaySignature(
  rawBody: string,
  signatureHeader: string | undefined,
  secret: string,
): boolean {
  const received: string = (signatureHeader || "").trim();

  if (!received.startsWith("sha256=") || !secret) {
    return false;
  }

  const expected: string = signSipVoiceGatewayPayload(rawBody, secret);
  const a: Buffer = Buffer.from(received, "utf8");
  const b: Buffer = Buffer.from(expected, "utf8");
  return a.length === b.length && crypto.timingSafeEqual(a, b);
}

function readConfigString(obj: JSONObject | undefined, key: string): string {
  if (!obj) {
    return "";
  }

  const val: unknown = obj[key];
  return typeof val === "string" ? val.trim() : "";
}

function readConfigNumber(
  obj: JSONObject | undefined,
  key: string,
): number | undefined {
  if (!obj) {
    return undefined;
  }

  const val: unknown = obj[key];
  if (typeof val === "number" && Number.isFinite(val) && val > 0) {
    return val;
  }

  if (typeof val === "string" && val.trim()) {
    const parsed: number = Number(val.trim());
    if (Number.isFinite(parsed) && parsed > 0) {
      return parsed;
    }
  }

  return undefined;
}

export interface ParsedSipGatewaySettings {
  gatewayUrl: string;
  gatewaySecret: string;
  fromNumber: string;
  voiceLanguage: string;
  timeoutMs: number;
  customCaPem: string;
  rejectUnauthorized: boolean;
  sipOverride?: Record<string, unknown> | undefined;
  secretsToScrub: Array<string>;
}

export function extractSipGatewaySettings(
  config: ResolvedCallAndSmsProviderConfig,
): ParsedSipGatewaySettings {
  const cfg: JSONObject | undefined = config.providerConfig;
  const secrets: JSONObject | undefined = config.providerSecrets;

  const rawUrl: string = readConfigString(cfg, "gatewayUrl");

  if (!rawUrl) {
    throw new BadDataException(
      "SIP Voice Gateway configuration is missing gatewayUrl.",
    );
  }

  const gatewayUrl: string = rawUrl.replace(TRAILING_SLASHES_PATTERN, "");
  const gatewaySecret: string =
    readConfigString(secrets, "gatewaySecret") ||
    readConfigString(secrets, "sharedSecret");
  const fromNumber: string =
    readConfigString(cfg, "fromNumber") || readConfigString(cfg, "callerId");
  const voiceLanguage: string =
    readConfigString(cfg, "voiceLanguage") ||
    readConfigString(cfg, "voice") ||
    config.callVoice ||
    "";
  const timeoutMs: number =
    readConfigNumber(cfg, "timeoutMs") || DEFAULT_TIMEOUT_MS;
  const customCaPem: string = readConfigString(cfg, "customCaPem");
  const rejectUnauthorized: boolean = cfg?.["rejectUnauthorized"] !== false;

  const sipPbxHost: string = readConfigString(cfg, "sipPbxHost");
  const sipPbxPort: number | undefined = readConfigNumber(cfg, "sipPbxPort");
  const sipTransport: string = readConfigString(cfg, "sipTransport");
  const sipUsername: string = readConfigString(cfg, "sipUsername");
  const sipPassword: string = readConfigString(secrets, "sipPassword");
  const sipDomain: string = readConfigString(cfg, "sipDomain");

  let sipOverride: Record<string, unknown> | undefined = undefined;

  if (sipPbxHost) {
    sipOverride = {
      pbxHost: sipPbxHost,
      ...(sipPbxPort ? { pbxPort: sipPbxPort } : {}),
      ...(sipTransport ? { transport: sipTransport } : {}),
      ...(sipDomain ? { domain: sipDomain } : {}),
      ...(sipUsername ? { username: sipUsername } : {}),
      ...(sipPassword ? { password: sipPassword } : {}),
      ...(fromNumber ? { fromNumber } : {}),
    };
  }

  const secretsToScrub: Array<string> = [gatewaySecret, sipPassword].filter(
    Boolean,
  );

  return {
    gatewayUrl,
    gatewaySecret,
    fromNumber,
    voiceLanguage,
    timeoutMs,
    customCaPem,
    rejectUnauthorized,
    sipOverride,
    secretsToScrub,
  };
}

function toPhoneOrUndefined(raw: string): Phone | undefined {
  if (!raw) {
    return undefined;
  }

  try {
    return new Phone(raw);
  } catch {
    return undefined;
  }
}

export class SipVoiceGatewayCallProvider implements IOutboundCallProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.SipVoiceGateway;

  public async makeCall(
    input: CallProviderSendInput,
  ): Promise<CallProviderSendResult> {
    const settings: ParsedSipGatewaySettings = extractSipGatewaySettings(
      input.config,
    );
    const localCallId: string = (
      input.callLogId || ObjectID.generate()
    ).toString();
    const statusCallbackUrl: string | undefined =
      buildProviderStatusCallbackUrl(
        input.statusCallbackUrl,
        "call",
        "sip-status-callback",
      );

    const actions: Record<string, string> = {};

    if (input.actions?.acknowledge) {
      actions["1"] = input.actions.acknowledge;
    }

    if (input.actions?.escalate) {
      actions["2"] = input.actions.escalate;
    }

    if (input.actions?.resolve) {
      actions["3"] = input.actions.resolve;
    }

    const language: string =
      input.inLanguage?.language || settings.voiceLanguage || "";

    const payload: Record<string, unknown> = {
      callId: localCallId,
      to: input.callRequest.to.toString(),
      ...(settings.fromNumber ? { from: settings.fromNumber } : {}),
      message: input.spokenMessage,
      ...(language ? { language } : {}),
      ...(Object.keys(actions).length > 0 ? { actions } : {}),
      ...(statusCallbackUrl ? { statusCallbackUrl } : {}),
      ...(settings.sipOverride ? { sip: settings.sipOverride } : {}),
    };

    const rawBody: string = JSON.stringify(payload);
    const headers: Record<string, string> = {
      "Content-Type": "application/json",
    };

    if (settings.gatewaySecret) {
      headers["X-OneUptime-Signature"] = signSipVoiceGatewayPayload(
        rawBody,
        settings.gatewaySecret,
      );
    }

    const response: ProviderHttpResponse = await ProviderHttpClient.request({
      providerName: "SIP Voice Gateway",
      mode: "private",
      url: `${settings.gatewayUrl}/call`,
      method: "POST",
      headers,
      body: rawBody,
      timeoutMs: settings.timeoutMs,
      slotKey: `sip-voice-gateway:${input.config.configId || settings.gatewayUrl}`,
      secretsToScrub: settings.secretsToScrub,
      tls:
        settings.customCaPem || !settings.rejectUnauthorized
          ? {
              ca: settings.customCaPem || undefined,
              rejectUnauthorized: settings.rejectUnauthorized,
            }
          : undefined,
    });

    if (response.status < 200 || response.status >= 300) {
      const scrubbedBody: string = ProviderHttpClient.scrub(
        response.bodyText,
        settings.secretsToScrub,
      );
      throw new ProviderHttpError(
        `SIP Voice Gateway returned HTTP ${response.status}${scrubbedBody ? `: ${scrubbedBody}` : "."}`,
        {
          statusCode: response.status,
          responseBody: scrubbedBody,
          isRetryable: false,
        },
      );
    }

    let parsed: Record<string, unknown> = {};

    if (response.bodyText.trim()) {
      try {
        parsed = (JSON.parse(response.bodyText) || {}) as Record<
          string,
          unknown
        >;
      } catch {
        parsed = {};
      }
    }

    const providerCallId: string =
      typeof parsed["callId"] === "string" && parsed["callId"].trim()
        ? parsed["callId"].trim()
        : localCallId;

    const syncOutcome: string =
      typeof parsed["outcome"] === "string"
        ? parsed["outcome"].trim().toLowerCase()
        : "";

    const fromPhone: Phone | undefined = toPhoneOrUndefined(
      settings.fromNumber,
    );

    if (syncOutcome === "answered") {
      return {
        status: CallStatus.Success,
        statusMessage:
          typeof parsed["statusMessage"] === "string"
            ? parsed["statusMessage"]
            : "Call answered via SIP Voice Gateway.",
        providerCallId,
        fromNumber: fromPhone,
        awaitsCallback: false,
      };
    }

    if (syncOutcome === "busy") {
      return {
        status: CallStatus.Busy,
        statusMessage:
          typeof parsed["statusMessage"] === "string"
            ? parsed["statusMessage"]
            : "SIP callee busy.",
        providerCallId,
        fromNumber: fromPhone,
        awaitsCallback: false,
      };
    }

    if (syncOutcome === "no-answer") {
      return {
        status: CallStatus.MissedCall,
        statusMessage:
          typeof parsed["statusMessage"] === "string"
            ? parsed["statusMessage"]
            : "SIP call was not answered.",
        providerCallId,
        fromNumber: fromPhone,
        awaitsCallback: false,
      };
    }

    if (syncOutcome === "failed") {
      return {
        status: CallStatus.Error,
        statusMessage:
          typeof parsed["statusMessage"] === "string"
            ? parsed["statusMessage"]
            : "SIP call failed.",
        providerCallId,
        fromNumber: fromPhone,
        awaitsCallback: false,
      };
    }

    const awaitsCallback: boolean = Boolean(statusCallbackUrl);

    return {
      status: awaitsCallback ? CallStatus.Calling : CallStatus.Success,
      statusMessage: awaitsCallback
        ? "Call dispatched to SIP Voice Gateway; awaiting call outcome callback."
        : "Call dispatched to SIP Voice Gateway.",
      providerCallId,
      fromNumber: fromPhone,
      awaitsCallback,
    };
  }
}

export default new SipVoiceGatewayCallProvider();
