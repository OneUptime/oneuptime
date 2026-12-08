import { NotificationProviderConfig } from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import { CustomChannelActionLinks } from "Common/Types/CustomNotificationChannel/CustomNotificationChannelPayload";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SmsStatus from "Common/Types/SmsStatus";

export interface SmsProviderSendInput {
  to: Phone;
  message: string;
  config: ResolvedCallAndSmsProviderConfig;
  smsLogId?: ObjectID | undefined;
  projectId?: ObjectID | undefined;
  projectName?: string | undefined;
  isSensitive: boolean;
  statusCallbackUrl?: string | undefined;
  actions?: CustomChannelActionLinks | undefined;
  /*
   * Whose account the SMS goes out on: a project's own provider, or the
   * installation's. A provider whose reports carry no address made for the
   * message, such as SMPP's delivery receipts, names their account from it.
   */
  providerConfig?: NotificationProviderConfig | undefined;
}

export interface SmsProviderSendResult {
  status: SmsStatus;
  statusMessage: string;
  providerMessageId?: string | undefined;
  fromNumber?: Phone | undefined;
  errorCode?: string | undefined;
  awaitsCallback?: boolean | undefined;
}

export interface ISmsProvider {
  readonly providerType: CallAndSmsProviderType;
  sendSms(input: SmsProviderSendInput): Promise<SmsProviderSendResult>;
}
