import { JSONObject } from "../JSON";
import { ResolvedCallAndSmsProviderConfig } from "./CallAndSmsProviderConfig";
import CallAndSmsProviderTypes, {
  CallAndSmsProviderType,
} from "./CallAndSmsProviderType";
import TwilioConfig from "./TwilioConfig";
import TwilioConfigJSON from "./TwilioConfigJSON";
import TwilioConfigUses from "./TwilioConfigUse";

/*
 * WIRE SERIALIZER FOR ANY RESOLVED SMS / CALL PROVIDER CONFIG.
 *
 * Passed between Common/Server/Services/{Sms,Call}Service and Notification's
 * /sms/send and /call/make-call routes (alongside the legacy customTwilioConfig
 * field so older callers and tests continue working unchanged).
 *
 * Pure, with no Node or browser APIs.
 */
export default class CallAndSmsConfigJSON {
  public static toJSON(
    config: ResolvedCallAndSmsProviderConfig | undefined,
  ): JSONObject | undefined {
    if (!config) {
      return undefined;
    }

    const result: JSONObject = {
      providerType: config.providerType,
    };

    if (config.configId) {
      result["configId"] = config.configId;
    }

    if (config.use) {
      result["use"] = config.use;
    }

    if (config.twilioConfig) {
      const serializedTwilio: JSONObject | undefined = TwilioConfigJSON.toJSON(
        config.twilioConfig,
      );

      if (serializedTwilio) {
        result["twilioConfig"] = serializedTwilio;
      }
    }

    if (config.gateway) {
      result["gateway"] = {
        url: config.gateway.url,
        secret: config.gateway.secret,
        ...(config.gateway.enableStatusCallback === true
          ? { enableStatusCallback: true }
          : {}),
      };
    }

    if (config.providerConfig) {
      result["providerConfig"] = config.providerConfig;
    }

    if (config.providerSecrets) {
      result["providerSecrets"] = config.providerSecrets;
    }

    if (config.callVoice) {
      result["callVoice"] = config.callVoice;
    }

    return result;
  }

  public static fromJSON(
    raw: unknown,
  ): ResolvedCallAndSmsProviderConfig | undefined {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return undefined;
    }

    const obj: JSONObject = raw as JSONObject;

    if (!CallAndSmsProviderTypes.isProviderType(obj["providerType"])) {
      return undefined;
    }

    const providerType: CallAndSmsProviderType = obj["providerType"];
    const result: ResolvedCallAndSmsProviderConfig = {
      providerType,
    };

    if (typeof obj["configId"] === "string" && obj["configId"].trim()) {
      result.configId = obj["configId"].trim();
    }

    if (TwilioConfigUses.isUse(obj["use"])) {
      result.use = obj["use"];
    }

    if (obj["twilioConfig"]) {
      const twilioConfig: TwilioConfig | undefined = TwilioConfigJSON.fromJSON(
        obj["twilioConfig"],
      );

      if (twilioConfig) {
        result.twilioConfig = twilioConfig;
      }
    }

    if (
      obj["gateway"] &&
      typeof obj["gateway"] === "object" &&
      !Array.isArray(obj["gateway"])
    ) {
      const gw: JSONObject = obj["gateway"] as JSONObject;

      if (typeof gw["url"] === "string" && gw["url"].trim()) {
        result.gateway = {
          url: gw["url"].trim(),
          secret: typeof gw["secret"] === "string" ? gw["secret"] : "",
          ...(gw["enableStatusCallback"] === true
            ? { enableStatusCallback: true }
            : {}),
        };
      }
    }

    if (
      obj["providerConfig"] &&
      typeof obj["providerConfig"] === "object" &&
      !Array.isArray(obj["providerConfig"])
    ) {
      result.providerConfig = obj["providerConfig"] as JSONObject;
    }

    if (
      obj["providerSecrets"] &&
      typeof obj["providerSecrets"] === "object" &&
      !Array.isArray(obj["providerSecrets"])
    ) {
      result.providerSecrets = obj["providerSecrets"] as JSONObject;
    }

    if (typeof obj["callVoice"] === "string" && obj["callVoice"].trim()) {
      result.callVoice = obj["callVoice"].trim();
    }

    return result;
  }
}
