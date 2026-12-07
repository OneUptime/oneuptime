import GatewaySmsProvider from "./GatewaySmsProvider";
import GatewayOutboundCallProvider from "./GatewayOutboundCallProvider";
import HttpTemplateSmsProvider from "./HttpTemplate/HttpTemplateSmsProvider";
import HttpTemplateCallProvider from "./HttpTemplate/HttpTemplateCallProvider";
import SmppSmsProvider from "./Smpp/SmppSmsProvider";
import SnppSmsProvider from "./Snpp/SnppSmsProvider";
import AwsEndUserMessagingSmsProvider from "./Aws/AwsEndUserMessagingSmsProvider";
import AwsEndUserMessagingCallProvider from "./Aws/AwsEndUserMessagingCallProvider";
import AmazonSnsSmsProvider from "./Aws/AmazonSnsSmsProvider";
import TelnyxSmsProvider from "./Telnyx/TelnyxSmsProvider";
import TelnyxOutboundCallProvider from "./Telnyx/TelnyxOutboundCallProvider";
import TelnyxCallProvider from "./Telnyx/TelnyxCallProvider";
import VonageSmsProvider from "./Vonage/VonageSmsProvider";
import VonageOutboundCallProvider from "./Vonage/VonageOutboundCallProvider";
import VonageCallProvider from "./Vonage/VonageCallProvider";
import PlivoSmsProvider from "./Plivo/PlivoSmsProvider";
import PlivoOutboundCallProvider from "./Plivo/PlivoOutboundCallProvider";
import PlivoCallProvider from "./Plivo/PlivoCallProvider";
import AzureAcsSmsProvider from "./AzureAcs/AzureAcsSmsProvider";
import AzureAcsCallProvider from "./AzureAcs/AzureAcsCallProvider";
import SinchSmsProvider from "./Sinch/SinchSmsProvider";
import SinchCallProvider from "./Sinch/SinchCallProvider";
import SipVoiceGatewayCallProvider from "./SipVoiceGateway/SipVoiceGatewayCallProvider";
import SipVoiceGatewayIncomingCallProvider from "./SipVoiceGateway/SipVoiceGatewayIncomingCallProvider";
import CallProviderFactory, {
  IncomingCallProviderBuilder,
} from "./CallProviderFactory";
import SmsProviderRegistry from "./SmsProviderRegistry";
import OutboundCallProviderRegistry from "./OutboundCallProviderRegistry";
import { ISmsProvider } from "./ISmsProvider";
import { IOutboundCallProvider } from "./IOutboundCallProvider";
import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import { ICallProvider } from "Common/Types/Call/CallProvider";

let registered: boolean = false;

function registerSmsIfMissing(provider: ISmsProvider): void {
  if (!SmsProviderRegistry.has(provider.providerType)) {
    SmsProviderRegistry.register(provider);
  }
}

function registerCallIfMissing(provider: IOutboundCallProvider): void {
  if (!OutboundCallProviderRegistry.has(provider.providerType)) {
    OutboundCallProviderRegistry.register(provider);
  }
}

function registerIncomingIfMissing(
  providerType: CallAndSmsProviderType,
  builder: IncomingCallProviderBuilder,
): void {
  if (!CallProviderFactory.hasIncomingProvider(providerType)) {
    CallProviderFactory.registerIncomingProvider(providerType, builder);
  }
}

export function ensureDefaultCallAndSmsProvidersRegistered(): void {
  if (registered) {
    return;
  }

  registered = true;

  registerSmsIfMissing(GatewaySmsProvider);
  registerSmsIfMissing(HttpTemplateSmsProvider);
  registerSmsIfMissing(SmppSmsProvider);
  registerSmsIfMissing(SnppSmsProvider);
  registerSmsIfMissing(AwsEndUserMessagingSmsProvider);
  registerSmsIfMissing(AmazonSnsSmsProvider);
  registerSmsIfMissing(TelnyxSmsProvider);
  registerSmsIfMissing(VonageSmsProvider);
  registerSmsIfMissing(PlivoSmsProvider);
  registerSmsIfMissing(AzureAcsSmsProvider);
  registerSmsIfMissing(SinchSmsProvider);

  registerCallIfMissing(GatewayOutboundCallProvider);
  registerCallIfMissing(HttpTemplateCallProvider);
  registerCallIfMissing(AwsEndUserMessagingCallProvider);
  registerCallIfMissing(TelnyxOutboundCallProvider);
  registerCallIfMissing(VonageOutboundCallProvider);
  registerCallIfMissing(PlivoOutboundCallProvider);
  registerCallIfMissing(AzureAcsCallProvider);
  registerCallIfMissing(SinchCallProvider);
  registerCallIfMissing(SipVoiceGatewayCallProvider);

  registerIncomingIfMissing(
    CallAndSmsProviderType.Telnyx,
    (config: ResolvedCallAndSmsProviderConfig): ICallProvider => {
      return new TelnyxCallProvider(config);
    },
  );
  registerIncomingIfMissing(
    CallAndSmsProviderType.Vonage,
    (config: ResolvedCallAndSmsProviderConfig): ICallProvider => {
      return new VonageCallProvider(config);
    },
  );
  registerIncomingIfMissing(
    CallAndSmsProviderType.Plivo,
    (config: ResolvedCallAndSmsProviderConfig): ICallProvider => {
      return new PlivoCallProvider(config);
    },
  );
  registerIncomingIfMissing(
    CallAndSmsProviderType.SipVoiceGateway,
    (config: ResolvedCallAndSmsProviderConfig): ICallProvider => {
      return new SipVoiceGatewayIncomingCallProvider(config);
    },
  );
}
