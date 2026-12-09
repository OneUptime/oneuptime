import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import { IOutboundCallProvider } from "./IOutboundCallProvider";

export default class OutboundCallProviderRegistry {
  private static readonly providers: Map<
    CallAndSmsProviderType,
    IOutboundCallProvider
  > = new Map();

  public static register(provider: IOutboundCallProvider): void {
    OutboundCallProviderRegistry.providers.set(provider.providerType, provider);
  }

  public static unregister(providerType: CallAndSmsProviderType): void {
    OutboundCallProviderRegistry.providers.delete(providerType);
  }

  public static get(
    providerType: CallAndSmsProviderType,
  ): IOutboundCallProvider | undefined {
    return OutboundCallProviderRegistry.providers.get(providerType);
  }

  public static has(providerType: CallAndSmsProviderType): boolean {
    return OutboundCallProviderRegistry.providers.has(providerType);
  }

  public static listRegistered(): Array<CallAndSmsProviderType> {
    return Array.from(OutboundCallProviderRegistry.providers.keys());
  }

  public static clear(): void {
    OutboundCallProviderRegistry.providers.clear();
  }
}
