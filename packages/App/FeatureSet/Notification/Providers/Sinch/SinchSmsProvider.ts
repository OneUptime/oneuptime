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
  getSinchSmsBaseUrl,
  ParsedSinchConfig,
  readSinchConfig,
} from "./SinchAuth";

function stripPlus(phone: string): string {
  const trimmed: string = (phone || "").trim();
  return trimmed.startsWith("+") ? trimmed.slice(1) : trimmed;
}

export class SinchSmsProvider implements ISmsProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.Sinch;

  public async sendSms(
    input: SmsProviderSendInput,
  ): Promise<SmsProviderSendResult> {
    const cfg: ParsedSinchConfig = readSinchConfig(input.config);

    if (!cfg.servicePlanId || !cfg.apiToken) {
      throw new BadDataException(
        "Sinch: Service Plan ID and API Token are required for SMS.",
      ).asUserError();
    }

    const senderRaw: string = cfg.smsFrom || cfg.fromNumber;

    if (!senderRaw) {
      throw new BadDataException(
        "Sinch: From Number or Sender ID is required for SMS.",
      ).asUserError();
    }

    const callbackUrl: string | undefined = buildProviderStatusCallbackUrl(
      input.statusCallbackUrl,
      "sms",
      "sinch-status-callback",
    );

    const url: string = `${getSinchSmsBaseUrl(cfg.region)}/xms/v1/${encodeURIComponent(cfg.servicePlanId)}/batches`;

    const payload: JSONObject = {
      from: stripPlus(senderRaw),
      to: [stripPlus(input.to.toString())],
      body: input.message,
      delivery_report: callbackUrl ? "per_recipient" : "none",
    };

    if (callbackUrl) {
      payload["callback_url"] = callbackUrl;
    }

    if (input.smsLogId) {
      payload["client_reference"] = input.smsLogId.toString();
    }

    const response: ProviderHttpResponse = await ProviderHttpClient.request({
      providerName: "Sinch SMS",
      mode: "public",
      url,
      method: "POST",
      headers: {
        Authorization: `Bearer ${cfg.apiToken}`,
        "Content-Type": "application/json",
        Accept: "application/json",
      },
      body: JSON.stringify(payload),
      slotKey: ProviderHttpClient.buildSlotKey(
        "SinchSms",
        input.config.configId || cfg.servicePlanId,
      ),
      secretsToScrub: [cfg.apiToken],
    });

    if (response.status < 200 || response.status >= 300) {
      const scrubbed: string = ProviderHttpClient.scrub(response.bodyText, [
        cfg.apiToken,
      ]);
      const error: BadDataException = new BadDataException(
        `Sinch SMS returned HTTP ${response.status}${scrubbed ? ` (${scrubbed})` : ""}.`,
      ).asUserError();
      (error as unknown as { statusCode?: number | undefined }).statusCode =
        response.status;
      throw error;
    }

    const parsed: JSONObject = (JSON.parse(response.bodyText || "{}") ||
      {}) as JSONObject;
    const batchId: string =
      typeof parsed["id"] === "string" && parsed["id"].trim()
        ? parsed["id"].trim()
        : (input.smsLogId || ObjectID.generate()).toString();

    let fromNumber: Phone | undefined = undefined;

    if (senderRaw.startsWith("+")) {
      try {
        fromNumber = new Phone(senderRaw);
      } catch {
        fromNumber = undefined;
      }
    }

    return {
      status: SmsStatus.Sent,
      statusMessage: `Accepted by Sinch SMS (${cfg.region.toUpperCase()}). Batch ID: ${batchId}`,
      providerMessageId: batchId,
      fromNumber,
      awaitsCallback: Boolean(callbackUrl),
    };
  }
}

export default new SinchSmsProvider();
