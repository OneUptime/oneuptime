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
  escapePlivoXml,
  ParsedPlivoConfig,
  plivoApiRequest,
  readPlivoConfig,
} from "./PlivoClient";
import { verifyPlivoV3Signature } from "./PlivoWebhookSignature";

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

function ensureLeadingPlus(phone: string): string {
  const trimmed: string = (phone || "").trim();

  if (!trimmed) {
    return "";
  }

  return trimmed.startsWith("+") ? trimmed : `+${trimmed}`;
}

function stripLeadingPlus(phone: string): string {
  const trimmed: string = (phone || "").trim();
  return trimmed.startsWith("+") ? trimmed.slice(1) : trimmed;
}

export default class PlivoCallProvider implements ICallProvider {
  private readonly cfg: ParsedPlivoConfig;

  public constructor(resolvedConfig: ResolvedCallAndSmsProviderConfig) {
    this.cfg = readPlivoConfig(resolvedConfig);

    if (!this.cfg.authId || !this.cfg.authToken) {
      throw new BadDataException(
        "Plivo: Auth ID and Auth Token are required.",
      ).asUserError();
    }
  }

  public getResponseContentType(): "text/xml" {
    return "text/xml";
  }

  public getGreetingLanguage(greetingLanguage?: string | null): string {
    const clean: string = (greetingLanguage || "").trim();
    return clean || "en-US";
  }

  public async searchAvailableNumbers(
    options: SearchNumberOptions,
  ): Promise<AvailablePhoneNumber[]> {
    const params: globalThis.URLSearchParams = new globalThis.URLSearchParams({
      country_iso: options.countryCode,
      services: "voice",
      limit: String(options.limit || 10),
    });

    if (options.areaCode || options.contains) {
      params.set("pattern", options.areaCode || options.contains || "");
    }

    const res: JSONObject = await plivoApiRequest({
      authId: this.cfg.authId,
      authToken: this.cfg.authToken,
      method: "GET",
      path: `/PhoneNumber/?${params.toString()}`,
    });

    const list: Array<JSONObject> = Array.isArray(res["objects"])
      ? (res["objects"] as Array<JSONObject>)
      : [];

    return list.map((item: JSONObject): AvailablePhoneNumber => {
      const phone: string = ensureLeadingPlus(String(item["number"] || ""));
      const out: AvailablePhoneNumber = {
        phoneNumber: phone,
        friendlyName: phone,
        country: options.countryCode,
      };

      if (typeof item["region"] === "string" && item["region"]) {
        out.region = item["region"];
      }

      if (typeof item["city"] === "string" && item["city"]) {
        out.locality = item["city"];
      }

      return out;
    });
  }

  public async listOwnedNumbers(): Promise<OwnedPhoneNumber[]> {
    const res: JSONObject = await plivoApiRequest({
      authId: this.cfg.authId,
      authToken: this.cfg.authToken,
      method: "GET",
      path: "/Number/?limit=100",
    });

    const list: Array<JSONObject> = Array.isArray(res["objects"])
      ? (res["objects"] as Array<JSONObject>)
      : [];

    return list.map((item: JSONObject): OwnedPhoneNumber => {
      const num: string = String(item["number"] || "");
      const phone: string = ensureLeadingPlus(num);
      return {
        phoneNumberId: num,
        phoneNumber: phone,
        friendlyName:
          typeof item["alias"] === "string" && item["alias"]
            ? `${phone} (${item["alias"]})`
            : phone,
      };
    });
  }

  public async purchaseNumber(
    phoneNumber: string,
    webhookUrl: string,
  ): Promise<PurchasedPhoneNumber> {
    const digits: string = stripLeadingPlus(phoneNumber);
    const body: JSONObject = this.cfg.appId ? { app_id: this.cfg.appId } : {};

    await plivoApiRequest({
      authId: this.cfg.authId,
      authToken: this.cfg.authToken,
      method: "POST",
      path: `/PhoneNumber/${encodeURIComponent(digits)}/`,
      body,
    });

    if (webhookUrl) {
      await this.updateWebhookUrl(digits, webhookUrl);
    }

    return {
      phoneNumberId: digits,
      phoneNumber: ensureLeadingPlus(digits),
    };
  }

  public async assignExistingNumber(
    phoneNumberId: string,
    webhookUrl: string,
  ): Promise<PurchasedPhoneNumber> {
    const digits: string = stripLeadingPlus(phoneNumberId);

    if (this.cfg.appId) {
      await plivoApiRequest({
        authId: this.cfg.authId,
        authToken: this.cfg.authToken,
        method: "POST",
        path: `/Number/${encodeURIComponent(digits)}/`,
        body: { app_id: this.cfg.appId },
      });
    }

    await this.updateWebhookUrl(digits, webhookUrl);

    return {
      phoneNumberId: digits,
      phoneNumber: ensureLeadingPlus(digits),
    };
  }

  public async releaseNumber(phoneNumberId: string): Promise<void> {
    const digits: string = stripLeadingPlus(phoneNumberId);
    await plivoApiRequest({
      authId: this.cfg.authId,
      authToken: this.cfg.authToken,
      method: "DELETE",
      path: `/Number/${encodeURIComponent(digits)}/`,
    });
  }

  public async updateWebhookUrl(
    phoneNumberId: string,
    webhookUrl: string,
  ): Promise<void> {
    if (this.cfg.appId) {
      await plivoApiRequest({
        authId: this.cfg.authId,
        authToken: this.cfg.authToken,
        method: "POST",
        path: `/Application/${encodeURIComponent(this.cfg.appId)}/`,
        body: {
          answer_url: webhookUrl,
          answer_method: "POST",
        },
      });
      return;
    }

    const digits: string = stripLeadingPlus(phoneNumberId);
    await plivoApiRequest({
      authId: this.cfg.authId,
      authToken: this.cfg.authToken,
      method: "POST",
      path: `/Number/${encodeURIComponent(digits)}/`,
      body: {
        alias: "OneUptime Incoming Call",
      },
    });
  }

  private renderSpeak(
    message: string,
    greetingLanguage?: string | null,
  ): string {
    const lang: string = this.getGreetingLanguage(greetingLanguage);
    const voiceAttr: string = this.cfg.callVoice
      ? ` voice="${escapePlivoXml(this.cfg.callVoice)}"`
      : "";
    return `<Speak${voiceAttr} language="${escapePlivoXml(lang)}">${escapePlivoXml(message)}</Speak>`;
  }

  public generateGreetingResponse(
    message: string,
    greetingLanguage?: string | null,
  ): string {
    return `<?xml version="1.0" encoding="UTF-8"?><Response>${this.renderSpeak(message, greetingLanguage)}</Response>`;
  }

  public generateDialResponse(options: DialOptions): string {
    return (
      '<?xml version="1.0" encoding="UTF-8"?><Response>' +
      `<Dial timeout="${options.timeoutSeconds}" callerId="${escapePlivoXml(options.fromPhoneNumber)}" action="${escapePlivoXml(options.statusCallbackUrl)}" method="POST">` +
      `<Number>${escapePlivoXml(options.toPhoneNumber)}</Number>` +
      "</Dial></Response>"
    );
  }

  public generateHangupResponse(
    message?: string,
    greetingLanguage?: string | null,
  ): string {
    const speakPart: string = message
      ? this.renderSpeak(message, greetingLanguage)
      : "";
    return `<?xml version="1.0" encoding="UTF-8"?><Response>${speakPart}<Hangup/></Response>`;
  }

  public generateEscalationResponse(
    message: string,
    nextDialOptions: DialOptions,
    greetingLanguage?: string | null,
  ): string {
    return (
      '<?xml version="1.0" encoding="UTF-8"?><Response>' +
      this.renderSpeak(message, greetingLanguage) +
      `<Dial timeout="${nextDialOptions.timeoutSeconds}" callerId="${escapePlivoXml(nextDialOptions.fromPhoneNumber)}" action="${escapePlivoXml(nextDialOptions.statusCallbackUrl)}" method="POST">` +
      `<Number>${escapePlivoXml(nextDialOptions.toPhoneNumber)}</Number>` +
      "</Dial></Response>"
    );
  }

  public parseIncomingCallWebhook(request: WebhookRequest): IncomingCallData {
    const body: JSONObject = request.body || {};
    return {
      callId: String(body["CallUUID"] || body["ALegUUID"] || ""),
      callerPhoneNumber: ensureLeadingPlus(String(body["From"] || "")),
      calledPhoneNumber: ensureLeadingPlus(String(body["To"] || "")),
    };
  }

  public parseDialStatusWebhook(request: WebhookRequest): DialStatusData {
    const body: JSONObject = request.body || {};
    const callId: string = String(body["CallUUID"] || body["ALegUUID"] || "");
    const rawDialStatus: string = String(
      body["DialStatus"] || body["CallStatus"] || "",
    )
      .trim()
      .toLowerCase();
    const callStatus: string = String(body["CallStatus"] || "")
      .trim()
      .toLowerCase();

    let dialStatus: DialStatusData["dialStatus"] = "failed";

    switch (rawDialStatus) {
      case "completed":
      case "answered":
        dialStatus = "completed";
        break;
      case "busy":
        dialStatus = "busy";
        break;
      case "no-answer":
      case "timeout":
        dialStatus = "no-answer";
        break;
      case "cancel":
      case "canceled":
        dialStatus = "canceled";
        break;
      default:
        dialStatus = "failed";
        break;
    }

    const durationRaw: unknown = body["DialBLegDuration"] ?? body["Duration"];
    const durationNum: number =
      durationRaw !== undefined && durationRaw !== null
        ? Number(durationRaw)
        : NaN;

    const result: DialStatusData = {
      callId,
      dialStatus,
      callerHungUp: callStatus === "completed" && dialStatus !== "completed",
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
    const sigHeader: string =
      signature || headerOf(request, "x-plivo-signature-v3") || "";
    const nonce: string | undefined = headerOf(
      request,
      "x-plivo-signature-v3-nonce",
    );
    const host: string = headerOf(request, "host") || "";
    const proto: string =
      headerOf(request, "x-forwarded-proto") || request.protocol || "https";
    const fullUrl: string = host
      ? `${proto}://${host}${request.originalUrl || request.url}`
      : request.originalUrl || request.url;

    return verifyPlivoV3Signature({
      method: "POST",
      url: fullUrl,
      nonce,
      signatureHeader: sigHeader,
      authToken: this.cfg.authToken,
      params: request.body,
    });
  }
}
