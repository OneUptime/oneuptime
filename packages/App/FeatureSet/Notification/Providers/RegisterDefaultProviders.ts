import GatewaySmsProvider from "./GatewaySmsProvider";
import GatewayOutboundCallProvider from "./GatewayOutboundCallProvider";
import HttpTemplateSmsProvider from "./HttpTemplate/HttpTemplateSmsProvider";
import HttpTemplateCallProvider from "./HttpTemplate/HttpTemplateCallProvider";
import SmppSmsProvider from "./Smpp/SmppSmsProvider";
import SnppSmsProvider from "./Snpp/SnppSmsProvider";
import AwsEndUserMessagingSmsProvider from "./Aws/AwsEndUserMessagingSmsProvider";
import AwsEndUserMessagingCallProvider from "./Aws/AwsEndUserMessagingCallProvider";
import AmazonSnsSmsProvider from "./Aws/AmazonSnsSmsProvider";
import SmsProviderRegistry from "./SmsProviderRegistry";
import OutboundCallProviderRegistry from "./OutboundCallProviderRegistry";
import { ISmsProvider } from "./ISmsProvider";
import { IOutboundCallProvider } from "./IOutboundCallProvider";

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

  registerCallIfMissing(GatewayOutboundCallProvider);
  registerCallIfMissing(HttpTemplateCallProvider);
  registerCallIfMissing(AwsEndUserMessagingCallProvider);
}
