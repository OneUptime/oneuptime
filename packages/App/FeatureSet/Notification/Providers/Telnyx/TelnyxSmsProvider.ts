import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SmsStatus from "Common/Types/SmsStatus";
import {
  ISmsProvider,
  SmsProviderSendInput,
  SmsProviderSendResult,
} from "../ISmsProvider";
import { buildProviderStatusCallbackUrl } from "../../Utils/ProviderCallbackUrl";
import {
  ParsedTelnyxConfig,
  pickTelnyxSmsSender,
  readTelnyxConfig,
  telnyxApiRequest,
} from "./TelnyxClient";

export class TelnyxSmsProvider implements ISmsProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.Telnyx;

  public async sendSms(
    input: SmsProviderSendInput,
  ): Promise<SmsProviderSendResult> {
    const cfg: ParsedTelnyxConfig = readTelnyxConfig(input.config);

    if (!cfg.apiKey) {
      throw new BadDataException("Telnyx: API Key is required.").asUserError();
    }

    const fromStr: string = pickTelnyxSmsSender(cfg, input.to);

    if (!fromStr && !cfg.messagingProfileId) {
      throw new BadDataException(
        "Telnyx: From Phone Number or Messaging Profile ID is required for SMS.",
      ).asUserError();
    }

    const payload: JSONObject = {
      to: input.to.toString(),
      text: input.message,
    };

    if (fromStr) {
      payload["from"] = fromStr;
    }

    if (cfg.messagingProfileId) {
      payload["messaging_profile_id"] = cfg.messagingProfileId;
    }

    const webhookUrl: string | undefined = buildProviderStatusCallbackUrl(
      input.statusCallbackUrl,
      "sms",
      "telnyx-status-callback",
    );

    if (webhookUrl) {
      payload["webhook_url"] = webhookUrl;
    }

    const res: JSONObject = await telnyxApiRequest({
      apiKey: cfg.apiKey,
      method: "POST",
      path: "/messages",
      body: payload,
      slotIdentifier:
        input.config.configId || fromStr || cfg.messagingProfileId,
    });

    const dataObj: JSONObject | undefined =
      res["data"] && typeof res["data"] === "object"
        ? (res["data"] as JSONObject)
        : undefined;
    const messageId: string =
      dataObj && typeof dataObj["id"] === "string" && dataObj["id"].trim()
        ? dataObj["id"].trim()
        : (input.smsLogId || ObjectID.generate()).toString();

    let fromNumber: Phone | undefined = undefined;

    if (fromStr.startsWith("+")) {
      try {
        fromNumber = new Phone(fromStr);
      } catch {
        fromNumber = undefined;
      }
    }

    return {
      status: SmsStatus.Sent,
      statusMessage: `Accepted by Telnyx. Message ID: ${messageId}`,
      providerMessageId: messageId,
      fromNumber,
      awaitsCallback: Boolean(input.statusCallbackUrl),
    };
  }
}

export default new TelnyxSmsProvider();
