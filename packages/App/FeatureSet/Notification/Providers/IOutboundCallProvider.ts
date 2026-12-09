import CallRequest from "Common/Types/Call/CallRequest";
import CallStatus from "Common/Types/Call/CallStatus";
import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import { CallAndSmsGatewayInLanguage } from "Common/Types/CallAndSMS/CallAndSmsGatewayPayload";
import { CustomChannelActionLinks } from "Common/Types/CustomNotificationChannel/CustomNotificationChannelPayload";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";

export interface CallProviderSendInput {
  callRequest: CallRequest;
  spokenMessage: string;
  inLanguage?: CallAndSmsGatewayInLanguage | undefined;
  config: ResolvedCallAndSmsProviderConfig;
  callLogId?: ObjectID | undefined;
  projectId?: ObjectID | undefined;
  projectName?: string | undefined;
  userOnCallLogTimelineId?: ObjectID | undefined;
  isSensitive: boolean;
  detectVoicemail?: boolean | undefined;
  statusCallbackUrl?: string | undefined;
  actions?: CustomChannelActionLinks | undefined;
}

export interface CallProviderSendResult {
  status: CallStatus;
  statusMessage: string;
  notificationStatusMessage?: string | undefined;
  providerCallId?: string | undefined;
  fromNumber?: Phone | undefined;
  errorCode?: string | undefined;
  durationSeconds?: number | undefined;
  awaitsCallback?: boolean | undefined;
}

export interface IOutboundCallProvider {
  readonly providerType: CallAndSmsProviderType;
  makeCall(input: CallProviderSendInput): Promise<CallProviderSendResult>;
}
