import crypto from "crypto";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SmsStatus from "Common/Types/SmsStatus";
import ProviderHttpClient from "../../Utils/ProviderHttpClient";
import {
  ISmsProvider,
  SmsProviderSendInput,
  SmsProviderSendResult,
} from "../ISmsProvider";
import {
  azureAcsApiRequest,
  ParsedAzureAcsConfig,
  pickAzureAcsSmsSender,
  readAzureAcsConfig,
} from "./AzureAcsAuth";

const ACS_SMS_API_VERSION: string = "2021-03-07";

export class AzureAcsSmsProvider implements ISmsProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.AzureCommunicationServices;

  public async sendSms(
    input: SmsProviderSendInput,
  ): Promise<SmsProviderSendResult> {
    const cfg: ParsedAzureAcsConfig = readAzureAcsConfig(input.config);
    const fromStr: string = pickAzureAcsSmsSender(cfg, input.to);

    if (!fromStr) {
      throw new BadDataException(
        "Azure Communication Services: From Phone Number is required for SMS.",
      ).asUserError();
    }

    const repeatabilityId: string = crypto.randomUUID();
    const payload: JSONObject = {
      from: fromStr,
      smsRecipients: [
        {
          to: input.to.toString(),
          repeatabilityRequestId: repeatabilityId,
          repeatabilityFirstSent: new Date().toUTCString(),
        },
      ],
      message: input.message,
      smsSendOptions: {
        enableDeliveryReport: true,
        ...(input.smsLogId ? { tag: input.smsLogId.toString() } : {}),
      },
    };

    const res: JSONObject = await azureAcsApiRequest({
      endpoint: cfg.endpoint,
      accessKey: cfg.accessKey,
      method: "POST",
      pathAndQuery: `/sms?api-version=${ACS_SMS_API_VERSION}`,
      body: payload,
      slotIdentifier: input.config.configId || cfg.endpoint,
    });

    const items: Array<JSONObject> = Array.isArray(res["value"])
      ? (res["value"] as Array<JSONObject>)
      : [];
    const first: JSONObject | undefined = items[0];

    if (first && first["successful"] === false) {
      const errMsg: string = ProviderHttpClient.scrub(
        String(
          first["errorMessage"] ||
            `HTTP ${String(first["httpStatusCode"] || 400)}`,
        ),
        [cfg.accessKey],
      );
      throw new BadDataException(
        `Azure Communication Services did not send the SMS (${errMsg}). Check the provider's From Number and the number the SMS was sent to.`,
      ).asUserError();
    }

    const messageId: string =
      first &&
      typeof first["messageId"] === "string" &&
      first["messageId"].trim()
        ? first["messageId"].trim()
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
      statusMessage: `Accepted by Azure Communication Services. Message ID: ${messageId}`,
      providerMessageId: messageId,
      fromNumber,
      awaitsCallback: true,
    };
  }
}

export default new AzureAcsSmsProvider();
