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
  const { SMS, Call } = TwilioMessageKind;

  test("falls back to legacy callAndSmsProvider when smsProvider/callProvider are unset", () => {
    for (const kind of [SMS, Call]) {
      for (const [chosen, provider] of [
        [CallAndSmsProvider.Twilio, CallAndSmsProviderType.Twilio],
        [CallAndSmsProvider.Gateway, CallAndSmsProviderType.Gateway],
        [undefined, CallAndSmsProviderType.Twilio],
      ]) {
        expect(
          CallAndSmsProviderResolver.resolveGlobalProvider(
            { callAndSmsProvider: chosen },
            kind,
          ),
        ).toBe(provider);
      }

      expect(CallAndSmsProviderResolver.resolveGlobalProvider(null, kind)).toBe(
        CallAndSmsProviderType.Twilio,
      );
    }
  });

  test("supports mix-and-match: independent SMS provider and Call provider", () => {
    const row: GlobalCallAndSmsProviderColumns = {
      callAndSmsProvider: CallAndSmsProvider.Gateway,
      smsProvider: CallAndSmsProviderType.Smpp,
      callProvider: CallAndSmsProviderType.SipVoiceGateway,
    };

    expect(CallAndSmsProviderResolver.resolveGlobalProvider(row, SMS)).toBe(
      CallAndSmsProviderType.Smpp,
    );
    expect(CallAndSmsProviderResolver.resolveGlobalProvider(row, Call)).toBe(
      CallAndSmsProviderType.SipVoiceGateway,
    );
  });

  test("a provider that makes no calls is not the one of calls", () => {
    const row: GlobalCallAndSmsProviderColumns = {
      callAndSmsProvider: CallAndSmsProvider.Gateway,
      callProvider: CallAndSmsProviderType.Smpp,
    };

    expect(CallAndSmsProviderResolver.resolveGlobalProvider(row, Call)).toBe(
      CallAndSmsProviderType.Gateway,
    );
    expect(CallAndSmsProviderResolver.getProviderOfItsOwn(row, Call)).toBe(
      null,
    );
  });

  test("tells a provider of SMS alone, or of calls alone, from the one of both", () => {
    const row: GlobalCallAndSmsProviderColumns = {
      callAndSmsProvider: CallAndSmsProvider.Gateway,
      smsProvider: CallAndSmsProviderType.Twilio,
      callProvider: null,
    };

    expect(CallAndSmsProviderResolver.getProviderOfItsOwn(row, SMS)).toBe(
      CallAndSmsProviderType.Twilio,
    );
    expect(CallAndSmsProviderResolver.getProviderOfItsOwn(row, Call)).toBe(
      null,
    );
    expect(CallAndSmsProviderResolver.getProviderOfItsOwn(null, SMS)).toBe(
      null,
    );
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
