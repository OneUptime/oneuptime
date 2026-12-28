import { TwilioMessageKind } from "../../Utils/Project/TwilioAccount";

/*
 * EVERY SMS AND VOICE CALL PROVIDER ONEUPTIME SUPPORTS.
 *
 * Unlike the older GlobalConfig.callAndSmsProvider column (which only chose
 * between Twilio and a single custom webhook gateway for both channels),
 * CallAndSmsProviderType lets an installation or a project choose a provider
 * for SMS and a different provider for Voice Calls independently (mix and
 * match) across cloud CPaaS providers, hyperscalers, and air-gapped on-prem
 * transports (SMPP, SNPP, templated HTTP appliances, and SIP Voice Gateway).
 *
 * The server knows by itself what each can do (rust/crates/ou-domain-core/
 * src/cloud_parity/call_sms_providers.rs) and refuses what it cannot.
 */
export enum CallAndSmsProviderType {
  Twilio = "Twilio",
  Gateway = "Gateway",
  HttpTemplate = "HTTP Template",
  Smpp = "SMPP",
  Snpp = "SNPP",
  AwsEndUserMessaging = "AWS End User Messaging",
  AmazonSns = "Amazon SNS",
  Telnyx = "Telnyx",
  Vonage = "Vonage",
  Plivo = "Plivo",
  AzureCommunicationServices = "Azure Communication Services",
  Sinch = "Sinch",
  SipVoiceGateway = "SIP Voice Gateway",
}

export type CallAndSmsProviderCategory = "cloud" | "self-hosted";

export interface CallAndSmsProviderCapabilities {
  readonly type: CallAndSmsProviderType;
  readonly label: string;
  readonly category: CallAndSmsProviderCategory;
  readonly supportsSms: boolean;
  readonly supportsCall: boolean;
  readonly supportsIncomingCall: boolean;
}

export const CALL_AND_SMS_PROVIDER_CATALOG: Readonly<
  Record<CallAndSmsProviderType, CallAndSmsProviderCapabilities>
> = {
  [CallAndSmsProviderType.Twilio]: {
    type: CallAndSmsProviderType.Twilio,
    label: "Twilio",
    category: "cloud",
    supportsSms: true,
    supportsCall: true,
    supportsIncomingCall: true,
  },
  [CallAndSmsProviderType.AwsEndUserMessaging]: {
    type: CallAndSmsProviderType.AwsEndUserMessaging,
    label: "AWS End User Messaging",
    category: "cloud",
    supportsSms: true,
    supportsCall: true,
    supportsIncomingCall: false,
  },
  [CallAndSmsProviderType.AmazonSns]: {
    type: CallAndSmsProviderType.AmazonSns,
    label: "Amazon SNS",
    category: "cloud",
    supportsSms: true,
    supportsCall: false,
    supportsIncomingCall: false,
  },
  [CallAndSmsProviderType.Telnyx]: {
    type: CallAndSmsProviderType.Telnyx,
    label: "Telnyx",
    category: "cloud",
    supportsSms: true,
    supportsCall: true,
    supportsIncomingCall: true,
  },
  [CallAndSmsProviderType.Vonage]: {
    type: CallAndSmsProviderType.Vonage,
    label: "Vonage",
    category: "cloud",
    supportsSms: true,
    supportsCall: true,
    supportsIncomingCall: true,
  },
  [CallAndSmsProviderType.Plivo]: {
    type: CallAndSmsProviderType.Plivo,
    label: "Plivo",
    category: "cloud",
    supportsSms: true,
    supportsCall: true,
    supportsIncomingCall: true,
  },
  [CallAndSmsProviderType.AzureCommunicationServices]: {
    type: CallAndSmsProviderType.AzureCommunicationServices,
    label: "Azure Communication Services",
    category: "cloud",
    supportsSms: true,
    supportsCall: true,
    supportsIncomingCall: false,
  },
  [CallAndSmsProviderType.Sinch]: {
    type: CallAndSmsProviderType.Sinch,
    label: "Sinch",
    category: "cloud",
    supportsSms: true,
    supportsCall: true,
    supportsIncomingCall: false,
  },
  [CallAndSmsProviderType.Gateway]: {
    type: CallAndSmsProviderType.Gateway,
    label: "Custom Webhook Gateway",
    category: "self-hosted",
    supportsSms: true,
    supportsCall: true,
    supportsIncomingCall: false,
  },
  [CallAndSmsProviderType.HttpTemplate]: {
    type: CallAndSmsProviderType.HttpTemplate,
    label: "HTTP Template (SMSEagle / Teltonika / Custom)",
    category: "self-hosted",
    supportsSms: true,
    supportsCall: true,
    supportsIncomingCall: false,
  },
  [CallAndSmsProviderType.Smpp]: {
    type: CallAndSmsProviderType.Smpp,
    label: "SMPP",
    category: "self-hosted",
    supportsSms: true,
    supportsCall: false,
    supportsIncomingCall: false,
  },
  [CallAndSmsProviderType.Snpp]: {
    type: CallAndSmsProviderType.Snpp,
    label: "SNPP (Pager)",
    category: "self-hosted",
    supportsSms: true,
    supportsCall: false,
    supportsIncomingCall: false,
  },
  [CallAndSmsProviderType.SipVoiceGateway]: {
    type: CallAndSmsProviderType.SipVoiceGateway,
    label: "SIP Voice Gateway",
    category: "self-hosted",
    supportsSms: false,
    supportsCall: true,
    supportsIncomingCall: true,
  },
};

export const CALL_AND_SMS_PROVIDER_TYPES: ReadonlyArray<CallAndSmsProviderType> =
  [
    CallAndSmsProviderType.Twilio,
    CallAndSmsProviderType.AwsEndUserMessaging,
    CallAndSmsProviderType.AmazonSns,
    CallAndSmsProviderType.Telnyx,
    CallAndSmsProviderType.Vonage,
    CallAndSmsProviderType.Plivo,
    CallAndSmsProviderType.AzureCommunicationServices,
    CallAndSmsProviderType.Sinch,
    CallAndSmsProviderType.Gateway,
    CallAndSmsProviderType.HttpTemplate,
    CallAndSmsProviderType.Smpp,
    CallAndSmsProviderType.Snpp,
    CallAndSmsProviderType.SipVoiceGateway,
  ];

export const DEFAULT_CALL_AND_SMS_PROVIDER_TYPE: CallAndSmsProviderType =
  CallAndSmsProviderType.Twilio;

export const SMS_CAPABLE_PROVIDER_TYPES: ReadonlyArray<CallAndSmsProviderType> =
  CALL_AND_SMS_PROVIDER_TYPES.filter((type: CallAndSmsProviderType) => {
    return CALL_AND_SMS_PROVIDER_CATALOG[type].supportsSms;
  });

export const CALL_CAPABLE_PROVIDER_TYPES: ReadonlyArray<CallAndSmsProviderType> =
  CALL_AND_SMS_PROVIDER_TYPES.filter((type: CallAndSmsProviderType) => {
    return CALL_AND_SMS_PROVIDER_CATALOG[type].supportsCall;
  });

export const INCOMING_CALL_CAPABLE_PROVIDER_TYPES: ReadonlyArray<CallAndSmsProviderType> =
  CALL_AND_SMS_PROVIDER_TYPES.filter((type: CallAndSmsProviderType) => {
    return CALL_AND_SMS_PROVIDER_CATALOG[type].supportsIncomingCall;
  });

export default class CallAndSmsProviderTypes {
  public static isProviderType(
    value: unknown,
  ): value is CallAndSmsProviderType {
    return (
      typeof value === "string" &&
      (CALL_AND_SMS_PROVIDER_TYPES as ReadonlyArray<string>).includes(value)
    );
  }

  public static toProviderType(value: unknown): CallAndSmsProviderType {
    return CallAndSmsProviderTypes.isProviderType(value)
      ? value
      : DEFAULT_CALL_AND_SMS_PROVIDER_TYPE;
  }

  public static listAll(): Array<CallAndSmsProviderCapabilities> {
    return CALL_AND_SMS_PROVIDER_TYPES.map(
      (type: CallAndSmsProviderType): CallAndSmsProviderCapabilities => {
        return CALL_AND_SMS_PROVIDER_CATALOG[type];
      },
    );
  }

  public static getSmsProviders(): Array<CallAndSmsProviderType> {
    return [...SMS_CAPABLE_PROVIDER_TYPES];
  }

  public static getCallProviders(): Array<CallAndSmsProviderType> {
    return [...CALL_CAPABLE_PROVIDER_TYPES];
  }

  public static getIncomingCallProviders(): Array<CallAndSmsProviderType> {
    return [...INCOMING_CALL_CAPABLE_PROVIDER_TYPES];
  }

  public static getCapabilities(
    type: CallAndSmsProviderType,
  ): CallAndSmsProviderCapabilities {
    return CALL_AND_SMS_PROVIDER_CATALOG[type];
  }

  public static supportsSms(type: CallAndSmsProviderType): boolean {
    return CALL_AND_SMS_PROVIDER_CATALOG[type].supportsSms;
  }

  public static supportsCall(type: CallAndSmsProviderType): boolean {
    return CALL_AND_SMS_PROVIDER_CATALOG[type].supportsCall;
  }

  public static supportsKind(
    type: CallAndSmsProviderType,
    kind: TwilioMessageKind,
  ): boolean {
    return kind === TwilioMessageKind.SMS
      ? CallAndSmsProviderTypes.supportsSms(type)
      : CallAndSmsProviderTypes.supportsCall(type);
  }
}
