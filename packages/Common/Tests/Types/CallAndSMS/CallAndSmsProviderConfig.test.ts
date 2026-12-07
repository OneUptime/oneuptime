import { describe, expect, test } from "@jest/globals";
import {
  extractProviderOutboundUrls,
  validateProviderConfiguration,
} from "../../../Types/CallAndSMS/CallAndSmsProviderConfig";
import { CallAndSmsProviderType } from "../../../Types/CallAndSMS/CallAndSmsProviderType";
import { TwilioMessageKind } from "../../../Utils/Project/TwilioAccount";

describe("CallAndSmsProviderConfig validation", () => {
  test("validates SMPP config and port bounds", () => {
    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.Smpp,
        config: { host: "smsc.internal", port: 2775, systemId: "oneuptime" },
        secrets: { password: "secret" },
        scope: "global",
        kind: TwilioMessageKind.SMS,
      }),
    ).toBeNull();

    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.Smpp,
        config: { host: "smsc.internal", port: 99999, systemId: "oneuptime" },
        secrets: { password: "secret" },
        scope: "global",
        kind: TwilioMessageKind.SMS,
      }),
    ).toContain("Port");

    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.Smpp,
        config: { host: "smsc.internal", systemId: "oneuptime" },
        secrets: { password: "secret" },
        scope: "global",
        kind: TwilioMessageKind.Call,
      }),
    ).toContain("does not support voice calls");
  });

  test("validates SNPP pager config", () => {
    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.Snpp,
        config: { host: "pager.hospital.local", port: 444 },
        scope: "project",
        kind: TwilioMessageKind.SMS,
      }),
    ).toBeNull();

    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.Snpp,
        config: {},
        scope: "project",
        kind: TwilioMessageKind.SMS,
      }),
    ).toContain("Host is required");
  });

  test("validates HTTP Template presets and auth combinations", () => {
    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.HttpTemplate,
        config: {
          preset: "smseagle",
          url: "http://192.168.1.50/api/v2/messages/sms",
          authType: "CustomHeader",
          authHeaderName: "access-token",
        },
        secrets: { authToken: "token-123" },
        scope: "global",
        kind: TwilioMessageKind.SMS,
      }),
    ).toBeNull();

    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.HttpTemplate,
        config: {
          url: "ftp://bad.example.com",
        },
        scope: "global",
        kind: TwilioMessageKind.SMS,
      }),
    ).toContain("valid http:// or https:// URL");
  });

  test("enforces AWS auth rules: allows Server IAM Role on global, refuses on project", () => {
    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.AwsEndUserMessaging,
        config: {
          region: "us-gov-west-1",
          authenticationType: "Server IAM Role",
          originationIdentity: "pool-12345",
        },
        scope: "global",
        kind: TwilioMessageKind.SMS,
      }),
    ).toBeNull();

    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.AwsEndUserMessaging,
        config: {
          region: "us-east-1",
          authenticationType: "Server IAM Role",
        },
        scope: "project",
        kind: TwilioMessageKind.SMS,
      }),
    ).toContain('cannot use "Server IAM Role"');

    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.AmazonSns,
        config: {
          region: "eu-west-1",
          authenticationType: "IAM Role",
          roleArn: "arn:aws:iam::123456789012:role/OneUptimeSns",
        },
        scope: "project",
        kind: TwilioMessageKind.SMS,
      }),
    ).toBeNull();
  });

  test("validates Telnyx, Vonage, Plivo, Azure ACS, Sinch, and SIP Voice Gateway", () => {
    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.Telnyx,
        config: { fromNumber: "+15551234567", texmlApplicationId: "app-1" },
        secrets: { apiKey: "KEY123" },
        scope: "project",
        kind: TwilioMessageKind.Call,
      }),
    ).toBeNull();

    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.Vonage,
        config: { applicationId: "app-id", fromNumber: "+15551234567" },
        secrets: { privateKey: "-----BEGIN PRIVATE KEY-----" },
        scope: "global",
        kind: TwilioMessageKind.Call,
      }),
    ).toBeNull();

    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.Plivo,
        config: { authId: "MA123", fromNumber: "+15551234567" },
        secrets: { authToken: "tok" },
        scope: "global",
        kind: TwilioMessageKind.SMS,
      }),
    ).toBeNull();

    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.AzureCommunicationServices,
        config: {
          endpoint: "https://my-acs.communication.azure.us",
          fromNumber: "+15551234567",
        },
        secrets: { accessKey: "base64key==" },
        scope: "global",
        kind: TwilioMessageKind.SMS,
      }),
    ).toBeNull();

    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.Sinch,
        config: {
          region: "eu",
          servicePlanId: "sp-1",
          smsFrom: "OneUptime",
        },
        secrets: { apiToken: "tok" },
        scope: "global",
        kind: TwilioMessageKind.SMS,
      }),
    ).toBeNull();

    expect(
      validateProviderConfiguration({
        providerType: CallAndSmsProviderType.SipVoiceGateway,
        config: {
          gatewayUrl: "http://sip-voice-gateway:3200",
          sipPbxPort: 5060,
        },
        scope: "global",
        kind: TwilioMessageKind.Call,
      }),
    ).toBeNull();
  });

  test("extractProviderOutboundUrls lists all user-configured URLs for SSRF checking", () => {
    expect(
      extractProviderOutboundUrls(CallAndSmsProviderType.HttpTemplate, {
        url: "http://smseagle.lan/api/v2/messages/sms",
        callUrl: "http://smseagle.lan/api/v2/calls/tts",
      }),
    ).toEqual([
      "http://smseagle.lan/api/v2/messages/sms",
      "http://smseagle.lan/api/v2/calls/tts",
    ]);

    expect(
      extractProviderOutboundUrls(CallAndSmsProviderType.SipVoiceGateway, {
        gatewayUrl: "http://sip-gateway.internal:3200",
      }),
    ).toEqual(["http://sip-gateway.internal:3200"]);
  });
});
