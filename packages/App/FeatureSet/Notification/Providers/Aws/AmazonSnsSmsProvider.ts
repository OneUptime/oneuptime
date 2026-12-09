import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import SmsStatus from "Common/Types/SmsStatus";
import {
  ISmsProvider,
  SmsProviderSendInput,
  SmsProviderSendResult,
} from "../ISmsProvider";
import {
  resolveAwsMessagingCredentials,
  ResolvedAwsCallContext,
  sendAwsQueryRequest,
} from "./AwsMessagingClient";

const AWS_SNS_SERVICE: string = "sns";
const AWS_SNS_API_VERSION: string = "2010-03-31";

function readStr(obj: JSONObject | undefined, key: string): string {
  if (!obj) {
    return "";
  }

  const val: unknown = obj[key];
  return typeof val === "string" ? val.trim() : "";
}

export class AmazonSnsSmsProvider implements ISmsProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.AmazonSns;

  public async sendSms(
    input: SmsProviderSendInput,
  ): Promise<SmsProviderSendResult> {
    const config: JSONObject = input.config.providerConfig || {};
    const secrets: JSONObject = input.config.providerSecrets || {};

    const context: ResolvedAwsCallContext =
      await resolveAwsMessagingCredentials({
        providerLabel: "Amazon SNS",
        config,
        secrets,
        projectId: input.projectId,
        configId: input.config.configId,
      });

    const smsType: string = readStr(config, "smsType") || "Transactional";
    const senderId: string = readStr(config, "senderId");
    const maxPrice: string = readStr(config, "maxPrice");

    const params: Record<string, string> = {
      Action: "Publish",
      Version: AWS_SNS_API_VERSION,
      PhoneNumber: input.to.toString(),
      Message: input.message,
    };

    let attrIndex: number = 1;

    const addSmsAttribute: (
      name: string,
      dataType: "String" | "Number",
      value: string,
    ) => void = (
      name: string,
      dataType: "String" | "Number",
      value: string,
    ): void => {
      params[`MessageAttributes.entry.${attrIndex}.Name`] = name;
      params[`MessageAttributes.entry.${attrIndex}.Value.DataType`] = dataType;
      params[`MessageAttributes.entry.${attrIndex}.Value.StringValue`] = value;
      attrIndex++;
    };

    addSmsAttribute("AWS.SNS.SMS.SMSType", "String", smsType);

    if (senderId) {
      addSmsAttribute("AWS.SNS.SMS.SenderID", "String", senderId);
    }

    if (maxPrice) {
      addSmsAttribute("AWS.SNS.SMS.MaxPrice", "Number", maxPrice);
    }

    const result: { rawXml: string; messageId?: string | undefined } =
      await sendAwsQueryRequest({
        providerLabel: "Amazon SNS",
        service: AWS_SNS_SERVICE,
        params,
        context,
        slotIdentifier:
          input.config.configId || `aws-sns:${context.region}:${senderId}`,
      });

    const messageId: string =
      result.messageId || (input.smsLogId || ObjectID.generate()).toString();

    return {
      status: SmsStatus.Sent,
      statusMessage: `Accepted by Amazon SNS (${context.region}). Message ID: ${messageId}`,
      providerMessageId: messageId,
      awaitsCallback: false,
    };
  }
}

export default new AmazonSnsSmsProvider();
