import { refusedValue } from "../../Utils/RefusedValue";
import { TwilioMessageKind } from "../../Utils/Project/TwilioAccount";
import { TwilioConfigUse } from "./TwilioConfigUse";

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
 * Kept pure (no Node or browser APIs) so the server, Notification engine,
 * Admin Dashboard, Project Dashboard, and tests share one source of truth.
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
  readonly supportsInteractiveDtmf: boolean;
  readonly supportsAnsweringMachineDetection: boolean;
  readonly supportsIncomingCall: boolean;
  readonly supportsDeliveryCallbacks: boolean;
  readonly isAirGapped: boolean;
  readonly allowedUses: ReadonlyArray<TwilioConfigUse>;
  readonly defaultUse: TwilioConfigUse;
}

const CALLS_AND_SMS_USES: ReadonlyArray<TwilioConfigUse> = [
  TwilioConfigUse.CallsAndSms,
  TwilioConfigUse.SmsOnly,
  TwilioConfigUse.CallsOnly,
];

const SMS_ONLY_USES: ReadonlyArray<TwilioConfigUse> = [TwilioConfigUse.SmsOnly];

const CALLS_ONLY_USES: ReadonlyArray<TwilioConfigUse> = [
  TwilioConfigUse.CallsOnly,
];

export const CALL_AND_SMS_PROVIDER_CATALOG: Readonly<
  Record<CallAndSmsProviderType, CallAndSmsProviderCapabilities>
> = {
  [CallAndSmsProviderType.Twilio]: {
    type: CallAndSmsProviderType.Twilio,
    label: "Twilio",
    category: "cloud",
    supportsSms: true,
    supportsCall: true,
    supportsInteractiveDtmf: true,
    supportsAnsweringMachineDetection: true,
    supportsIncomingCall: true,
    supportsDeliveryCallbacks: true,
    isAirGapped: false,
    allowedUses: CALLS_AND_SMS_USES,
    defaultUse: TwilioConfigUse.CallsAndSms,
  },
  [CallAndSmsProviderType.AwsEndUserMessaging]: {
    type: CallAndSmsProviderType.AwsEndUserMessaging,
    label: "AWS End User Messaging",
    category: "cloud",
    supportsSms: true,
    supportsCall: true,
    supportsInteractiveDtmf: false,
    supportsAnsweringMachineDetection: false,
    supportsIncomingCall: false,
    supportsDeliveryCallbacks: true,
    isAirGapped: false,
    allowedUses: CALLS_AND_SMS_USES,
    defaultUse: TwilioConfigUse.CallsAndSms,
  },
  [CallAndSmsProviderType.AmazonSns]: {
    type: CallAndSmsProviderType.AmazonSns,
    label: "Amazon SNS",
    category: "cloud",
    supportsSms: true,
    supportsCall: false,
    supportsInteractiveDtmf: false,
    supportsAnsweringMachineDetection: false,
    supportsIncomingCall: false,
    supportsDeliveryCallbacks: false,
    isAirGapped: false,
    allowedUses: SMS_ONLY_USES,
    defaultUse: TwilioConfigUse.SmsOnly,
  },
  [CallAndSmsProviderType.Telnyx]: {
    type: CallAndSmsProviderType.Telnyx,
    label: "Telnyx",
    category: "cloud",
    supportsSms: true,
    supportsCall: true,
    supportsInteractiveDtmf: true,
    supportsAnsweringMachineDetection: true,
    supportsIncomingCall: true,
    supportsDeliveryCallbacks: true,
    isAirGapped: false,
    allowedUses: CALLS_AND_SMS_USES,
    defaultUse: TwilioConfigUse.CallsAndSms,
  },
  [CallAndSmsProviderType.Vonage]: {
    type: CallAndSmsProviderType.Vonage,
    label: "Vonage",
    category: "cloud",
    supportsSms: true,
    supportsCall: true,
    supportsInteractiveDtmf: true,
    supportsAnsweringMachineDetection: true,
    supportsIncomingCall: true,
    supportsDeliveryCallbacks: true,
    isAirGapped: false,
    allowedUses: CALLS_AND_SMS_USES,
    defaultUse: TwilioConfigUse.CallsAndSms,
  },
  [CallAndSmsProviderType.Plivo]: {
    type: CallAndSmsProviderType.Plivo,
    label: "Plivo",
    category: "cloud",
    supportsSms: true,
    supportsCall: true,
    supportsInteractiveDtmf: true,
    supportsAnsweringMachineDetection: true,
    supportsIncomingCall: true,
    supportsDeliveryCallbacks: true,
    isAirGapped: false,
    allowedUses: CALLS_AND_SMS_USES,
    defaultUse: TwilioConfigUse.CallsAndSms,
  },
  [CallAndSmsProviderType.AzureCommunicationServices]: {
    type: CallAndSmsProviderType.AzureCommunicationServices,
    label: "Azure Communication Services",
    category: "cloud",
    supportsSms: true,
    supportsCall: true,
    supportsInteractiveDtmf: true,
    supportsAnsweringMachineDetection: false,
    supportsIncomingCall: false,
    supportsDeliveryCallbacks: true,
    isAirGapped: false,
    allowedUses: CALLS_AND_SMS_USES,
    defaultUse: TwilioConfigUse.CallsAndSms,
  },
  [CallAndSmsProviderType.Sinch]: {
    type: CallAndSmsProviderType.Sinch,
    label: "Sinch",
    category: "cloud",
    supportsSms: true,
    supportsCall: true,
    supportsInteractiveDtmf: true,
    supportsAnsweringMachineDetection: false,
    supportsIncomingCall: false,
    supportsDeliveryCallbacks: true,
    isAirGapped: false,
    allowedUses: CALLS_AND_SMS_USES,
    defaultUse: TwilioConfigUse.CallsAndSms,
  },
  [CallAndSmsProviderType.Gateway]: {
    type: CallAndSmsProviderType.Gateway,
    label: "Custom Webhook Gateway",
    category: "self-hosted",
    supportsSms: true,
    supportsCall: true,
    supportsInteractiveDtmf: false,
    supportsAnsweringMachineDetection: false,
    supportsIncomingCall: false,
    supportsDeliveryCallbacks: true,
    isAirGapped: true,
    allowedUses: CALLS_AND_SMS_USES,
    defaultUse: TwilioConfigUse.CallsAndSms,
  },
  [CallAndSmsProviderType.HttpTemplate]: {
    type: CallAndSmsProviderType.HttpTemplate,
    label: "HTTP Template (SMSEagle / Teltonika / Custom)",
    category: "self-hosted",
    supportsSms: true,
    supportsCall: true,
    supportsInteractiveDtmf: false,
    supportsAnsweringMachineDetection: false,
    supportsIncomingCall: false,
    supportsDeliveryCallbacks: false,
    isAirGapped: true,
    allowedUses: CALLS_AND_SMS_USES,
    defaultUse: TwilioConfigUse.SmsOnly,
  },
  [CallAndSmsProviderType.Smpp]: {
    type: CallAndSmsProviderType.Smpp,
    label: "SMPP",
    category: "self-hosted",
    supportsSms: true,
    supportsCall: false,
    supportsInteractiveDtmf: false,
    supportsAnsweringMachineDetection: false,
    supportsIncomingCall: false,
    supportsDeliveryCallbacks: true,
    isAirGapped: true,
    allowedUses: SMS_ONLY_USES,
    defaultUse: TwilioConfigUse.SmsOnly,
  },
  [CallAndSmsProviderType.Snpp]: {
    type: CallAndSmsProviderType.Snpp,
    label: "SNPP (Pager)",
    category: "self-hosted",
    supportsSms: true,
    supportsCall: false,
    supportsInteractiveDtmf: false,
    supportsAnsweringMachineDetection: false,
    supportsIncomingCall: false,
    supportsDeliveryCallbacks: false,
    isAirGapped: true,
    allowedUses: SMS_ONLY_USES,
    defaultUse: TwilioConfigUse.SmsOnly,
  },
  [CallAndSmsProviderType.SipVoiceGateway]: {
    type: CallAndSmsProviderType.SipVoiceGateway,
    label: "SIP Voice Gateway",
    category: "self-hosted",
    supportsSms: false,
    supportsCall: true,
    supportsInteractiveDtmf: true,
    supportsAnsweringMachineDetection: false,
    supportsIncomingCall: false,
    supportsDeliveryCallbacks: true,
    isAirGapped: true,
    allowedUses: CALLS_ONLY_USES,
    defaultUse: TwilioConfigUse.CallsOnly,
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

export const AIR_GAPPED_PROVIDER_TYPES: ReadonlyArray<CallAndSmsProviderType> =
  CALL_AND_SMS_PROVIDER_TYPES.filter((type: CallAndSmsProviderType) => {
    return CALL_AND_SMS_PROVIDER_CATALOG[type].isAirGapped;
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

  public static supportsIncomingCall(type: CallAndSmsProviderType): boolean {
    return CALL_AND_SMS_PROVIDER_CATALOG[type].supportsIncomingCall;
  }

  public static supportsKind(
    type: CallAndSmsProviderType,
    kind: TwilioMessageKind,
  ): boolean {
    return kind === TwilioMessageKind.SMS
      ? CallAndSmsProviderTypes.supportsSms(type)
      : CallAndSmsProviderTypes.supportsCall(type);
  }

  public static getAllowedUses(
    type: CallAndSmsProviderType,
  ): ReadonlyArray<TwilioConfigUse> {
    return CALL_AND_SMS_PROVIDER_CATALOG[type].allowedUses;
  }

  public static getDefaultUse(type: CallAndSmsProviderType): TwilioConfigUse {
    return CALL_AND_SMS_PROVIDER_CATALOG[type].defaultUse;
  }

  public static isUseAllowedForProvider(
    type: CallAndSmsProviderType,
    use: TwilioConfigUse,
  ): boolean {
    return CALL_AND_SMS_PROVIDER_CATALOG[type].allowedUses.includes(use);
  }

  public static getUseIncompatibleError(
    type: CallAndSmsProviderType,
    use: TwilioConfigUse,
  ): string | null {
    if (CallAndSmsProviderTypes.isUseAllowedForProvider(type, use)) {
      return null;
    }

    const capabilities: CallAndSmsProviderCapabilities =
      CALL_AND_SMS_PROVIDER_CATALOG[type];

    if (!capabilities.supportsCall) {
      return `${capabilities.label} supports SMS only and cannot be configured for "${use}".`;
    }

    if (!capabilities.supportsSms) {
      return `${capabilities.label} supports voice calls only and cannot be configured for "${use}".`;
    }

    return `${capabilities.label} cannot be configured for "${use}".`;
  }

  public static getProviderTypeError(
    value: unknown,
    options?: {
      fieldTitle?: string | undefined;
      channel?: TwilioMessageKind | undefined;
    },
  ): string | null {
    if (value === undefined || value === null) {
      return null;
    }

    const title: string = options?.fieldTitle || "Provider Type";
    const allowed: ReadonlyArray<CallAndSmsProviderType> =
      options?.channel === TwilioMessageKind.SMS
        ? SMS_CAPABLE_PROVIDER_TYPES
        : options?.channel === TwilioMessageKind.Call
          ? CALL_CAPABLE_PROVIDER_TYPES
          : CALL_AND_SMS_PROVIDER_TYPES;

    if (
      typeof value === "string" &&
      (allowed as ReadonlyArray<string>).includes(value)
    ) {
      return null;
    }

    const choices: string = allowed
      .map((item: CallAndSmsProviderType) => {
        return `"${item}"`;
      })
      .join(", ");

    if (
      typeof value === "string" &&
      CallAndSmsProviderTypes.isProviderType(value) &&
      options?.channel
    ) {
      const channelWord: string =
        options.channel === TwilioMessageKind.SMS ? "SMS" : "voice calls";
      return `${title}: "${value}" does not support ${channelWord}. Choose one of: ${choices}.`;
    }

    return typeof value === "string"
      ? `${title} must be one of ${choices}, not "${refusedValue(value)}".`
      : `${title} must be one of ${choices}.`;
  }
}
