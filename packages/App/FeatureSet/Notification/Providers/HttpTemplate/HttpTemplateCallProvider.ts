import CallStatus from "Common/Types/Call/CallStatus";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import ObjectID from "Common/Types/ObjectID";
import {
  CallProviderSendInput,
  CallProviderSendResult,
  IOutboundCallProvider,
} from "../IOutboundCallProvider";
import HttpTemplateExecutor, {
  HttpTemplateExecutionResult,
} from "./HttpTemplateExecutor";
import { HttpTemplateVariables, stripToDigits } from "./HttpTemplateRenderer";

export class HttpTemplateCallProvider implements IOutboundCallProvider {
  public readonly providerType: CallAndSmsProviderType =
    CallAndSmsProviderType.HttpTemplate;

  public async makeCall(
    input: CallProviderSendInput,
  ): Promise<CallProviderSendResult> {
    const callId: string = (input.callLogId || ObjectID.generate()).toString();
    const toStr: string = input.callRequest.to.toString();
    const fromConfig: unknown = input.config.providerConfig?.["fromNumber"];
    const fromStr: string = typeof fromConfig === "string" ? fromConfig : "";

    const vars: HttpTemplateVariables = {
      to: toStr,
      toDigits: stripToDigits(toStr),
      message: input.spokenMessage,
      from: fromStr,
      id: callId,
      language: input.inLanguage?.language || "",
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
        channel: "call",
        config: input.config,
        vars,
        fallbackId: callId,
      });

    return {
      status: CallStatus.Success,
      statusMessage: result.statusMessage,
      providerCallId: result.providerMessageId,
      fromNumber: result.fromNumber,
      awaitsCallback: false,
    };
  }
}

export default new HttpTemplateCallProvider();
