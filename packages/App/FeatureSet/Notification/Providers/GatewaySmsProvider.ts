import CallAndSmsGatewayService, {
  CallAndSmsGatewayResult,
} from "../Services/CallAndSmsGatewayService";
import { CallAndSmsGateway } from "Common/Types/CallAndSMS/CallAndSmsProvider";
import {
  buildCallAndSmsGatewayMessagePayload,
  CallAndSmsGatewayEvent,
} from "Common/Types/CallAndSMS/CallAndSmsGatewayPayload";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import OneUptimeDate from "Common/Types/Date";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import SmsStatus from "Common/Types/SmsStatus";
import {
  ISmsProvider,
  SmsProviderSendInput,
  SmsProviderSendResult,
} from "./ISmsProvider";

export class GatewaySmsProvider implements ISmsProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.Gateway;

  public async sendSms(
    input: SmsProviderSendInput,
  ): Promise<SmsProviderSendResult> {
    const gateway: CallAndSmsGateway | undefined =
      input.config.gateway ||
      (typeof input.config.providerConfig?.["url"] === "string" &&
      input.config.providerConfig["url"].trim()
        ? {
            url: input.config.providerConfig["url"].trim(),
            secret:
              typeof input.config.providerSecrets?.["secret"] === "string"
                ? input.config.providerSecrets["secret"]
                : "",
          }
        : undefined);

    if (!gateway) {
      throw new BadDataException(
        "SMS Gateway URL is not configured.",
      ).asUserError();
    }

    const messageId: string = (
      input.smsLogId || ObjectID.generate()
    ).toString();

    const payload: JSONObject = buildCallAndSmsGatewayMessagePayload({
      event: CallAndSmsGatewayEvent.Sms,
      id: messageId,
      sentAt: OneUptimeDate.getCurrentDate(),
      to: input.to.toString(),
      message: input.message,
      isSensitive: input.isSensitive,
      project: input.projectId
        ? { id: input.projectId.toString(), name: input.projectName || "" }
        : undefined,
      actions: input.actions,
      statusCallbackUrl: input.statusCallbackUrl,
    });

    const result: CallAndSmsGatewayResult = await CallAndSmsGatewayService.send(
      {
        gateway,
        event: CallAndSmsGatewayEvent.Sms,
        payload,
      },
    );

    if (!result.ok) {
      const error: BadDataException = new BadDataException(
        result.message,
      ).asUserError();
      (error as unknown as { statusCode?: number | undefined }).statusCode =
        result.statusCode;
      throw error;
    }

    return {
      status: SmsStatus.Sent,
      statusMessage: result.message,
      providerMessageId: messageId,
      awaitsCallback: Boolean(input.statusCallbackUrl),
    };
  }
}

export default new GatewaySmsProvider();
