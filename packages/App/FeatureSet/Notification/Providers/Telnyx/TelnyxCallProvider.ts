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
  escapeXml,
  ParsedTelnyxConfig,
  readTelnyxConfig,
  telnyxApiRequest,
} from "./TelnyxClient";
import { verifyTelnyxWebhookSignature } from "./TelnyxWebhookSignature";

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

export default class TelnyxCallProvider implements ICallProvider {
  private readonly cfg: ParsedTelnyxConfig;

  public constructor(resolvedConfig: ResolvedCallAndSmsProviderConfig) {
    this.cfg = readTelnyxConfig(resolvedConfig);

    if (!this.cfg.apiKey) {
      throw new BadDataException("Telnyx: API Key is required.").asUserError();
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
    const params: Array<string> = [
      `filter[country_code]=${encodeURIComponent(options.countryCode)}`,
      "filter[features][]=voice",
      `filter[limit]=${encodeURIComponent(String(options.limit || 10))}`,
    ];

    if (options.areaCode) {
      params.push(
        `filter[national_destination_code]=${encodeURIComponent(options.areaCode)}`,
      );
    }

    if (options.contains) {
      params.push(
        `filter[phone_number][contains]=${encodeURIComponent(options.contains)}`,
      );
    }

    const res: JSONObject = await telnyxApiRequest({
      apiKey: this.cfg.apiKey,
      method: "GET",
      path: `/available_phone_numbers?${params.join("&")}`,
    });

    const list: Array<JSONObject> = Array.isArray(res["data"])
      ? (res["data"] as Array<JSONObject>)
      : [];

    return list.map((item: JSONObject): AvailablePhoneNumber => {
      const phone: string = String(item["phone_number"] || "");
      const regions: Array<JSONObject> = Array.isArray(
        item["region_information"],
      )
        ? (item["region_information"] as Array<JSONObject>)
        : [];
      const regionEntry: JSONObject | undefined = regions.find(
        (r: JSONObject): boolean => {
          return (
            r["region_type"] === "state" || r["region_type"] === "location"
          );
        },
      );

      const out: AvailablePhoneNumber = {
        phoneNumber: phone,
        friendlyName: phone,
        country: options.countryCode,
      };

      if (regionEntry && typeof regionEntry["region_name"] === "string") {
        out.region = regionEntry["region_name"];
      }

      return out;
    });
  }

  public async listOwnedNumbers(): Promise<OwnedPhoneNumber[]> {
    const res: JSONObject = await telnyxApiRequest({
      apiKey: this.cfg.apiKey,
      method: "GET",
      path: "/phone_numbers?page[size]=100",
    });

    const list: Array<JSONObject> = Array.isArray(res["data"])
      ? (res["data"] as Array<JSONObject>)
      : [];

    return list.map((item: JSONObject): OwnedPhoneNumber => {
      const phone: string = String(item["phone_number"] || "");
      return {
        phoneNumberId: String(item["id"] || ""),
        phoneNumber: phone,
        friendlyName:
          typeof item["connection_name"] === "string" && item["connection_name"]
            ? `${phone} (${item["connection_name"]})`
            : phone,
      };
    });
  }

  public async purchaseNumber(
    phoneNumber: string,
    webhookUrl: string,
  ): Promise<PurchasedPhoneNumber> {
    const appId: string = this.cfg.texmlApplicationId || this.cfg.connectionId;

    const orderBody: JSONObject = {
      phone_numbers: [{ phone_number: phoneNumber }],
    };

    if (appId) {
      orderBody["connection_id"] = appId;
    }

    const res: JSONObject = await telnyxApiRequest({
      apiKey: this.cfg.apiKey,
      method: "POST",
      path: "/number_orders",
      body: orderBody,
    });

    const dataObj: JSONObject = (res["data"] || {}) as JSONObject;
    const orderedNumbers: Array<JSONObject> = Array.isArray(
      dataObj["phone_numbers"],
    )
      ? (dataObj["phone_numbers"] as Array<JSONObject>)
      : [];
    const firstId: string =
      orderedNumbers[0] && typeof orderedNumbers[0]["id"] === "string"
        ? orderedNumbers[0]["id"]
        : String(dataObj["id"] || phoneNumber);

    if (appId && webhookUrl) {
      await this.updateWebhookUrl(firstId, webhookUrl);
    }

    return {
      phoneNumberId: firstId,
      phoneNumber,
    };
  }

  public async assignExistingNumber(
    phoneNumberId: string,
    webhookUrl: string,
  ): Promise<PurchasedPhoneNumber> {
    const appId: string = this.cfg.texmlApplicationId || this.cfg.connectionId;

    if (appId) {
      await telnyxApiRequest({
        apiKey: this.cfg.apiKey,
        method: "PUT",
        path: `/phone_numbers/${encodeURIComponent(phoneNumberId)}`,
        body: { connection_id: appId },
      });
    }

    await this.updateWebhookUrl(phoneNumberId, webhookUrl);

    const info: JSONObject = await telnyxApiRequest({
      apiKey: this.cfg.apiKey,
      method: "GET",
      path: `/phone_numbers/${encodeURIComponent(phoneNumberId)}`,
    });
    const dataObj: JSONObject = (info["data"] || {}) as JSONObject;

    return {
      phoneNumberId,
      phoneNumber: String(dataObj["phone_number"] || ""),
    };
  }

  public async releaseNumber(phoneNumberId: string): Promise<void> {
    await telnyxApiRequest({
      apiKey: this.cfg.apiKey,
      method: "DELETE",
      path: `/phone_numbers/${encodeURIComponent(phoneNumberId)}`,
    });
  }

  public async updateWebhookUrl(
    phoneNumberId: string,
    webhookUrl: string,
  ): Promise<void> {
    const appId: string = this.cfg.texmlApplicationId || this.cfg.connectionId;

    if (appId) {
      await telnyxApiRequest({
        apiKey: this.cfg.apiKey,
        method: "PUT",
        path: `/texml_applications/${encodeURIComponent(appId)}`,
        body: {
          voice_url: webhookUrl,
          voice_method: "POST",
        },
      });
      return;
    }

    await telnyxApiRequest({
      apiKey: this.cfg.apiKey,
      method: "PUT",
      path: `/phone_numbers/${encodeURIComponent(phoneNumberId)}`,
      body: {
        voice_url: webhookUrl,
      },
    });
  }

  private renderSay(message: string, greetingLanguage?: string | null): string {
    const lang: string = this.getGreetingLanguage(greetingLanguage);
    const voiceAttr: string = this.cfg.callVoice
      ? ` voice="${escapeXml(this.cfg.callVoice)}"`
      : "";
    return `<Say${voiceAttr} language="${escapeXml(lang)}">${escapeXml(message)}</Say>`;
  }

  public generateGreetingResponse(
    message: string,
    greetingLanguage?: string | null,
  ): string {
    return `<?xml version="1.0" encoding="UTF-8"?><Response>${this.renderSay(message, greetingLanguage)}</Response>`;
  }

  public generateDialResponse(options: DialOptions): string {
    return (
      '<?xml version="1.0" encoding="UTF-8"?><Response>' +
      `<Dial timeout="${options.timeoutSeconds}" callerId="${escapeXml(options.fromPhoneNumber)}" action="${escapeXml(options.statusCallbackUrl)}" method="POST">` +
      `<Number>${escapeXml(options.toPhoneNumber)}</Number>` +
      "</Dial></Response>"
    );
  }

  public generateHangupResponse(
    message?: string,
    greetingLanguage?: string | null,
  ): string {
    const sayPart: string = message
      ? this.renderSay(message, greetingLanguage)
      : "";
    return `<?xml version="1.0" encoding="UTF-8"?><Response>${sayPart}<Hangup/></Response>`;
  }

  public generateEscalationResponse(
    message: string,
    nextDialOptions: DialOptions,
    greetingLanguage?: string | null,
  ): string {
    return (
      '<?xml version="1.0" encoding="UTF-8"?><Response>' +
      this.renderSay(message, greetingLanguage) +
      `<Dial timeout="${nextDialOptions.timeoutSeconds}" callerId="${escapeXml(nextDialOptions.fromPhoneNumber)}" action="${escapeXml(nextDialOptions.statusCallbackUrl)}" method="POST">` +
      `<Number>${escapeXml(nextDialOptions.toPhoneNumber)}</Number>` +
      "</Dial></Response>"
    );
  }

  public parseIncomingCallWebhook(request: WebhookRequest): IncomingCallData {
    const body: JSONObject = request.body || {};
    const dataPayload: JSONObject | undefined =
      body["data"] &&
      typeof body["data"] === "object" &&
      (body["data"] as JSONObject)["payload"] &&
      typeof (body["data"] as JSONObject)["payload"] === "object"
        ? ((body["data"] as JSONObject)["payload"] as JSONObject)
        : undefined;

    const callId: string = String(
      body["CallSid"] ||
        dataPayload?.["call_control_id"] ||
        dataPayload?.["call_leg_id"] ||
        "",
    );
    const callerPhoneNumber: string = String(
      body["From"] || dataPayload?.["from"] || "",
    );
    const calledPhoneNumber: string = String(
      body["To"] || dataPayload?.["to"] || "",
    );

    return {
      callId,
      callerPhoneNumber,
      calledPhoneNumber,
    };
  }

  public parseDialStatusWebhook(request: WebhookRequest): DialStatusData {
    const body: JSONObject = request.body || {};
    const callId: string = String(body["CallSid"] || "");
    const rawDialStatus: string = String(body["DialCallStatus"] || "")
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
        dialStatus = "no-answer";
        break;
      case "canceled":
        dialStatus = "canceled";
        break;
      default:
        dialStatus = "failed";
        break;
    }

    const durationRaw: unknown = body["DialCallDuration"];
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
    if (!this.cfg.publicKey) {
      // Fail closed when no Ed25519 public key is configured for webhook verification.
      return false;
    }

    const sigHeader: string =
      signature || headerOf(request, "telnyx-signature-ed25519") || "";
    const timestampHeader: string | undefined = headerOf(
      request,
      "telnyx-timestamp",
    );
    const rawBody: string =
      typeof (request as unknown as { rawBody?: string }).rawBody === "string"
        ? (request as unknown as { rawBody: string }).rawBody
        : JSON.stringify(request.body || {});

    return verifyTelnyxWebhookSignature({
      rawBody,
      signatureBase64: sigHeader,
      timestampHeader,
      publicKey: this.cfg.publicKey,
    });
  }
}
