import { describe, expect, test } from "@jest/globals";
import {
  DialStatusData,
  ICallProvider,
  IncomingCallData,
  OwnedPhoneNumber,
  PurchasedPhoneNumber,
  WebhookRequest,
} from "Common/Types/Call/CallProvider";
import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import CallProviderFactory from "../../FeatureSet/Notification/Providers/CallProviderFactory";
import { ensureDefaultCallAndSmsProvidersRegistered } from "../../FeatureSet/Notification/Providers/RegisterDefaultProviders";
import { signSipVoiceGatewayPayload } from "../../FeatureSet/Notification/Providers/SipVoiceGateway/SipVoiceGatewayCallProvider";
import SipVoiceGatewayIncomingCallProvider from "../../FeatureSet/Notification/Providers/SipVoiceGateway/SipVoiceGatewayIncomingCallProvider";

function buildConfig(
  overrides?: Partial<ResolvedCallAndSmsProviderConfig>,
): ResolvedCallAndSmsProviderConfig {
  return {
    providerType: CallAndSmsProviderType.SipVoiceGateway,
    providerConfig: {
      gatewayUrl: "http://sip-voice-gateway:3500",
      callerId: "+14155550100",
      inboundPhoneNumbers: "+14155550100, +14155550101",
      voice: "en-US",
    },
    providerSecrets: {
      sharedSecret: "sip-inbound-secret-42",
    },
    ...overrides,
  };
}

function buildWebhookRequest(
  body: JSONObject,
  signature?: string,
): WebhookRequest {
  const rawBody: string = JSON.stringify(body);
  const headers: Record<string, string | undefined> = {
    "content-type": "application/json",
    ...(signature ? { "x-oneuptime-signature": signature } : {}),
  };

  return Object.assign(
    {
      body,
      headers,
      originalUrl: "/notification/incoming-call/voice",
      url: "/voice",
      protocol: "http",
      get: (name: string): string | undefined => {
        return headers[name.toLowerCase()];
      },
    },
    { rawBody },
  );
}

describe("SipVoiceGatewayIncomingCallProvider (Air-Gapped Incoming Call Policies)", () => {
  test("registers SipVoiceGateway in CallProviderFactory and returns application/json", () => {
    ensureDefaultCallAndSmsProvidersRegistered();
    expect(
      CallProviderFactory.hasIncomingProvider(
        CallAndSmsProviderType.SipVoiceGateway,
      ),
    ).toBe(true);

    const provider: ICallProvider =
      CallProviderFactory.getProviderForResolvedConfig(buildConfig());
    expect(provider.getResponseContentType?.()).toBe("application/json");
    expect(provider.getGreetingLanguage("de")).toBe("de");
    expect(provider.getGreetingLanguage(null)).toBe("en-US");
  });

  test("lists and assigns configured on-premises SIP DIDs and rejects cloud number purchase", async () => {
    const provider: SipVoiceGatewayIncomingCallProvider =
      new SipVoiceGatewayIncomingCallProvider(buildConfig());

    const owned: Array<OwnedPhoneNumber> = await provider.listOwnedNumbers();
    expect(owned).toHaveLength(2);
    expect(owned[0]).toEqual({
      phoneNumberId: "sip:+14155550100",
      phoneNumber: "+14155550100",
      friendlyName: "+14155550100 (On-Prem SIP)",
      voiceUrl: "http://sip-voice-gateway:3500",
    });
    expect(owned[1]!.phoneNumber).toBe("+14155550101");

    const assigned: PurchasedPhoneNumber = await provider.assignExistingNumber(
      "sip:+14155550101",
      "https://oneuptime.internal/notification/incoming-call/voice",
    );
    expect(assigned).toEqual({
      phoneNumberId: "sip:+14155550101",
      phoneNumber: "+14155550101",
    });

    await expect(
      provider.searchAvailableNumbers({ countryCode: "US" }),
    ).rejects.toThrow(BadDataException);
    await expect(
      provider.purchaseNumber("+14155550102", "https://example.internal"),
    ).rejects.toThrow(BadDataException);
  });

  test("generates JSON action arrays for greeting, dial, escalation, and hangup", () => {
    const provider: SipVoiceGatewayIncomingCallProvider =
      new SipVoiceGatewayIncomingCallProvider(buildConfig());

    expect(
      JSON.parse(provider.generateGreetingResponse("Welcome", "fr")),
    ).toEqual([{ action: "say", text: "Welcome", language: "fr" }]);

    expect(
      JSON.parse(
        provider.generateDialResponse({
          toPhoneNumber: "+15550001001",
          fromPhoneNumber: "+14155550100",
          timeoutSeconds: 25,
          statusCallbackUrl: "http://app/dial-status/1/2",
        }),
      ),
    ).toEqual([
      {
        action: "dial",
        to: "+15550001001",
        from: "+14155550100",
        timeoutSeconds: 25,
        statusCallbackUrl: "http://app/dial-status/1/2",
      },
    ]);

    expect(
      JSON.parse(
        provider.generateEscalationResponse(
          "Trying next engineer",
          {
            toPhoneNumber: "+15550001002",
            fromPhoneNumber: "+14155550100",
            timeoutSeconds: 30,
            statusCallbackUrl: "http://app/dial-status/1/3",
          },
          "de",
        ),
      ),
    ).toEqual([
      { action: "say", text: "Trying next engineer", language: "de" },
      {
        action: "dial",
        to: "+15550001002",
        from: "+14155550100",
        timeoutSeconds: 30,
        statusCallbackUrl: "http://app/dial-status/1/3",
      },
    ]);

    expect(JSON.parse(provider.generateHangupResponse())).toEqual([
      { action: "hangup" },
    ]);
    expect(
      JSON.parse(provider.generateHangupResponse("No one answered", "en-US")),
    ).toEqual([
      { action: "say", text: "No one answered", language: "en-US" },
      { action: "hangup" },
    ]);
  });

  test("parses incoming call and dial-status webhooks and validates HMAC-SHA256 signatures", () => {
    const provider: SipVoiceGatewayIncomingCallProvider =
      new SipVoiceGatewayIncomingCallProvider(buildConfig());

    const voiceBody: JSONObject = {
      callId: "sip-call-100@wazo.local",
      from: "+19991234567",
      to: "+14155550100",
    };
    const validSig: string = signSipVoiceGatewayPayload(
      JSON.stringify(voiceBody),
      "sip-inbound-secret-42",
    );

    const validReq: WebhookRequest = buildWebhookRequest(voiceBody, validSig);
    expect(provider.validateWebhookSignature(validReq, validSig)).toBe(true);
    expect(provider.validateWebhookSignature(validReq, "sha256=bad")).toBe(
      false,
    );

    const parsedIncoming: IncomingCallData =
      provider.parseIncomingCallWebhook(validReq);
    expect(parsedIncoming).toEqual({
      callId: "sip-call-100@wazo.local",
      callerPhoneNumber: "+19991234567",
      calledPhoneNumber: "+14155550100",
    });

    const dialCompleted: DialStatusData = provider.parseDialStatusWebhook(
      buildWebhookRequest({
        callId: "sip-call-100@wazo.local",
        status: "completed",
        duration: 45,
        callerHungUp: false,
      }),
    );
    expect(dialCompleted).toEqual({
      callId: "sip-call-100@wazo.local",
      dialStatus: "completed",
      dialDurationSeconds: 45,
      callerHungUp: false,
    });

    const dialCanceled: DialStatusData = provider.parseDialStatusWebhook(
      buildWebhookRequest({
        callId: "sip-call-100@wazo.local",
        status: "canceled",
        duration: 0,
        callerHungUp: true,
      }),
    );
    expect(dialCanceled.dialStatus).toBe("canceled");
    expect(dialCanceled.callerHungUp).toBe(true);

    const dialBusy: DialStatusData = provider.parseDialStatusWebhook(
      buildWebhookRequest({
        callId: "sip-call-100@wazo.local",
        status: "busy",
      }),
    );
    expect(dialBusy.dialStatus).toBe("busy");
  });
});
