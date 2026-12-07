import GatewaySmsProvider from "./GatewaySmsProvider";
import GatewayOutboundCallProvider from "./GatewayOutboundCallProvider";
import SmsProviderRegistry from "./SmsProviderRegistry";
import OutboundCallProviderRegistry from "./OutboundCallProviderRegistry";

let registered: boolean = false;

export function ensureDefaultCallAndSmsProvidersRegistered(): void {
  if (registered) {
    return;
  }

  registered = true;

  SmsProviderRegistry.register(GatewaySmsProvider);
  OutboundCallProviderRegistry.register(GatewayOutboundCallProvider);
}
