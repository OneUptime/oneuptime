import { ICallProvider } from "Common/Types/Call/CallProvider";
import CallProviderType from "Common/Types/Call/CallProviderType";
import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import TwilioCallProvider from "./TwilioCallProvider";
import { ensureDefaultCallAndSmsProvidersRegistered } from "./RegisterDefaultProviders";
import { getTwilioConfig, CallProvider } from "../Config";
import TwilioConfig from "Common/Types/CallAndSMS/TwilioConfig";
import BadDataException from "Common/Types/Exception/BadDataException";
import { TwilioMessageKind } from "Common/Utils/Project/TwilioAccount";

export type IncomingCallProviderBuilder = (
  config: ResolvedCallAndSmsProviderConfig,
) => ICallProvider;

export default class CallProviderFactory {
  private static instance: ICallProvider | null = null;
  private static currentProviderType: CallProviderType | null = null;
  private static readonly customBuilders: Map<
    CallAndSmsProviderType,
    IncomingCallProviderBuilder
  > = new Map();

  public static registerIncomingProvider(
    providerType: CallAndSmsProviderType,
    builder: IncomingCallProviderBuilder,
  ): void {
    this.customBuilders.set(providerType, builder);
  }

  public static hasIncomingProvider(
    providerType: CallAndSmsProviderType,
  ): boolean {
    return this.customBuilders.has(providerType);
  }

  public static getProviderForResolvedConfig(
    resolvedConfig: ResolvedCallAndSmsProviderConfig,
  ): ICallProvider {
    if (resolvedConfig.providerType === CallAndSmsProviderType.Twilio) {
      if (!resolvedConfig.twilioConfig) {
        throw new BadDataException("Twilio configuration not found.");
      }

      return new TwilioCallProvider(resolvedConfig.twilioConfig);
    }

    if (!this.customBuilders.has(resolvedConfig.providerType)) {
      ensureDefaultCallAndSmsProvidersRegistered();
    }

    const builder: IncomingCallProviderBuilder | undefined =
      this.customBuilders.get(resolvedConfig.providerType);

    if (!builder) {
      throw new BadDataException(
        `Incoming call provider "${resolvedConfig.providerType}" is not registered.`,
      );
    }

    return builder(resolvedConfig);
  }

  // Get a provider with the global configuration (cached)
  public static async getProvider(): Promise<ICallProvider> {
    const providerType: CallProviderType = this.getProviderType();

    // Return cached instance if provider type hasn't changed
    if (this.instance && this.currentProviderType === providerType) {
      return this.instance;
    }

    switch (providerType) {
      case CallProviderType.Twilio: {
        // The server's account, when it makes calls: this provider handles calls.
        const twilioConfig: TwilioConfig | null = await getTwilioConfig(
          TwilioMessageKind.Call,
        );

        if (!twilioConfig) {
          throw new BadDataException(
            "Twilio configuration not found. Please configure Twilio in Admin Dashboard.",
          );
        }

        this.instance = new TwilioCallProvider(twilioConfig);
        this.currentProviderType = providerType;
        break;
      }
      default:
        throw new BadDataException(`Unknown call provider: ${providerType}`);
    }

    return this.instance;
  }

  /*
   * Get a provider with a custom configuration (not cached)
   * Used when a project has its own Twilio configuration
   */
  public static getProviderWithConfig(
    customConfig: TwilioConfig,
  ): ICallProvider {
    const providerType: CallProviderType = this.getProviderType();

    switch (providerType) {
      case CallProviderType.Twilio: {
        /*
         * Create a new provider instance with the custom config
         * This is not cached since it's project-specific
         */
        return new TwilioCallProvider(customConfig);
      }
      default:
        throw new BadDataException(`Unknown call provider: ${providerType}`);
    }
  }

  // Get a provider, using custom config if provided, otherwise global config
  public static async getProviderWithOptionalConfig(
    customConfig?: TwilioConfig,
  ): Promise<ICallProvider> {
    if (customConfig) {
      return this.getProviderWithConfig(customConfig);
    }
    return this.getProvider();
  }

  public static getProviderType(): CallProviderType {
    switch (CallProvider.toLowerCase()) {
      case "twilio":
        return CallProviderType.Twilio;
      default:
        return CallProviderType.Twilio;
    }
  }

  // Method to reset the cached instance (useful for testing or config changes)
  public static resetProvider(): void {
    this.instance = null;
    this.currentProviderType = null;
  }

  public static clearRegisteredIncomingProviders(): void {
    this.customBuilders.clear();
  }
}
