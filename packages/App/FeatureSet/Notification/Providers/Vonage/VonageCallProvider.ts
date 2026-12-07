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
import ProviderHttpClient, {
  ProviderHttpResponse,
} from "../../Utils/ProviderHttpClient";
import {
  ParsedVonageConfig,
  readVonageConfig,
  stripLeadingPlus,
  verifyVonageWebhookJwt,
} from "./VonageAuth";

const VONAGE_REST_BASE: string = "https://rest.nexmo.com";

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

export default class VonageCallProvider implements ICallProvider {
  private readonly cfg: ParsedVonageConfig;

  public constructor(resolvedConfig: ResolvedCallAndSmsProviderConfig) {
    this.cfg = readVonageConfig(resolvedConfig);
  }

  public getResponseContentType(): "application/json" {
    return "application/json";
  }

  public getGreetingLanguage(greetingLanguage?: string | null): string {
    const clean: string = (greetingLanguage || "").trim();
    return clean || "en-US";
  }

  private getBasicAuthHeader(): string {
    if (!this.cfg.apiKey || !this.cfg.apiSecret) {
      throw new BadDataException(
        "Vonage: API Key and API Secret are required for phone number management.",
      ).asUserError();
    }

    return `Basic ${Buffer.from(`${this.cfg.apiKey}:${this.cfg.apiSecret}`, "utf8").toString("base64")}`;
  }

  private async numbersRequest(data: {
    method: "GET" | "POST";
    path: string;
    formBody?: Record<string, string> | undefined;
  }): Promise<JSONObject> {
    const authHeader: string = this.getBasicAuthHeader();
    const headers: Record<string, string> = {
      Authorization: authHeader,
      Accept: "application/json",
    };

    let bodyStr: string | undefined = undefined;

    if (data.formBody) {
      headers["Content-Type"] = "application/x-www-form-urlencoded";
      bodyStr = new globalThis.URLSearchParams(data.formBody).toString();
    }

    const res: ProviderHttpResponse = await ProviderHttpClient.request({
      providerName: "Vonage Numbers",
      mode: "public",
      url: `${VONAGE_REST_BASE}${data.path}`,
      method: data.method,
      headers,
      body: bodyStr,
      secretsToScrub: [this.cfg.apiSecret, authHeader],
    });

    if (res.status < 200 || res.status >= 300) {
      const scrubbed: string = ProviderHttpClient.scrub(res.bodyText, [
        this.cfg.apiSecret,
      ]);
      throw new BadDataException(
        `Vonage Numbers API returned HTTP ${res.status} (${scrubbed}).`,
      ).asUserError();
    }

    try {
      return (JSON.parse(res.bodyText || "{}") || {}) as JSONObject;
    } catch {
      return {};
    }
  }

  public async searchAvailableNumbers(
    options: SearchNumberOptions,
  ): Promise<AvailablePhoneNumber[]> {
    const params: globalThis.URLSearchParams = new globalThis.URLSearchParams({
      country: options.countryCode,
      features: "VOICE",
      size: String(options.limit || 10),
    });

    if (options.contains || options.areaCode) {
      params.set("pattern", options.contains || options.areaCode || "");
      params.set("search_pattern", options.areaCode ? "0" : "1");
    }

    const res: JSONObject = await this.numbersRequest({
      method: "GET",
      path: `/number/search?${params.toString()}`,
    });

    const list: Array<JSONObject> = Array.isArray(res["numbers"])
      ? (res["numbers"] as Array<JSONObject>)
      : [];

    return list.map((n: JSONObject): AvailablePhoneNumber => {
      const num: string = ensureLeadingPlus(String(n["msisdn"] || ""));
      return {
        phoneNumber: num,
        friendlyName: num,
        country: String(n["country"] || options.countryCode),
      };
    });
  }

  public async listOwnedNumbers(): Promise<OwnedPhoneNumber[]> {
    const res: JSONObject = await this.numbersRequest({
      method: "GET",
      path: "/account/numbers?size=100",
    });

    const list: Array<JSONObject> = Array.isArray(res["numbers"])
      ? (res["numbers"] as Array<JSONObject>)
      : [];

    return list.map((n: JSONObject): OwnedPhoneNumber => {
      const msisdn: string = String(n["msisdn"] || "");
      const country: string = String(n["country"] || "US");
      const phone: string = ensureLeadingPlus(msisdn);
      return {
        phoneNumberId: `${country}:${msisdn}`,
        phoneNumber: phone,
        friendlyName: phone,
        voiceUrl:
          typeof n["voiceCallbackValue"] === "string"
            ? n["voiceCallbackValue"]
            : undefined,
      };
    });
  }

  private splitPhoneNumberId(phoneNumberId: string): {
    country: string;
    msisdn: string;
  } {
    const parts: Array<string> = phoneNumberId.split(":");

    if (parts.length === 2 && parts[0] && parts[1]) {
      return { country: parts[0], msisdn: stripLeadingPlus(parts[1]) };
    }

    return { country: "US", msisdn: stripLeadingPlus(phoneNumberId) };
  }

  public async purchaseNumber(
    phoneNumber: string,
    webhookUrl: string,
  ): Promise<PurchasedPhoneNumber> {
    const msisdn: string = stripLeadingPlus(phoneNumber);
    const country: string = "US";

    await this.numbersRequest({
      method: "POST",
      path: "/number/buy",
      formBody: { country, msisdn },
    });

    const id: string = `${country}:${msisdn}`;

    if (webhookUrl) {
      await this.updateWebhookUrl(id, webhookUrl);
    }

    return {
      phoneNumberId: id,
      phoneNumber: ensureLeadingPlus(msisdn),
    };
  }

  public async assignExistingNumber(
    phoneNumberId: string,
    webhookUrl: string,
  ): Promise<PurchasedPhoneNumber> {
    const { msisdn } = this.splitPhoneNumberId(phoneNumberId);
    await this.updateWebhookUrl(phoneNumberId, webhookUrl);

    return {
      phoneNumberId,
      phoneNumber: ensureLeadingPlus(msisdn),
    };
  }

  public async releaseNumber(phoneNumberId: string): Promise<void> {
    const { country, msisdn } = this.splitPhoneNumberId(phoneNumberId);
    await this.numbersRequest({
      method: "POST",
      path: "/number/cancel",
      formBody: { country, msisdn },
    });
  }

  public async updateWebhookUrl(
    phoneNumberId: string,
    webhookUrl: string,
  ): Promise<void> {
    const { country, msisdn } = this.splitPhoneNumberId(phoneNumberId);
    const formBody: Record<string, string> = {
      country,
      msisdn,
      voiceCallbackType: this.cfg.applicationId ? "app" : "sip",
      voiceCallbackValue: this.cfg.applicationId || webhookUrl,
      voiceStatusCallback: webhookUrl,
    };

    await this.numbersRequest({
      method: "POST",
      path: "/number/update",
      formBody,
    });
  }

  public generateGreetingResponse(
    message: string,
    greetingLanguage?: string | null,
  ): string {
    return JSON.stringify([
      {
        action: "talk",
        text: message,
        language: this.getGreetingLanguage(greetingLanguage),
      },
    ]);
  }

  public generateDialResponse(options: DialOptions): string {
    return JSON.stringify([
      {
        action: "connect",
        from: stripLeadingPlus(options.fromPhoneNumber),
        timeout: options.timeoutSeconds,
        eventUrl: [options.statusCallbackUrl],
        eventMethod: "POST",
        endpoint: [
          {
            type: "phone",
            number: stripLeadingPlus(options.toPhoneNumber),
          },
        ],
      },
    ]);
  }

  public generateHangupResponse(
    message?: string,
    greetingLanguage?: string | null,
  ): string {
    if (!message) {
      return JSON.stringify([]);
    }

    return JSON.stringify([
      {
        action: "talk",
        text: message,
        language: this.getGreetingLanguage(greetingLanguage),
      },
    ]);
  }

  public generateEscalationResponse(
    message: string,
    nextDialOptions: DialOptions,
    greetingLanguage?: string | null,
  ): string {
    return JSON.stringify([
      {
        action: "talk",
        text: message,
        language: this.getGreetingLanguage(greetingLanguage),
      },
      {
        action: "connect",
        from: stripLeadingPlus(nextDialOptions.fromPhoneNumber),
        timeout: nextDialOptions.timeoutSeconds,
        eventUrl: [nextDialOptions.statusCallbackUrl],
        eventMethod: "POST",
        endpoint: [
          {
            type: "phone",
            number: stripLeadingPlus(nextDialOptions.toPhoneNumber),
          },
        ],
      },
    ]);
  }

  public parseIncomingCallWebhook(request: WebhookRequest): IncomingCallData {
    const body: JSONObject = request.body || {};
    return {
      callId: String(body["uuid"] || body["conversation_uuid"] || ""),
      callerPhoneNumber: ensureLeadingPlus(String(body["from"] || "")),
      calledPhoneNumber: ensureLeadingPlus(String(body["to"] || "")),
    };
  }

  public parseDialStatusWebhook(request: WebhookRequest): DialStatusData {
    const body: JSONObject = request.body || {};
    const callId: string = String(
      body["uuid"] || body["conversation_uuid"] || "",
    );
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
      case "timeout":
      case "unanswered":
        dialStatus = "no-answer";
        break;
      case "cancelled":
      case "canceled":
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
      callerHungUp: rawStatus === "cancelled" || rawStatus === "canceled",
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
    if (!this.cfg.signatureSecret) {
      return false;
    }

    const authHeader: string =
      signature || headerOf(request, "authorization") || "";
    const rawBody: string | undefined =
      typeof (request as unknown as { rawBody?: string }).rawBody === "string"
        ? (request as unknown as { rawBody: string }).rawBody
        : undefined;

    return verifyVonageWebhookJwt({
      authorizationHeader: authHeader,
      signatureSecret: this.cfg.signatureSecret,
      rawBody,
    });
  }
}
