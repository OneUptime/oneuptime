import { describe, expect, test } from "@jest/globals";
import {
  CallAndSmsProviderFieldSpec,
  extractInitialProviderFormValues,
  getCallProviderCardOptions,
  getChangedProviderSecrets,
  getProviderFieldSpecs,
  getProviderSummaryText,
  getProvidersByCategory,
  getSmsProviderCardOptions,
  isProviderMoved,
  splitProviderFormValues,
} from "../../../../UI/Components/CallAndSMS/CallAndSmsProviderFormFields";
import { CallAndSmsProviderType } from "../../../../Types/CallAndSMS/CallAndSmsProviderType";
import { TwilioMessageKind } from "../../../../Utils/Project/TwilioAccount";
import { CardSelectOption } from "../../../../UI/Components/CardSelect/CardSelect";
import { removeStoredFieldName } from "../../../../Utils/SavedCredentials";

describe("CallAndSmsProviderFormFields", () => {
  test("SMS card options exclude voice-only providers and Call card options exclude SMS-only providers", () => {
    const smsValues: Array<string> = getSmsProviderCardOptions().map(
      (o: CardSelectOption): string => {
        return o.value;
      },
    );
    const callValues: Array<string> = getCallProviderCardOptions().map(
      (o: CardSelectOption): string => {
        return o.value;
      },
    );

    expect(smsValues).toContain(CallAndSmsProviderType.Smpp);
    expect(smsValues).toContain(CallAndSmsProviderType.Snpp);
    expect(smsValues).toContain(CallAndSmsProviderType.AmazonSns);
    expect(smsValues).not.toContain(CallAndSmsProviderType.SipVoiceGateway);

    expect(callValues).toContain(CallAndSmsProviderType.SipVoiceGateway);
    expect(callValues).toContain(CallAndSmsProviderType.Telnyx);
    expect(callValues).not.toContain(CallAndSmsProviderType.Smpp);
    expect(callValues).not.toContain(CallAndSmsProviderType.Snpp);
    expect(callValues).not.toContain(CallAndSmsProviderType.AmazonSns);
  });

  test("groups cloud CPaaS and self-hosted/air-gapped providers cleanly", () => {
    const smsGrouped: {
      cloud: Array<CallAndSmsProviderType>;
      selfHosted: Array<CallAndSmsProviderType>;
    } = getProvidersByCategory(TwilioMessageKind.SMS);

    expect(smsGrouped.cloud).toContain(
      CallAndSmsProviderType.AwsEndUserMessaging,
    );
    expect(smsGrouped.selfHosted).toContain(CallAndSmsProviderType.Smpp);
    expect(smsGrouped.selfHosted).toContain(
      CallAndSmsProviderType.HttpTemplate,
    );

    const callNoTwilio: {
      cloud: Array<CallAndSmsProviderType>;
      selfHosted: Array<CallAndSmsProviderType>;
    } = getProvidersByCategory(TwilioMessageKind.Call, {
      excludeTwilio: true,
    });

    expect(callNoTwilio.cloud).not.toContain(CallAndSmsProviderType.Twilio);
    expect(callNoTwilio.selfHosted).toContain(
      CallAndSmsProviderType.SipVoiceGateway,
    );
  });

  test("filters provider field specs by channel", () => {
    const telnyxSmsKeys: Array<string> = getProviderFieldSpecs(
      CallAndSmsProviderType.Telnyx,
      TwilioMessageKind.SMS,
    ).map((f: CallAndSmsProviderFieldSpec): string => {
      return f.key;
    });
    const telnyxCallKeys: Array<string> = getProviderFieldSpecs(
      CallAndSmsProviderType.Telnyx,
      TwilioMessageKind.Call,
    ).map((f: CallAndSmsProviderFieldSpec): string => {
      return f.key;
    });

    expect(telnyxSmsKeys).toContain("messagingProfileId");
    expect(telnyxSmsKeys).not.toContain("connectionId");
    expect(telnyxCallKeys).toContain("connectionId");
    expect(telnyxCallKeys).not.toContain("messagingProfileId");
  });

  test("splitProviderFormValues separates non-secret config from secrets and parses numbers/booleans", () => {
    const split: {
      providerConfig: Record<string, unknown>;
      providerSecrets: Record<string, unknown>;
    } = splitProviderFormValues(CallAndSmsProviderType.Smpp, {
      host: " smsc.internal ",
      port: "2775",
      systemId: "oneuptime",
      password: "secret-password",
      fromNumber: "+14155550100",
      useTls: true,
    });

    expect(split.providerConfig).toEqual({
      host: "smsc.internal",
      port: 2775,
      systemId: "oneuptime",
      fromNumber: "+14155550100",
      useTls: true,
    });
    expect(split.providerSecrets).toEqual({
      password: "secret-password",
    });
  });

  test("extractInitialProviderFormValues never reads secret keys and getProviderSummaryText formats host:port", () => {
    const initial: Record<string, string | number | boolean> =
      extractInitialProviderFormValues(CallAndSmsProviderType.Smpp, {
        host: "smsc.internal",
        port: 2775,
        password: "should-not-leak-if-present",
      });

    expect(initial).toEqual({
      host: "smsc.internal",
      port: 2775,
    });
    expect(
      getProviderSummaryText(CallAndSmsProviderType.Smpp, {
        host: "smsc.internal",
        port: 2775,
        fromNumber: "+14155550100",
      }),
    ).toBe("+14155550100 · smsc.internal:2775");
  });

  test("HttpTemplate token-exchange fields stay folded behind advanced/showIf and route oauth2ClientSecret to secrets", () => {
    const specs: Array<CallAndSmsProviderFieldSpec> = getProviderFieldSpecs(
      CallAndSmsProviderType.HttpTemplate,
    );

    const tokenAuthModeField: CallAndSmsProviderFieldSpec | undefined =
      specs.find((s: CallAndSmsProviderFieldSpec): boolean => {
        return s.key === "tokenAuthMode";
      });
    const clientSecretField: CallAndSmsProviderFieldSpec | undefined =
      specs.find((s: CallAndSmsProviderFieldSpec): boolean => {
        return s.key === "oauth2ClientSecret";
      });
    const bodyTemplateField: CallAndSmsProviderFieldSpec | undefined =
      specs.find((s: CallAndSmsProviderFieldSpec): boolean => {
        return s.key === "tokenBodyTemplate";
      });

    expect(tokenAuthModeField?.advanced).toBe(true);
    expect(clientSecretField?.isSecret).toBe(true);
    expect(clientSecretField?.showIf?.({ tokenAuthMode: "none" })).toBe(false);
    expect(
      clientSecretField?.showIf?.({
        tokenAuthMode: "oauth2-client-credentials",
      }),
    ).toBe(true);
    expect(
      bodyTemplateField?.showIf?.({
        tokenAuthMode: "oauth2-client-credentials",
      }),
    ).toBe(false);
    expect(bodyTemplateField?.showIf?.({ tokenAuthMode: "custom-login" })).toBe(
      true,
    );

    const split: {
      providerConfig: Record<string, unknown>;
      providerSecrets: Record<string, unknown>;
    } = splitProviderFormValues(CallAndSmsProviderType.HttpTemplate, {
      url: "https://sms.internal/send",
      tokenAuthMode: "oauth2-client-credentials",
      tokenUrl: "https://idp.internal/token",
      oauth2ClientId: "oneuptime-sms",
      oauth2ClientSecret: "super-secret-client",
      oauth2Scope: "sms:send",
    });

    expect(split.providerConfig["tokenUrl"]).toBe("https://idp.internal/token");
    expect(split.providerConfig["oauth2ClientId"]).toBe("oneuptime-sms");
    expect(split.providerConfig["oauth2ClientSecret"]).toBeUndefined();
    expect(split.providerSecrets["oauth2ClientSecret"]).toBe(
      "super-secret-client",
    );

    const initial: Record<string, string | number | boolean> =
      extractInitialProviderFormValues(CallAndSmsProviderType.HttpTemplate, {
        url: "https://sms.internal/send",
        tokenAuthMode: "oauth2-client-credentials",
        tokenUrl: "https://idp.internal/token",
        oauth2ClientSecret: "should-never-leak",
      });

    expect(initial["tokenAuthMode"]).toBe("oauth2-client-credentials");
    expect(initial["oauth2ClientSecret"]).toBeUndefined();
  });
});

/*
 * A saved credential is sent only to the address it was entered for (#18850):
 * the server refuses an edit that would send it to another one.
 */
describe("an edit of a provider's saved settings", () => {
  const URL: string = "https://sms.example.com/api/messages";
  const ELSEWHERE: string = "https://sms-2.example.com/api/messages";
  const TEMPLATE: CallAndSmsProviderType = CallAndSmsProviderType.HttpTemplate;

  type Values = Record<string, string | number | boolean | undefined>;

  function secretsAt(url: string, values: Values = {}): unknown {
    return getChangedProviderSecrets({
      providerType: TEMPLATE,
      savedConfig: { preset: "Custom", url: URL },
      values: { preset: "Custom", url, ...values },
    });
  }

  test("is another address by what the provider is reached at, however it is spelled", () => {
    const isMoved: (url: string) => boolean = (url: string): boolean => {
      return isProviderMoved({
        providerType: TEMPLATE,
        savedConfig: { url: URL },
        values: { url, bodyTemplate: "{{message}}" },
      });
    };

    expect(isMoved(URL)).toBe(false);
    expect(isMoved("https://SMS.example.com/api/messages/")).toBe(false);
    expect(isMoved(ELSEWHERE)).toBe(true);
    // One that is added has no saved address.
    expect(
      isProviderMoved({ providerType: TEMPLATE, values: { url: URL } }),
    ).toBe(false);
  });

  test("a gateway's signing secret is not sent to it, and is kept", () => {
    expect(
      isProviderMoved({
        providerType: CallAndSmsProviderType.Gateway,
        savedConfig: { url: URL },
        values: { url: ELSEWHERE },
      }),
    ).toBe(false);
  });

  test("at the saved address only what is typed in is sent", () => {
    expect(secretsAt(URL)).toEqual({});
    expect(secretsAt(URL, { password: "p" })).toEqual({ password: "p" });
    expect(
      secretsAt(URL, { [removeStoredFieldName("authToken")]: true }),
    ).toEqual({});
  });

  test("at another one, what is removed or not asked for there is taken away", () => {
    const hidden: Record<string, null> = secretsAt(ELSEWHERE) as Record<
      string,
      null
    >;

    // Asked for, so they stay with the form until they are answered.
    expect(hidden).not.toHaveProperty("authToken");
    expect(hidden).not.toHaveProperty("password");
    // Its token sign-in is off: the form does not ask for the client secret.
    expect(hidden).toHaveProperty("oauth2ClientSecret", null);

    expect(
      secretsAt(ELSEWHERE, {
        authToken: "t",
        [removeStoredFieldName("password")]: true,
      }),
    ).toEqual({ ...hidden, authToken: "t", password: null });
  });
});
