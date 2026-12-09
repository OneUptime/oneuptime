import CallAndSmsGatewayService, {
  CallAndSmsGatewayResult,
} from "../Services/CallAndSmsGatewayService";
import { CallAndSmsGateway } from "Common/Types/CallAndSMS/CallAndSmsProvider";
import {
  buildCallAndSmsGatewayMessagePayload,
  CallAndSmsGatewayEvent,
} from "Common/Types/CallAndSMS/CallAndSmsGatewayPayload";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import CallStatus from "Common/Types/Call/CallStatus";
import OneUptimeDate from "Common/Types/Date";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  CallProviderSendInput,
  CallProviderSendResult,
  IOutboundCallProvider,
} from "./IOutboundCallProvider";

export class GatewayOutboundCallProvider implements IOutboundCallProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.Gateway;

  public async makeCall(
    input: CallProviderSendInput,
  ): Promise<CallProviderSendResult> {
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
        "Call Gateway URL is not configured.",
      ).asUserError();
    }

    const callId: string = (input.callLogId || ObjectID.generate()).toString();

    const payload: JSONObject = buildCallAndSmsGatewayMessagePayload({
      event: CallAndSmsGatewayEvent.Call,
      id: callId,
      sentAt: OneUptimeDate.getCurrentDate(),
      to: input.callRequest.to.toString(),
      message: input.spokenMessage,
      isSensitive: input.isSensitive,
      project: input.projectId
        ? { id: input.projectId.toString(), name: input.projectName || "" }
        : undefined,
      actions: input.actions,
      inLanguage: input.inLanguage,
      statusCallbackUrl: input.statusCallbackUrl,
    });

    const result: CallAndSmsGatewayResult = await CallAndSmsGatewayService.send(
      {
        gateway,
        event: CallAndSmsGatewayEvent.Call,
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
      status: CallStatus.Success,
      statusMessage: result.message,
      providerCallId: callId,
      awaitsCallback: Boolean(input.statusCallbackUrl),
    };
  }
}

export default new GatewayOutboundCallProvider();
