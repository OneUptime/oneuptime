import { describe, expect, test } from "@jest/globals";
import CallAndSmsConfigJSON from "../../../Types/CallAndSMS/CallAndSmsConfigJSON";
import { CallAndSmsProvider } from "../../../Types/CallAndSMS/CallAndSmsProvider";
import { ResolvedCallAndSmsProviderConfig } from "../../../Types/CallAndSMS/CallAndSmsProviderConfig";
import CallAndSmsProviderResolver, {
  GlobalCallAndSmsProviderColumns,
} from "../../../Types/CallAndSMS/CallAndSmsProviderResolver";
import { CallAndSmsProviderType } from "../../../Types/CallAndSMS/CallAndSmsProviderType";
import { TwilioConfigUse } from "../../../Types/CallAndSMS/TwilioConfigUse";
import { JSONObject } from "../../../Types/JSON";
import Phone from "../../../Types/Phone";
import { TwilioMessageKind } from "../../../Utils/Project/TwilioAccount";

describe("CallAndSmsProviderResolver (mix-and-match & legacy fallback)", () => {
  test("falls back to legacy callAndSmsProvider when smsProvider/callProvider are unset", () => {
    expect(
      CallAndSmsProviderResolver.resolveGlobalSmsProvider({
        callAndSmsProvider: CallAndSmsProvider.Twilio,
      }),
    ).toBe(CallAndSmsProviderType.Twilio);

    expect(
      CallAndSmsProviderResolver.resolveGlobalCallProvider({
        callAndSmsProvider: CallAndSmsProvider.Gateway,
      }),
    ).toBe(CallAndSmsProviderType.Gateway);
  });

  test("supports mix-and-match: independent SMS provider and Call provider", () => {
    const row: GlobalCallAndSmsProviderColumns = {
      callAndSmsProvider: CallAndSmsProvider.Twilio,
      smsProvider: CallAndSmsProviderType.Smpp,
      callProvider: CallAndSmsProviderType.SipVoiceGateway,
      smsProviderConfig: {
        SMPP: { host: "smsc.corp.local", port: 2775, systemId: "ou" },
      },
      smsProviderSecrets: JSON.stringify({
        SMPP: { password: "smpp-secret-value" },
      }),
      callProviderConfig: {
        "SIP Voice Gateway": { gatewayUrl: "http://sip-gw.local:3200" },
      },
      callProviderSecrets: JSON.stringify({
        "SIP Voice Gateway": { gatewaySecret: "sip-secret-value" },
      }),
    };

    expect(CallAndSmsProviderResolver.resolveGlobalSmsProvider(row)).toBe(
      CallAndSmsProviderType.Smpp,
    );
    expect(CallAndSmsProviderResolver.resolveGlobalCallProvider(row)).toBe(
      CallAndSmsProviderType.SipVoiceGateway,
    );

    const resolvedSms: ResolvedCallAndSmsProviderConfig | null =
      CallAndSmsProviderResolver.resolveGlobalNonTwilioConfig(
        row,
        TwilioMessageKind.SMS,
      );
    expect(resolvedSms?.providerType).toBe(CallAndSmsProviderType.Smpp);
    expect(resolvedSms?.providerConfig?.["host"]).toBe("smsc.corp.local");
    expect(resolvedSms?.providerSecrets?.["password"]).toBe(
      "smpp-secret-value",
    );

    const resolvedCall: ResolvedCallAndSmsProviderConfig | null =
      CallAndSmsProviderResolver.resolveGlobalNonTwilioConfig(
        row,
        TwilioMessageKind.Call,
      );
    expect(resolvedCall?.providerType).toBe(
      CallAndSmsProviderType.SipVoiceGateway,
    );
    expect(resolvedCall?.providerConfig?.["gatewayUrl"]).toBe(
      "http://sip-gw.local:3200",
    );
  });

  test("falls back to legacy gateway URL/secret when Gateway is active", () => {
    const row: GlobalCallAndSmsProviderColumns = {
      callAndSmsProvider: CallAndSmsProvider.Gateway,
      callAndSmsGatewayUrl: "https://gw.internal/hook",
      callAndSmsGatewaySecret: "top-secret",
    };

    const resolved: ResolvedCallAndSmsProviderConfig | null =
      CallAndSmsProviderResolver.resolveGlobalNonTwilioConfig(
        row,
        TwilioMessageKind.SMS,
      );

    expect(resolved?.providerType).toBe(CallAndSmsProviderType.Gateway);
    expect(resolved?.gateway).toEqual({
      url: "https://gw.internal/hook",
      secret: "top-secret",
    });
  });

  test("CallAndSmsConfigJSON round-trips Twilio and non-Twilio resolved configs", () => {
    const twilioResolved: ResolvedCallAndSmsProviderConfig = {
      providerType: CallAndSmsProviderType.Twilio,
      configId: "cfg-1",
      use: TwilioConfigUse.CallsAndSms,
      twilioConfig: {
        accountSid: "AC123",
        authToken: "tok123",
        primaryPhoneNumber: new Phone("+15551234567"),
        secondaryPhoneNumbers: [new Phone("+15557654321")],
      },
      callVoice: "Polly.Joanna-Neural",
    };

    const json: JSONObject | undefined =
      CallAndSmsConfigJSON.toJSON(twilioResolved);
    const decoded: ResolvedCallAndSmsProviderConfig | undefined =
      CallAndSmsConfigJSON.fromJSON(json);

    expect(decoded?.providerType).toBe(CallAndSmsProviderType.Twilio);
    expect(decoded?.configId).toBe("cfg-1");
    expect(decoded?.twilioConfig?.accountSid).toBe("AC123");
    expect(decoded?.twilioConfig?.primaryPhoneNumber?.toString()).toBe(
      "+15551234567",
    );

    const smppResolved: ResolvedCallAndSmsProviderConfig = {
      providerType: CallAndSmsProviderType.Smpp,
      configId: "cfg-2",
      use: TwilioConfigUse.SmsOnly,
      providerConfig: { host: "smsc.local", port: 2775, systemId: "ou" },
      providerSecrets: { password: "secret" },
    };

    const decodedSmpp: ResolvedCallAndSmsProviderConfig | undefined =
      CallAndSmsConfigJSON.fromJSON(CallAndSmsConfigJSON.toJSON(smppResolved));
    expect(decodedSmpp).toEqual(smppResolved);
  });
});
