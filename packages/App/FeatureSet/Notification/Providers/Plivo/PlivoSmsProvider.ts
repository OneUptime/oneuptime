import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SmsStatus from "Common/Types/SmsStatus";
import { buildProviderStatusCallbackUrl } from "../../Utils/ProviderCallbackUrl";
import {
  ISmsProvider,
  SmsProviderSendInput,
  SmsProviderSendResult,
} from "../ISmsProvider";
import {
  ParsedPlivoConfig,
  pickPlivoSmsSender,
  plivoApiRequest,
  readPlivoConfig,
} from "./PlivoClient";

export class PlivoSmsProvider implements ISmsProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.Plivo;

  public async sendSms(
    input: SmsProviderSendInput,
  ): Promise<SmsProviderSendResult> {
    const cfg: ParsedPlivoConfig = readPlivoConfig(input.config);

    if (!cfg.authId || !cfg.authToken) {
      throw new BadDataException(
        "Plivo: Auth ID and Auth Token are required.",
      ).asUserError();
    }

    const src: string = pickPlivoSmsSender(cfg, input.to);

    if (!src) {
      throw new BadDataException(
        "Plivo: From Phone Number is required for SMS.",
      ).asUserError();
    }

    const callbackUrl: string | undefined = buildProviderStatusCallbackUrl(
      input.statusCallbackUrl,
      "sms",
      "plivo-status-callback",
    );

    const payload: JSONObject = {
      src,
      dst: input.to.toString(),
      text: input.message,
    };

    if (callbackUrl) {
      payload["url"] = callbackUrl;
      payload["method"] = "POST";
    }

    const res: JSONObject = await plivoApiRequest({
      authId: cfg.authId,
      authToken: cfg.authToken,
      method: "POST",
      path: "/Message/",
      body: payload,
      slotIdentifier: input.config.configId || cfg.authId,
    });

    const uuids: Array<unknown> = Array.isArray(res["message_uuid"])
      ? (res["message_uuid"] as Array<unknown>)
      : [];
    const messageId: string =
      uuids[0] && typeof uuids[0] === "string" && uuids[0].trim()
        ? uuids[0].trim()
        : (input.smsLogId || ObjectID.generate()).toString();

    let fromNumber: Phone | undefined = undefined;

    if (src.startsWith("+")) {
      try {
        fromNumber = new Phone(src);
      } catch {
        fromNumber = undefined;
      }
    }

    return {
      status: SmsStatus.Sent,
      statusMessage: `Accepted by Plivo. Message UUID: ${messageId}`,
      providerMessageId: messageId,
      fromNumber,
      awaitsCallback: Boolean(callbackUrl),
    };
  }
}

export default new PlivoSmsProvider();
