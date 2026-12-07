import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SmsStatus from "Common/Types/SmsStatus";
import { buildProviderStatusCallbackUrl } from "../../Utils/ProviderCallbackUrl";
import ProviderHttpClient, {
  ProviderHttpResponse,
} from "../../Utils/ProviderHttpClient";
import {
  ISmsProvider,
  SmsProviderSendInput,
  SmsProviderSendResult,
} from "../ISmsProvider";
import {
  ParsedVonageConfig,
  readVonageConfig,
  signVonageJwt,
  stripLeadingPlus,
} from "./VonageAuth";

const VONAGE_REST_SMS_URL: string = "https://rest.nexmo.com/sms/json";
const VONAGE_MESSAGES_API_URL: string = "https://api.nexmo.com/v1/messages";
const NON_ASCII_PATTERN: RegExp = /[^\x20-\x7e\r\n]/;

export class VonageSmsProvider implements ISmsProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.Vonage;

  public async sendSms(
    input: SmsProviderSendInput,
  ): Promise<SmsProviderSendResult> {
    const cfg: ParsedVonageConfig = readVonageConfig(input.config);
    const senderRaw: string = cfg.smsFrom || cfg.fromNumber;

    if (!senderRaw) {
      throw new BadDataException(
        "Vonage: From Number or Sender ID is required for SMS.",
      ).asUserError();
    }

    const callbackUrl: string | undefined = buildProviderStatusCallbackUrl(
      input.statusCallbackUrl,
      "sms",
      "vonage-status-callback",
    );

    const hasApiKeyAuth: boolean = Boolean(cfg.apiKey && cfg.apiSecret);
    const hasAppAuth: boolean = Boolean(cfg.applicationId && cfg.privateKeyPem);

    if (!hasApiKeyAuth && !hasAppAuth) {
      throw new BadDataException(
        "Vonage: API Key & API Secret (or Application ID & Private Key) are required for SMS.",
      ).asUserError();
    }

    let fromNumber: Phone | undefined = undefined;

    if (senderRaw.startsWith("+")) {
      try {
        fromNumber = new Phone(senderRaw);
      } catch {
        fromNumber = undefined;
      }
    }

    // Prefer Messages API v1 (JWT) when Application ID + Private Key are present and API key/secret aren't.
    if (hasAppAuth && !hasApiKeyAuth) {
      const jwt: string = signVonageJwt({
        applicationId: cfg.applicationId,
        privateKeyPem: cfg.privateKeyPem,
      });

      const payload: JSONObject = {
        message_type: "text",
        channel: "sms",
        from: stripLeadingPlus(senderRaw),
        to: stripLeadingPlus(input.to.toString()),
        text: input.message,
      };

      if (callbackUrl) {
        payload["webhook_url"] = callbackUrl;
      }

      const response: ProviderHttpResponse = await ProviderHttpClient.request({
        providerName: "Vonage",
        mode: "public",
        url: VONAGE_MESSAGES_API_URL,
        method: "POST",
        headers: {
          Authorization: `Bearer ${jwt}`,
          "Content-Type": "application/json",
          Accept: "application/json",
        },
        body: JSON.stringify(payload),
        slotKey: ProviderHttpClient.buildSlotKey(
          "Vonage",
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
          `Vonage Messages API returned HTTP ${response.status} (${scrubbed}).`,
        ).asUserError();
        (error as unknown as { statusCode?: number | undefined }).statusCode =
          response.status;
        throw error;
      }

      const parsed: JSONObject = (JSON.parse(response.bodyText || "{}") ||
        {}) as JSONObject;
      const messageId: string =
        typeof parsed["message_uuid"] === "string" &&
        parsed["message_uuid"].trim()
          ? parsed["message_uuid"].trim()
          : (input.smsLogId || ObjectID.generate()).toString();

      return {
        status: SmsStatus.Sent,
        statusMessage: `Accepted by Vonage Messages API. Message ID: ${messageId}`,
        providerMessageId: messageId,
        fromNumber,
        awaitsCallback: Boolean(callbackUrl),
      };
    }

    // Classic Vonage SMS REST API (api_key + api_secret)
    const smsPayload: JSONObject = {
      api_key: cfg.apiKey,
      api_secret: cfg.apiSecret,
      from: stripLeadingPlus(senderRaw),
      to: stripLeadingPlus(input.to.toString()),
      text: input.message,
      type: NON_ASCII_PATTERN.test(input.message) ? "unicode" : "text",
    };

    if (callbackUrl) {
      smsPayload["callback"] = callbackUrl;
    }

    const response: ProviderHttpResponse = await ProviderHttpClient.request({
      providerName: "Vonage",
      mode: "public",
      url: VONAGE_REST_SMS_URL,
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Accept: "application/json",
      },
      body: JSON.stringify(smsPayload),
      slotKey: ProviderHttpClient.buildSlotKey(
        "Vonage",
        input.config.configId || cfg.apiKey,
      ),
      secretsToScrub: [cfg.apiSecret],
    });

    if (response.status < 200 || response.status >= 300) {
      const scrubbed: string = ProviderHttpClient.scrub(response.bodyText, [
        cfg.apiSecret,
      ]);
      const error: BadDataException = new BadDataException(
        `Vonage SMS returned HTTP ${response.status} (${scrubbed}).`,
      ).asUserError();
      (error as unknown as { statusCode?: number | undefined }).statusCode =
        response.status;
      throw error;
    }

    const parsed: JSONObject = (JSON.parse(response.bodyText || "{}") ||
      {}) as JSONObject;
    const messages: Array<JSONObject> = Array.isArray(parsed["messages"])
      ? (parsed["messages"] as Array<JSONObject>)
      : [];
    const first: JSONObject | undefined = messages[0];

    if (first && String(first["status"] || "") !== "0") {
      const errText: string = ProviderHttpClient.scrub(
        String(first["error-text"] || `status ${String(first["status"])}`),
        [cfg.apiSecret],
      );
      throw new BadDataException(
        `Vonage did not send the SMS (${errText}). Check the provider's API Key, API Secret and From Number, and the number the SMS was sent to.`,
      ).asUserError();
    }

    const messageId: string =
      first && typeof first["message-id"] === "string" && first["message-id"]
        ? first["message-id"]
        : (input.smsLogId || ObjectID.generate()).toString();

    return {
      status: SmsStatus.Sent,
      statusMessage: `Accepted by Vonage SMS. Message ID: ${messageId}`,
      providerMessageId: messageId,
      fromNumber,
      awaitsCallback: Boolean(callbackUrl),
    };
  }
}

export default new VonageSmsProvider();
