import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SmsStatus from "Common/Types/SmsStatus";
import {
  ISmsProvider,
  SmsProviderSendInput,
  SmsProviderSendResult,
} from "../ISmsProvider";
import {
  resolveAwsMessagingCredentials,
  ResolvedAwsCallContext,
  sendAwsJsonRpcRequest,
} from "./AwsMessagingClient";

const AWS_EUM_SIGNING_SERVICE: string = "sms-voice";
const AWS_EUM_HOST_SERVICE: string = "sms-voice";
const AWS_EUM_SEND_TEXT_TARGET: string = "PinpointSMSVoiceV2.SendTextMessage";

function readStr(obj: JSONObject | undefined, key: string): string {
  if (!obj) {
    return "";
  }

  const val: unknown = obj[key];
  return typeof val === "string" ? val.trim() : "";
}

export class AwsEndUserMessagingSmsProvider implements ISmsProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.AwsEndUserMessaging;

  public async sendSms(
    input: SmsProviderSendInput,
  ): Promise<SmsProviderSendResult> {
    const config: JSONObject = input.config.providerConfig || {};
    const secrets: JSONObject = input.config.providerSecrets || {};

    const context: ResolvedAwsCallContext =
      await resolveAwsMessagingCredentials({
        providerLabel: "AWS End User Messaging",
        config,
        secrets,
        projectId: input.projectId,
        configId: input.config.configId,
      });

    const originationIdentity: string = readStr(config, "originationIdentity");
    const configurationSetName: string = readStr(
      config,
      "configurationSetName",
    );
    const messageType: string =
      readStr(config, "messageType") || "TRANSACTIONAL";
    const maxPrice: string = readStr(config, "maxPrice");

    const payload: JSONObject = {
      DestinationPhoneNumber: input.to.toString(),
      MessageBody: input.message,
      MessageType: messageType,
    };

    if (originationIdentity) {
      payload["OriginationIdentity"] = originationIdentity;
    }

    if (configurationSetName) {
      payload["ConfigurationSetName"] = configurationSetName;
    }

    if (maxPrice) {
      payload["MaxPrice"] = maxPrice;
    }

    if (input.smsLogId) {
      payload["Context"] = {
        oneuptimeSmsLogId: input.smsLogId.toString(),
      };
    }

    const result: JSONObject = await sendAwsJsonRpcRequest({
      providerLabel: "AWS End User Messaging",
      signingService: AWS_EUM_SIGNING_SERVICE,
      hostService: AWS_EUM_HOST_SERVICE,
      target: AWS_EUM_SEND_TEXT_TARGET,
      payload,
      context,
      slotIdentifier:
        input.config.configId ||
        `aws-eum:${context.region}:${originationIdentity}`,
    });

    const messageId: string =
      typeof result["MessageId"] === "string" && result["MessageId"].trim()
        ? result["MessageId"].trim()
        : (input.smsLogId || ObjectID.generate()).toString();

    let fromNumber: Phone | undefined = undefined;

    if (originationIdentity.startsWith("+")) {
      try {
        fromNumber = new Phone(originationIdentity);
      } catch {
        fromNumber = undefined;
      }
    }

    return {
      status: SmsStatus.Sent,
      statusMessage: `Accepted by AWS End User Messaging (${context.region}). Message ID: ${messageId}`,
      providerMessageId: messageId,
      fromNumber,
      awaitsCallback: Boolean(configurationSetName),
    };
  }
}

export default new AwsEndUserMessagingSmsProvider();
