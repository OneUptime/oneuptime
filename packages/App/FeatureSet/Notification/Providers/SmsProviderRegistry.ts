import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import { ISmsProvider } from "./ISmsProvider";

export default class SmsProviderRegistry {
  private static readonly providers: Map<CallAndSmsProviderType, ISmsProvider> =
    new Map();

  public static register(provider: ISmsProvider): void {
    SmsProviderRegistry.providers.set(provider.providerType, provider);
  }

  public static unregister(providerType: CallAndSmsProviderType): void {
    SmsProviderRegistry.providers.delete(providerType);
  }

  public static get(
    providerType: CallAndSmsProviderType,
  ): ISmsProvider | undefined {
    return SmsProviderRegistry.providers.get(providerType);
  }

  public static has(providerType: CallAndSmsProviderType): boolean {
    return SmsProviderRegistry.providers.has(providerType);
  }

  public static listRegistered(): Array<CallAndSmsProviderType> {
    return Array.from(SmsProviderRegistry.providers.keys());
  }

  public static clear(): void {
    SmsProviderRegistry.providers.clear();
  }
}
