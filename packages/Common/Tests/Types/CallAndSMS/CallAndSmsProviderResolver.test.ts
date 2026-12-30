import { describe, expect, test } from "@jest/globals";
import { CallAndSmsProvider } from "../../../Types/CallAndSMS/CallAndSmsProvider";
import CallAndSmsProviderResolver, {
  GlobalCallAndSmsProviderColumns,
} from "../../../Types/CallAndSMS/CallAndSmsProviderResolver";
import { CallAndSmsProviderType } from "../../../Types/CallAndSMS/CallAndSmsProviderType";
import { TwilioMessageKind } from "../../../Utils/Project/TwilioAccount";

describe("CallAndSmsProviderResolver (mix-and-match & legacy fallback)", () => {
  const { SMS, Call } = TwilioMessageKind;

  test("falls back to legacy callAndSmsProvider when smsProvider/callProvider are unset", () => {
    for (const kind of [SMS, Call]) {
      for (const [chosen, provider] of [
        [CallAndSmsProvider.Twilio, CallAndSmsProviderType.Twilio],
        [CallAndSmsProvider.Gateway, CallAndSmsProviderType.Gateway],
        [undefined, CallAndSmsProviderType.Twilio],
        [null, CallAndSmsProviderType.Twilio],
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
});
