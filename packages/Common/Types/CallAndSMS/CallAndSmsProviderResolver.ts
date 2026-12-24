import { TwilioMessageKind } from "../../Utils/Project/TwilioAccount";
import CallAndSmsProviders from "./CallAndSmsProvider";
import CallAndSmsProviderTypes, {
  CallAndSmsProviderType,
} from "./CallAndSmsProviderType";

/*
 * What the server's SMS go out through, or its calls, as its saved settings
 * say: the provider chosen for that one of the two, else what was chosen for
 * both before they were chosen apart (callAndSmsProvider). The server reads
 * the settings the same way (rust/crates/ou-notifications/src/
 * telephony_config/server.rs), unless an environment variable names another.
 */

export interface GlobalCallAndSmsProviderColumns {
  callAndSmsProvider?: unknown;
  smsProvider?: unknown;
  callProvider?: unknown;
}

export default class CallAndSmsProviderResolver {
  // The provider chosen for that one of the two alone, where one was.
  public static getProviderOfItsOwn(
    config: GlobalCallAndSmsProviderColumns | null | undefined,
    kind: TwilioMessageKind,
  ): CallAndSmsProviderType | null {
    const chosen: unknown =
      kind === TwilioMessageKind.SMS
        ? config?.smsProvider
        : config?.callProvider;

    return CallAndSmsProviderTypes.isProviderType(chosen) &&
      CallAndSmsProviderTypes.supportsKind(chosen, kind)
      ? chosen
      : null;
  }

  public static resolveGlobalProvider(
    config: GlobalCallAndSmsProviderColumns | null | undefined,
    kind: TwilioMessageKind,
  ): CallAndSmsProviderType {
    const ofBoth: CallAndSmsProviderType = CallAndSmsProviders.isGateway(
      config?.callAndSmsProvider,
    )
      ? CallAndSmsProviderType.Gateway
      : CallAndSmsProviderType.Twilio;

    return this.getProviderOfItsOwn(config, kind) || ofBoth;
  }
}
