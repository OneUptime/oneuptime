import { JSONObject } from "../JSON";
import { TwilioMessageKind } from "../../Utils/Project/TwilioAccount";
import CallAndSmsProviders, {
  CallAndSmsGateway,
  CallAndSmsProvider,
} from "./CallAndSmsProvider";
import {
  ResolvedCallAndSmsProviderConfig,
  validateProviderConfiguration,
} from "./CallAndSmsProviderConfig";
import CallAndSmsProviderTypes, {
  CallAndSmsProviderType,
} from "./CallAndSmsProviderType";
import {
  extractProviderBucket,
  parseProviderSecretsJSON,
} from "./ProviderSecretMerge";
import TwilioConfigUses, { TwilioConfigUse } from "./TwilioConfigUse";

/*
 * RESOLVES THE SERVER'S ACTIVE SMS PROVIDER AND CALL PROVIDER INDEPENDENTLY.
 *
 * Backwards compatibility:
 * - An installation that only set the legacy `callAndSmsProvider` ("Twilio" or
 *   "Gateway") with `smsProvider` and `callProvider` unset keeps sending both
 *   SMS and calls through that legacy selection.
 * - Setting `smsProvider` overrides ONLY SMS; setting `callProvider` overrides
 *   ONLY voice calls (mix and match!).
 * - When the active provider for a channel is `Gateway`, its URL/secret are
 *   read from the channel's own config/secrets bucket first, falling back to
 *   the legacy `callAndSmsGatewayUrl` / `callAndSmsGatewaySecret` columns.
 *
 * Pure, with no Node or browser APIs.
 */

export interface GlobalCallAndSmsProviderColumns {
  callAndSmsProvider?: unknown;
  callAndSmsGatewayUrl?: unknown;
  callAndSmsGatewaySecret?: unknown;
  smsProvider?: unknown;
  callProvider?: unknown;
  smsProviderConfig?: unknown;
  smsProviderSecrets?: unknown;
  callProviderConfig?: unknown;
  callProviderSecrets?: unknown;
}

export interface GlobalProviderSettings {
  providerType: CallAndSmsProviderType;
  providerConfig: JSONObject;
  providerSecrets: JSONObject;
  gateway: CallAndSmsGateway | null;
}

export default class CallAndSmsProviderResolver {
  public static resolveLegacyProvider(
    config: GlobalCallAndSmsProviderColumns | null | undefined,
  ): CallAndSmsProviderType {
    const legacy: CallAndSmsProvider = CallAndSmsProviders.getProvider(
      config?.callAndSmsProvider,
    );

    return legacy === CallAndSmsProvider.Gateway
      ? CallAndSmsProviderType.Gateway
      : CallAndSmsProviderType.Twilio;
  }

  public static resolveGlobalProvider(
    config: GlobalCallAndSmsProviderColumns | null | undefined,
    kind: TwilioMessageKind,
  ): CallAndSmsProviderType {
    const explicit: unknown =
      kind === TwilioMessageKind.SMS
        ? config?.smsProvider
        : config?.callProvider;

    if (
      CallAndSmsProviderTypes.isProviderType(explicit) &&
      CallAndSmsProviderTypes.supportsKind(explicit, kind)
    ) {
      return explicit;
    }

    return CallAndSmsProviderResolver.resolveLegacyProvider(config);
  }

  public static resolveGlobalSmsProvider(
    config: GlobalCallAndSmsProviderColumns | null | undefined,
  ): CallAndSmsProviderType {
    return CallAndSmsProviderResolver.resolveGlobalProvider(
      config,
      TwilioMessageKind.SMS,
    );
  }

  public static resolveGlobalCallProvider(
    config: GlobalCallAndSmsProviderColumns | null | undefined,
  ): CallAndSmsProviderType {
    return CallAndSmsProviderResolver.resolveGlobalProvider(
      config,
      TwilioMessageKind.Call,
    );
  }

  /*
   * Extracts the active provider's non-secret config and decrypted secrets for
   * a given channel from GlobalConfig. Falls back cleanly to the other channel's
   * saved bucket if the operator picked the same provider for both channels and
   * only entered credentials once, and to legacy gateway columns for Gateway.
   */
  public static getGlobalProviderSettings(
    config: GlobalCallAndSmsProviderColumns | null | undefined,
    kind: TwilioMessageKind,
  ): GlobalProviderSettings {
    const providerType: CallAndSmsProviderType =
      CallAndSmsProviderResolver.resolveGlobalProvider(config, kind);

    const primaryConfigRaw: unknown =
      kind === TwilioMessageKind.SMS
        ? config?.smsProviderConfig
        : config?.callProviderConfig;
    const primarySecretsRaw: unknown =
      kind === TwilioMessageKind.SMS
        ? config?.smsProviderSecrets
        : config?.callProviderSecrets;

    const fallbackConfigRaw: unknown =
      kind === TwilioMessageKind.SMS
        ? config?.callProviderConfig
        : config?.smsProviderConfig;
    const fallbackSecretsRaw: unknown =
      kind === TwilioMessageKind.SMS
        ? config?.callProviderSecrets
        : config?.smsProviderSecrets;

    let providerConfig: JSONObject = extractProviderBucket(
      primaryConfigRaw,
      providerType,
    );
    let providerSecrets: JSONObject = extractProviderBucket(
      primarySecretsRaw,
      providerType,
    );

    if (Object.keys(providerConfig).length === 0) {
      const otherConfig: JSONObject = extractProviderBucket(
        fallbackConfigRaw,
        providerType,
      );

      if (Object.keys(otherConfig).length > 0) {
        providerConfig = otherConfig;
      }
    }

    if (Object.keys(providerSecrets).length === 0) {
      const otherSecrets: JSONObject = extractProviderBucket(
        fallbackSecretsRaw,
        providerType,
      );

      if (Object.keys(otherSecrets).length > 0) {
        providerSecrets = otherSecrets;
      }
    }

    let gateway: CallAndSmsGateway | null = null;

    if (providerType === CallAndSmsProviderType.Gateway) {
      const channelUrl: string =
        typeof providerConfig["url"] === "string"
          ? providerConfig["url"].trim()
          : "";
      const channelSecret: string =
        typeof providerSecrets["secret"] === "string"
          ? providerSecrets["secret"]
          : "";

      if (channelUrl) {
        gateway = {
          url: channelUrl,
          secret: channelSecret,
          ...(providerConfig["enableStatusCallback"] === true
            ? { enableStatusCallback: true }
            : {}),
        };
      } else {
        const legacyUrl: string =
          typeof config?.callAndSmsGatewayUrl === "string"
            ? config.callAndSmsGatewayUrl.trim()
            : "";

        if (legacyUrl) {
          gateway = {
            url: legacyUrl,
            secret:
              typeof config?.callAndSmsGatewaySecret === "string"
                ? config.callAndSmsGatewaySecret
                : "",
            ...(providerConfig["enableStatusCallback"] === true
              ? { enableStatusCallback: true }
              : {}),
          };
          providerConfig = { ...providerConfig, url: legacyUrl };
          if (gateway.secret) {
            providerSecrets = { ...providerSecrets, secret: gateway.secret };
          }
        }
      }
    }

    return {
      providerType,
      providerConfig,
      providerSecrets,
      gateway,
    };
  }

  /*
   * Resolves a non-Twilio global channel configuration into a
   * ResolvedCallAndSmsProviderConfig ready to send, or null if not configured.
   * For Twilio, callers continue using ServerTwilioConfig (env + DB).
   */
  public static resolveGlobalNonTwilioConfig(
    config: GlobalCallAndSmsProviderColumns | null | undefined,
    kind: TwilioMessageKind,
  ): ResolvedCallAndSmsProviderConfig | null {
    const settings: GlobalProviderSettings =
      CallAndSmsProviderResolver.getGlobalProviderSettings(config, kind);

    if (settings.providerType === CallAndSmsProviderType.Twilio) {
      return null;
    }

    if (settings.providerType === CallAndSmsProviderType.Gateway) {
      if (!settings.gateway) {
        return null;
      }

      return {
        providerType: CallAndSmsProviderType.Gateway,
        gateway: settings.gateway,
        providerConfig: settings.providerConfig,
        providerSecrets: settings.providerSecrets,
      };
    }

    const validationError: string | null = validateProviderConfiguration({
      providerType: settings.providerType,
      config: settings.providerConfig,
      secrets: settings.providerSecrets,
      scope: "global",
      kind,
      requireCredentials: true,
    });

    if (validationError) {
      return null;
    }

    return {
      providerType: settings.providerType,
      providerConfig: settings.providerConfig,
      providerSecrets: settings.providerSecrets,
      callVoice:
        typeof settings.providerConfig["callVoice"] === "string"
          ? settings.providerConfig["callVoice"]
          : undefined,
    };
  }

  /*
   * Resolves a non-Twilio ProjectCallSMSConfig-like object (e.g. a StatusPage's
   * callSmsConfig loaded with PROJECT_TWILIO_CONFIG_SELECT) into a
   * ResolvedCallAndSmsProviderConfig. Returns undefined for Twilio configs or
   * configs not enabled for the requested channel.
   */
  public static resolveProjectNonTwilioConfig(
    projectConfig:
      | {
          id?: { toString(): string } | null | undefined;
          _id?: string | null | undefined;
          providerType?: unknown;
          usedFor?: unknown;
          providerConfig?: unknown;
          providerSecrets?: unknown;
        }
      | null
      | undefined,
    kind?: TwilioMessageKind | undefined,
  ): ResolvedCallAndSmsProviderConfig | undefined {
    if (!projectConfig) {
      return undefined;
    }

    const providerType: CallAndSmsProviderType =
      CallAndSmsProviderTypes.toProviderType(projectConfig.providerType);

    if (providerType === CallAndSmsProviderType.Twilio) {
      return undefined;
    }

    const use: TwilioConfigUse = TwilioConfigUses.getUse(projectConfig.usedFor);

    if (kind) {
      if (!CallAndSmsProviderTypes.supportsKind(providerType, kind)) {
        return undefined;
      }

      if (kind === TwilioMessageKind.SMS && !TwilioConfigUses.sendsSms(use)) {
        return undefined;
      }

      if (
        kind === TwilioMessageKind.Call &&
        !TwilioConfigUses.makesCalls(use)
      ) {
        return undefined;
      }
    }

    const config: JSONObject =
      projectConfig.providerConfig &&
      typeof projectConfig.providerConfig === "object" &&
      !Array.isArray(projectConfig.providerConfig)
        ? { ...(projectConfig.providerConfig as JSONObject) }
        : {};
    const secrets: JSONObject = parseProviderSecretsJSON(
      projectConfig.providerSecrets,
    );

    const validationError: string | null = validateProviderConfiguration({
      providerType,
      config,
      secrets,
      scope: "project",
      kind,
      requireCredentials: true,
    });

    if (validationError) {
      return undefined;
    }

    const configId: string | undefined =
      projectConfig.id?.toString() || projectConfig._id || undefined;

    const resolved: ResolvedCallAndSmsProviderConfig = {
      providerType,
      configId,
      use,
      providerConfig: config,
      providerSecrets: secrets,
      callVoice:
        typeof config["callVoice"] === "string"
          ? config["callVoice"]
          : undefined,
    };

    if (providerType === CallAndSmsProviderType.Gateway) {
      const url: string =
        typeof config["url"] === "string" ? config["url"].trim() : "";

      if (!url) {
        return undefined;
      }

      resolved.gateway = {
        url,
        secret: typeof secrets["secret"] === "string" ? secrets["secret"] : "",
        ...(config["enableStatusCallback"] === true
          ? { enableStatusCallback: true }
          : {}),
      };
    }

    return resolved;
  }

  public static toCustomProviderOption(
    projectConfig:
      | {
          id?: { toString(): string } | null | undefined;
          _id?: string | null | undefined;
          providerType?: unknown;
          usedFor?: unknown;
          providerConfig?: unknown;
          providerSecrets?: unknown;
        }
      | null
      | undefined,
    kind?: TwilioMessageKind | undefined,
  ): { customProviderConfig?: ResolvedCallAndSmsProviderConfig | undefined } {
    const resolved: ResolvedCallAndSmsProviderConfig | undefined =
      CallAndSmsProviderResolver.resolveProjectNonTwilioConfig(
        projectConfig,
        kind,
      );

    return resolved ? { customProviderConfig: resolved } : {};
  }
}
