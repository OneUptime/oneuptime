import {
  AvailablePhoneNumber,
  DialOptions,
  DialStatusData,
  ICallProvider,
  IncomingCallData,
  OwnedPhoneNumber,
  PurchasedPhoneNumber,
  SearchNumberOptions,
  WebhookRequest,
} from "Common/Types/Call/CallProvider";
import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import {
  extractSipGatewaySettings,
  ParsedSipGatewaySettings,
  verifySipVoiceGatewaySignature,
} from "./SipVoiceGatewayCallProvider";

/*
 * INCOMING CALL POLICY PROVIDER FOR ONEUPTIME'S STANDALONE OFFLINE SIP VOICE GATEWAY.
 *
 * Enables 100% air-gapped Incoming Call Policies over any on-premises SIP PBX
 * (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH,
 * Kamailio):
 *   - Returns JSON action arrays ({ action: "say" | "dial" | "hangup" }) executed
 *     directly by packages/SipVoiceGateway's SIP UAS + B2BUA RTP media bridge.
 *   - Verifies HMAC-SHA256 X-OneUptime-Signature headers with the shared secret.
 *   - Exposes local on-premises SIP DIDs/extensions configured in
 *     inboundPhoneNumbers (or callerId/fromNumber) via listOwnedNumbers() /
 *     assignExistingNumber() with zero cloud API calls.
 */

function headerOf(request: WebhookRequest, name: string): string | undefined {
  const fromGet: string | undefined = request.get?.(name);

  if (fromGet) {
    return fromGet;
  }

  const lower: string = name.toLowerCase();

  for (const [k, v] of Object.entries(request.headers || {})) {
    if (k.toLowerCase() === lower) {
      return Array.isArray(v) ? v[0] : v;
    }
  }

  return undefined;
}

function parseConfiguredInboundNumbers(
  config: ResolvedCallAndSmsProviderConfig,
  fallbackFrom: string,
): Array<string> {
  const rawList: unknown = config.providerConfig?.["inboundPhoneNumbers"];
  const rawStr: string = typeof rawList === "string" ? rawList : "";
  const parsed: Array<string> = rawStr
    .split(/[,\n]+/)
    .map((entry: string): string => {
      return entry.trim();
    })
    .filter(Boolean);

  if (parsed.length > 0) {
    return Array.from(new Set(parsed));
  }

  return fallbackFrom ? [fallbackFrom] : [];
}

export default class SipVoiceGatewayIncomingCallProvider
  implements ICallProvider
{
  private readonly resolvedConfig: ResolvedCallAndSmsProviderConfig;
  private readonly settings: ParsedSipGatewaySettings;

  public constructor(resolvedConfig: ResolvedCallAndSmsProviderConfig) {
    this.resolvedConfig = resolvedConfig;
    this.settings = extractSipGatewaySettings(resolvedConfig);
  }

  public getResponseContentType(): "application/json" {
    return "application/json";
  }

  public getGreetingLanguage(greetingLanguage?: string | null): string {
    const clean: string = (greetingLanguage || "").trim();
    return clean || this.settings.voiceLanguage || "en-US";
  }

  public async searchAvailableNumbers(
    _options: SearchNumberOptions,
  ): Promise<AvailablePhoneNumber[]> {
    throw new BadDataException(
      "SIP Voice Gateway uses on-premises DIDs provisioned on your SIP PBX (such as Wazo, Asterisk, FreePBX, Cisco CUCM, or Avaya). Add your local DIDs under Inbound SIP DIDs and choose Assign Existing Number instead.",
    ).asUserError();
  }

  public async listOwnedNumbers(): Promise<OwnedPhoneNumber[]> {
    const numbers: Array<string> = parseConfiguredInboundNumbers(
      this.resolvedConfig,
      this.settings.fromNumber,
    );

    return numbers.map((num: string): OwnedPhoneNumber => {
      return {
        phoneNumberId: `sip:${num}`,
        phoneNumber: num,
        friendlyName: `${num} (On-Prem SIP)`,
        voiceUrl: this.settings.gatewayUrl,
      };
    });
  }

  public async purchaseNumber(
    _phoneNumber: string,
    _webhookUrl: string,
  ): Promise<PurchasedPhoneNumber> {
    throw new BadDataException(
      "SIP Voice Gateway does not purchase cloud phone numbers. Provision the DID on your SIP PBX and assign it as an existing number.",
    ).asUserError();
  }

  public async assignExistingNumber(
    phoneNumberId: string,
    _webhookUrl: string,
  ): Promise<PurchasedPhoneNumber> {
    const normalized: string = phoneNumberId.startsWith("sip:")
      ? phoneNumberId.slice(4).trim()
      : phoneNumberId.trim();

    if (!normalized) {
      throw new BadDataException(
        "SIP Voice Gateway: phone number is required.",
      ).asUserError();
    }

    return {
      phoneNumberId: `sip:${normalized}`,
      phoneNumber: normalized,
    };
  }

  public async releaseNumber(_phoneNumberId: string): Promise<void> {
    // On-premises SIP DIDs remain managed by the customer's PBX.
  }

  public async updateWebhookUrl(
    _phoneNumberId: string,
    _webhookUrl: string,
  ): Promise<void> {
    // Inbound SIP routing target is configured via INCOMING_CALL_WEBHOOK_URL on the gateway container.
  }

  public generateGreetingResponse(
    message: string,
    greetingLanguage?: string | null,
  ): string {
    return JSON.stringify([
      {
        action: "say",
        text: message,
        language: this.getGreetingLanguage(greetingLanguage),
      },
    ]);
  }

  public generateDialResponse(options: DialOptions): string {
    return JSON.stringify([
      {
        action: "dial",
        to: options.toPhoneNumber,
        from: options.fromPhoneNumber,
        timeoutSeconds: options.timeoutSeconds,
        statusCallbackUrl: options.statusCallbackUrl,
      },
    ]);
  }

  public generateHangupResponse(
    message?: string,
    greetingLanguage?: string | null,
  ): string {
    if (!message) {
      return JSON.stringify([{ action: "hangup" }]);
    }

    return JSON.stringify([
      {
        action: "say",
        text: message,
        language: this.getGreetingLanguage(greetingLanguage),
      },
      { action: "hangup" },
    ]);
  }

  public generateEscalationResponse(
    message: string,
    nextDialOptions: DialOptions,
    greetingLanguage?: string | null,
  ): string {
    return JSON.stringify([
      {
        action: "say",
        text: message,
        language: this.getGreetingLanguage(greetingLanguage),
      },
      {
        action: "dial",
        to: nextDialOptions.toPhoneNumber,
        from: nextDialOptions.fromPhoneNumber,
        timeoutSeconds: nextDialOptions.timeoutSeconds,
        statusCallbackUrl: nextDialOptions.statusCallbackUrl,
      },
    ]);
  }

  public parseIncomingCallWebhook(request: WebhookRequest): IncomingCallData {
    const body: JSONObject = request.body || {};
    return {
      callId: String(body["callId"] || ""),
      callerPhoneNumber: String(body["from"] || "").trim(),
      calledPhoneNumber: String(body["to"] || "").trim(),
    };
  }

  public parseDialStatusWebhook(request: WebhookRequest): DialStatusData {
    const body: JSONObject = request.body || {};
    const callId: string = String(body["callId"] || "");
    const rawStatus: string = String(body["status"] || "")
      .trim()
      .toLowerCase();

    let dialStatus: DialStatusData["dialStatus"] = "failed";

    switch (rawStatus) {
      case "completed":
      case "answered":
        dialStatus = "completed";
        break;
      case "busy":
        dialStatus = "busy";
        break;
      case "no-answer":
      case "no_answer":
      case "timeout":
        dialStatus = "no-answer";
        break;
      case "canceled":
      case "cancelled":
        dialStatus = "canceled";
        break;
      default:
        dialStatus = "failed";
        break;
    }

    const durationRaw: unknown = body["duration"];
    const durationNum: number =
      durationRaw !== undefined && durationRaw !== null
        ? Number(durationRaw)
        : NaN;

    const result: DialStatusData = {
      callId,
      dialStatus,
      callerHungUp:
        body["callerHungUp"] === true ||
        rawStatus === "canceled" ||
        rawStatus === "cancelled",
    };

    if (Number.isFinite(durationNum)) {
      result.dialDurationSeconds = durationNum;
    }

    return result;
  }

  public validateWebhookSignature(
    request: WebhookRequest,
    signature: string,
  ): boolean {
    if (!this.settings.gatewaySecret) {
      return false;
    }

    const sigHeader: string =
      signature || headerOf(request, "x-oneuptime-signature") || "";
    const rawBody: string =
      typeof (request as unknown as { rawBody?: string }).rawBody === "string"
        ? (request as unknown as { rawBody: string }).rawBody
        : JSON.stringify(request.body || {});

    return verifySipVoiceGatewaySignature(
      rawBody,
      sigHeader,
      this.settings.gatewaySecret,
    );
  }
}
