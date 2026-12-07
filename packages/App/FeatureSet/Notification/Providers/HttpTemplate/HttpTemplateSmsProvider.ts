import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import ObjectID from "Common/Types/ObjectID";
import SmsStatus from "Common/Types/SmsStatus";
import {
  ISmsProvider,
  SmsProviderSendInput,
  SmsProviderSendResult,
} from "../ISmsProvider";
import HttpTemplateExecutor, {
  HttpTemplateExecutionResult,
} from "./HttpTemplateExecutor";
import { HttpTemplateVariables, stripToDigits } from "./HttpTemplateRenderer";

export class HttpTemplateSmsProvider implements ISmsProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.HttpTemplate;

  public async sendSms(
    input: SmsProviderSendInput,
  ): Promise<SmsProviderSendResult> {
    const messageId: string = (
      input.smsLogId || ObjectID.generate()
    ).toString();
    const toStr: string = input.to.toString();
    const fromConfig: unknown = input.config.providerConfig?.["fromNumber"];
    const fromStr: string = typeof fromConfig === "string" ? fromConfig : "";

    const vars: HttpTemplateVariables = {
      to: toStr,
      toDigits: stripToDigits(toStr),
      message: input.message,
      from: fromStr,
      id: messageId,
      language: "",
      isSensitive: input.isSensitive ? "true" : "false",
      projectId: input.projectId ? input.projectId.toString() : "",
      projectName: input.projectName || "",
      acknowledgeUrl: input.actions?.acknowledge || "",
      escalateUrl: input.actions?.escalate || "",
      resolveUrl: input.actions?.resolve || "",
      statusCallbackUrl: input.statusCallbackUrl || "",
      username: "",
      password: "",
      authToken: "",
    };

    const result: HttpTemplateExecutionResult =
      await HttpTemplateExecutor.execute({
        channel: "sms",
        config: input.config,
        vars,
        fallbackId: messageId,
      });

    return {
      status: SmsStatus.Sent,
      statusMessage: result.statusMessage,
      providerMessageId: result.providerMessageId,
      fromNumber: result.fromNumber,
      awaitsCallback: false,
    };
  }
}

export default new HttpTemplateSmsProvider();
