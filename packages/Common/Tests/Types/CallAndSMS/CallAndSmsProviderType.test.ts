import { describe, expect, test } from "@jest/globals";
import CallAndSmsProviderTypes, {
  AIR_GAPPED_PROVIDER_TYPES,
  CALL_AND_SMS_PROVIDER_CATALOG,
  CALL_AND_SMS_PROVIDER_TYPES,
  CALL_CAPABLE_PROVIDER_TYPES,
  CallAndSmsProviderType,
  DEFAULT_CALL_AND_SMS_PROVIDER_TYPE,
  INCOMING_CALL_CAPABLE_PROVIDER_TYPES,
  SMS_CAPABLE_PROVIDER_TYPES,
} from "../../../Types/CallAndSMS/CallAndSmsProviderType";
import { TwilioConfigUse } from "../../../Types/CallAndSMS/TwilioConfigUse";
import { TwilioMessageKind } from "../../../Utils/Project/TwilioAccount";

describe("CallAndSmsProviderType catalog and helpers", () => {
  test("lists all 13 providers and defaults to Twilio", () => {
    expect(CALL_AND_SMS_PROVIDER_TYPES).toHaveLength(13);
    expect(DEFAULT_CALL_AND_SMS_PROVIDER_TYPE).toBe(
      CallAndSmsProviderType.Twilio,
    );

    for (const type of CALL_AND_SMS_PROVIDER_TYPES) {
      expect(CALL_AND_SMS_PROVIDER_CATALOG[type].type).toBe(type);
      expect(CALL_AND_SMS_PROVIDER_CATALOG[type].label.length).toBeGreaterThan(
        0,
      );
    }
  });

  test("accurately separates SMS-capable, Call-capable, Incoming-Call-capable, and Air-Gapped providers", () => {
    expect(SMS_CAPABLE_PROVIDER_TYPES).toContain(CallAndSmsProviderType.Smpp);
    expect(SMS_CAPABLE_PROVIDER_TYPES).toContain(CallAndSmsProviderType.Snpp);
    expect(SMS_CAPABLE_PROVIDER_TYPES).toContain(
      CallAndSmsProviderType.AmazonSns,
    );
    expect(SMS_CAPABLE_PROVIDER_TYPES).not.toContain(
      CallAndSmsProviderType.SipVoiceGateway,
    );

    expect(CALL_CAPABLE_PROVIDER_TYPES).toContain(
      CallAndSmsProviderType.SipVoiceGateway,
    );
    expect(CALL_CAPABLE_PROVIDER_TYPES).not.toContain(
      CallAndSmsProviderType.Smpp,
    );
    expect(CALL_CAPABLE_PROVIDER_TYPES).not.toContain(
      CallAndSmsProviderType.Snpp,
    );
    expect(CALL_CAPABLE_PROVIDER_TYPES).not.toContain(
      CallAndSmsProviderType.AmazonSns,
    );

    expect(INCOMING_CALL_CAPABLE_PROVIDER_TYPES).toEqual([
      CallAndSmsProviderType.Twilio,
      CallAndSmsProviderType.Telnyx,
      CallAndSmsProviderType.Vonage,
      CallAndSmsProviderType.Plivo,
      CallAndSmsProviderType.SipVoiceGateway,
    ]);

    expect(AIR_GAPPED_PROVIDER_TYPES).toEqual([
      CallAndSmsProviderType.Gateway,
      CallAndSmsProviderType.HttpTemplate,
      CallAndSmsProviderType.Smpp,
      CallAndSmsProviderType.Snpp,
      CallAndSmsProviderType.SipVoiceGateway,
    ]);
  });

  test("isProviderType accepts valid enum strings and refuses invalid/prototype values", () => {
    for (const type of CALL_AND_SMS_PROVIDER_TYPES) {
      expect(CallAndSmsProviderTypes.isProviderType(type)).toBe(true);
      expect(CallAndSmsProviderTypes.toProviderType(type)).toBe(type);
    }

    for (const bad of [
      "",
      "twilio",
      "SMPP ",
      "__proto__",
      "constructor",
      null,
      undefined,
      42,
      {},
      [],
    ]) {
      expect(CallAndSmsProviderTypes.isProviderType(bad)).toBe(false);
      expect(CallAndSmsProviderTypes.toProviderType(bad)).toBe(
        CallAndSmsProviderType.Twilio,
      );
    }
  });

  test("validates TwilioConfigUse compatibility against provider capabilities", () => {
    expect(
      CallAndSmsProviderTypes.isUseAllowedForProvider(
        CallAndSmsProviderType.Smpp,
        TwilioConfigUse.SmsOnly,
      ),
    ).toBe(true);
    expect(
      CallAndSmsProviderTypes.getUseIncompatibleError(
        CallAndSmsProviderType.Smpp,
        TwilioConfigUse.CallsOnly,
      ),
    ).toContain("supports SMS only");
    expect(
      CallAndSmsProviderTypes.getUseIncompatibleError(
        CallAndSmsProviderType.SipVoiceGateway,
        TwilioConfigUse.SmsOnly,
      ),
    ).toContain("supports voice calls only");
    expect(
      CallAndSmsProviderTypes.getUseIncompatibleError(
        CallAndSmsProviderType.Telnyx,
        TwilioConfigUse.CallsAndSms,
      ),
    ).toBeNull();
  });

  test("getProviderTypeError enforces channel capability when channel is specified", () => {
    expect(
      CallAndSmsProviderTypes.getProviderTypeError(undefined, {
        channel: TwilioMessageKind.SMS,
      }),
    ).toBeNull();
    expect(
      CallAndSmsProviderTypes.getProviderTypeError(
        CallAndSmsProviderType.Smpp,
        {
          fieldTitle: "SMS Provider",
          channel: TwilioMessageKind.SMS,
        },
      ),
    ).toBeNull();
    expect(
      CallAndSmsProviderTypes.getProviderTypeError(
        CallAndSmsProviderType.Smpp,
        {
          fieldTitle: "Call Provider",
          channel: TwilioMessageKind.Call,
        },
      ),
    ).toContain("does not support voice calls");
    expect(
      CallAndSmsProviderTypes.getProviderTypeError(
        CallAndSmsProviderType.SipVoiceGateway,
        {
          fieldTitle: "SMS Provider",
          channel: TwilioMessageKind.SMS,
        },
      ),
    ).toContain("does not support SMS");
    expect(
      CallAndSmsProviderTypes.getProviderTypeError("NotAProvider", {
        fieldTitle: "SMS Provider",
      }),
    ).toContain('not "NotAProvider"');
  });
});
