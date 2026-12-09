import { describe, expect, test } from "@jest/globals";
import ServerCallAndSmsEnvironment, {
  ServerCallAndSmsEnvironmentReading,
  ServerCallAndSmsEnvironmentVariable,
  parseProviderTypeEnvValue,
} from "../../../Types/CallAndSMS/ServerCallAndSmsEnvironment";
import { CallAndSmsProviderType } from "../../../Types/CallAndSMS/CallAndSmsProviderType";

describe("ServerCallAndSmsEnvironment", () => {
  test("parses canonical enum names and kebab/snake-case aliases", () => {
    expect(parseProviderTypeEnvValue("Twilio")).toBe(
      CallAndSmsProviderType.Twilio,
    );
    expect(parseProviderTypeEnvValue("smpp")).toBe(CallAndSmsProviderType.Smpp);
    expect(parseProviderTypeEnvValue("aws-end-user-messaging")).toBe(
      CallAndSmsProviderType.AwsEndUserMessaging,
    );
    expect(parseProviderTypeEnvValue("sip-voice-gateway")).toBe(
      CallAndSmsProviderType.SipVoiceGateway,
    );
    expect(parseProviderTypeEnvValue("http_template")).toBe(
      CallAndSmsProviderType.HttpTemplate,
    );
    expect(parseProviderTypeEnvValue("smseagle")).toBe(
      CallAndSmsProviderType.HttpTemplate,
    );
    expect(parseProviderTypeEnvValue("nexmo")).toBe(
      CallAndSmsProviderType.Vonage,
    );
    expect(parseProviderTypeEnvValue("unknown-provider")).toBeNull();
    expect(parseProviderTypeEnvValue("")).toBeNull();
  });

  test("resolves mix-and-match SMS (SMPP) and Call (SIP Voice Gateway) independently from environment", () => {
    const reading: ServerCallAndSmsEnvironmentReading =
      ServerCallAndSmsEnvironment.read({
        [ServerCallAndSmsEnvironmentVariable.SmsProvider]: "smpp",
        [ServerCallAndSmsEnvironmentVariable.SmsProviderConfigJson]:
          JSON.stringify({
            host: "smsc.internal",
            port: 2775,
            systemId: "oneuptime",
            fromNumber: "+14155550100",
          }),
        [ServerCallAndSmsEnvironmentVariable.SmsProviderSecretsJson]:
          JSON.stringify({
            password: "super-secret-smpp-pass",
          }),
        [ServerCallAndSmsEnvironmentVariable.CallProvider]: "sip-voice-gateway",
        [ServerCallAndSmsEnvironmentVariable.CallProviderConfigJson]:
          JSON.stringify({
            gatewayUrl: "http://sip-voice-gateway:3500",
            callerId: "+14155550101",
          }),
        [ServerCallAndSmsEnvironmentVariable.CallProviderSecretsJson]:
          JSON.stringify({
            sharedSecret: "a".repeat(32),
          }),
      });

    expect(reading.sms.isSet).toBe(true);
    expect(reading.sms.problems).toEqual([]);
    expect(reading.sms.providerType).toBe(CallAndSmsProviderType.Smpp);
    expect(reading.sms.resolved?.providerConfig?.["host"]).toBe(
      "smsc.internal",
    );

    expect(reading.call.isSet).toBe(true);
    expect(reading.call.problems).toEqual([]);
    expect(reading.call.providerType).toBe(
      CallAndSmsProviderType.SipVoiceGateway,
    );
    expect(reading.call.resolved?.providerConfig?.["gatewayUrl"]).toBe(
      "http://sip-voice-gateway:3500",
    );
  });

  test("rejects channel-incompatible providers cleanly", () => {
    const reading: ServerCallAndSmsEnvironmentReading =
      ServerCallAndSmsEnvironment.read({
        [ServerCallAndSmsEnvironmentVariable.SmsProvider]: "sip-voice-gateway",
        [ServerCallAndSmsEnvironmentVariable.CallProvider]: "smpp",
      });

    expect(reading.sms.resolved).toBeNull();
    expect(reading.sms.problems[0]).toContain("does not support SMS");

    expect(reading.call.resolved).toBeNull();
    expect(reading.call.problems[0]).toContain("does not support Call");
  });

  test("reports invalid JSON by variable name without repeating secret contents", () => {
    const secretMarker: string = "TOP_SECRET_VALUE_99999";
    const reading: ServerCallAndSmsEnvironmentReading =
      ServerCallAndSmsEnvironment.read({
        [ServerCallAndSmsEnvironmentVariable.SmsProvider]: "telnyx",
        [ServerCallAndSmsEnvironmentVariable.SmsProviderConfigJson]:
          JSON.stringify({ fromNumber: "+14155550100" }),
        [ServerCallAndSmsEnvironmentVariable.SmsProviderSecretsJson]: `{bad json ${secretMarker}`,
      });

    expect(reading.sms.resolved).toBeNull();
    expect(reading.sms.problems[0]).toContain(
      ServerCallAndSmsEnvironmentVariable.SmsProviderSecretsJson,
    );
    expect(reading.sms.problems[0]).not.toContain(secretMarker);
  });

  test("resolves Gateway with enableStatusCallback from environment", () => {
    const reading: ServerCallAndSmsEnvironmentReading =
      ServerCallAndSmsEnvironment.read({
        [ServerCallAndSmsEnvironmentVariable.SmsProvider]: "gateway",
        [ServerCallAndSmsEnvironmentVariable.SmsProviderConfigJson]:
          JSON.stringify({
            url: "https://gw.internal/sms",
            enableStatusCallback: true,
          }),
        [ServerCallAndSmsEnvironmentVariable.SmsProviderSecretsJson]:
          JSON.stringify({ secret: "s".repeat(32) }),
      });

    expect(reading.sms.problems).toEqual([]);
    expect(reading.sms.resolved?.gateway).toEqual({
      url: "https://gw.internal/sms",
      secret: "s".repeat(32),
      enableStatusCallback: true,
    });
  });
});
