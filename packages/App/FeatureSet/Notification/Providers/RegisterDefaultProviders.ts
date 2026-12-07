import GatewaySmsProvider from "./GatewaySmsProvider";
import GatewayOutboundCallProvider from "./GatewayOutboundCallProvider";
import HttpTemplateSmsProvider from "./HttpTemplate/HttpTemplateSmsProvider";
import HttpTemplateCallProvider from "./HttpTemplate/HttpTemplateCallProvider";
import SmsProviderRegistry from "./SmsProviderRegistry";
import OutboundCallProviderRegistry from "./OutboundCallProviderRegistry";

let registered: boolean = false;

export function ensureDefaultCallAndSmsProvidersRegistered(): void {
  if (registered) {
    return;
  }

  registered = true;

  SmsProviderRegistry.register(GatewaySmsProvider);
  SmsProviderRegistry.register(HttpTemplateSmsProvider);

  OutboundCallProviderRegistry.register(GatewayOutboundCallProvider);
  OutboundCallProviderRegistry.register(HttpTemplateCallProvider);
}
