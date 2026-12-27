import { validateProviderConfiguration } from "../../../Types/CallAndSMS/CallAndSmsProviderConfig";
import CallAndSmsProviderTypes, {
  CALL_AND_SMS_PROVIDER_TYPES,
  CallAndSmsProviderType,
} from "../../../Types/CallAndSMS/CallAndSmsProviderType";
import { TwilioConfigUse } from "../../../Types/CallAndSMS/TwilioConfigUse";
import { TwilioMessageKind } from "../../../Utils/Project/TwilioAccount";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * WHAT THE RUST SERVER REFUSES OF A PROJECT'S SMS AND CALL SETTINGS IS WHAT THIS CODE REFUSES (#17200).
 *
 * The Dashboard's form asks validateProviderConfiguration before it sends
 * settings, and the server asks its own Rust rules
 * (rust/crates/ou-domain-core/src/cloud_parity/call_sms_providers.rs) before
 * it saves them. The settings below and what this code says to them are
 * written to a file the Rust tests send to the API, one by one: a rule
 * changed here alone fails this test, and then the Rust one. What each
 * provider may be used for stands in the file as the server says it.
 */

const FIXTURE_FILE: string = path.resolve(
  __dirname,
  "../../../../..",
  "rust/crates/ou-domain-core/tests/fixtures/call_sms_provider_settings.json",
);

interface Settings {
  config: JSONObject;
  secrets: JSONObject;
}

type OtherProvider = Exclude<
  CallAndSmsProviderType,
  CallAndSmsProviderType.Twilio
>;

const NUMBER: string = "+14155550100";
const PRIVATE_KEY: string = "-----BEGIN PRIVATE KEY-----";

// Settings that lack nothing, neither for SMS nor for calls.
const COMPLETE: Record<OtherProvider, Settings> = {
  [CallAndSmsProviderType.Gateway]: {
    config: { url: "https://gateway.example.com/oneuptime" },
    secrets: { secret: "signing-secret" },
  },
  [CallAndSmsProviderType.HttpTemplate]: {
    config: {
      url: "https://sms.example.com/messages",
      callUrl: "https://sms.example.com/calls",
      method: "POST",
      contentType: "application/json",
      authType: "Bearer",
      tokenAuthMode: "oauth2-client-credentials",
      tokenUrl: "https://login.example.com/token",
      tokenMethod: "POST",
      tokenContentType: "application/x-www-form-urlencoded",
      tokenHeaderName: "Authorization",
      oauth2ClientId: "oneuptime-sms",
    },
    secrets: { authToken: "token", oauth2ClientSecret: "client-secret" },
  },
  [CallAndSmsProviderType.Smpp]: {
    config: {
      host: "smsc.example.com",
      port: 2775,
      systemId: "oneuptime",
      bindMode: "transceiver",
    },
    secrets: { password: "password" },
  },
  [CallAndSmsProviderType.Snpp]: {
    config: { host: "pager.example.com", port: 444 },
    secrets: { password: "password" },
  },
  [CallAndSmsProviderType.AwsEndUserMessaging]: {
    config: {
      region: "us-east-1",
      accessKeyId: "AKIAIOSFODNN7EXAMPLE",
      originationIdentity: NUMBER,
    },
    secrets: { secretAccessKey: "aws-secret" },
  },
  [CallAndSmsProviderType.AmazonSns]: {
    config: {
      region: "eu-west-1",
      accessKeyId: "AKIAIOSFODNN7EXAMPLE",
      authenticationType: "Access Key",
    },
    secrets: { secretAccessKey: "aws-secret" },
  },
  [CallAndSmsProviderType.Telnyx]: {
    config: { fromNumber: NUMBER, connectionId: "1494404757140276705" },
    secrets: { apiKey: "KEY123" },
  },
  [CallAndSmsProviderType.Vonage]: {
    config: { apiKey: "abcd1234", applicationId: "app-1", fromNumber: NUMBER },
    secrets: { apiSecret: "api-secret", privateKey: PRIVATE_KEY },
  },
  [CallAndSmsProviderType.Plivo]: {
    config: { authId: "MA123", fromNumber: NUMBER },
    secrets: { authToken: "token" },
  },
  [CallAndSmsProviderType.AzureCommunicationServices]: {
    config: {
      endpoint: "https://acme.communication.azure.com",
      fromNumber: NUMBER,
    },
    secrets: { accessKey: "azure-key" },
  },
  [CallAndSmsProviderType.Sinch]: {
    config: {
      region: "eu",
      servicePlanId: "plan-1",
      applicationKey: "app-key",
      fromNumber: NUMBER,
    },
    secrets: { apiToken: "token", applicationSecret: "app-secret" },
  },
  [CallAndSmsProviderType.SipVoiceGateway]: {
    config: { gatewayUrl: "https://sip.example.com:8443", sipPbxPort: 5060 },
    secrets: { gatewaySecret: "gateway-secret" },
  },
};

// Laid over the complete settings: null takes a field out.
const CHANGES: Record<OtherProvider, Array<Partial<Settings>>> = {
  [CallAndSmsProviderType.Gateway]: [
    { config: { url: "gateway.example.com" } },
    { config: { url: "ftp://gateway.example.com" } },
    { config: { url: " https://gateway.example.com " } },
  ],
  [CallAndSmsProviderType.HttpTemplate]: [
    { config: { url: "sms.example.com" } },
    { config: { callUrl: "ftp://sms.example.com" } },
    { config: { method: "PATCH" } },
    { config: { authType: "Digest" } },
    { config: { authType: null }, secrets: { authToken: null } },
    { config: { authType: "Basic" } },
    { config: { authType: "Basic", authUsername: "user" } },
    {
      config: { authType: "Basic", authUsername: "user" },
      secrets: { authPassword: "password" },
    },
    { config: { authType: "CustomHeader" } },
    { config: { authType: "CustomHeader", authHeaderName: "access-token" } },
    { config: { contentType: "application/xml" } },
    { config: { contentType: "text/plain" } },
    { config: { tokenAuthMode: "jwt" } },
    { config: { tokenAuthMode: "none", tokenUrl: null } },
    { config: { tokenAuthMode: "custom-login", oauth2ClientId: null } },
    { config: { tokenUrl: "login.example.com" } },
    { config: { tokenMethod: "patch" } },
    { config: { tokenMethod: "put" } },
    { config: { tokenContentType: "text/plain" } },
    { config: { tokenHeaderName: "Access Token" } },
  ],
  [CallAndSmsProviderType.Smpp]: [
    { config: { host: "  " } },
    { config: { port: 0 } },
    { config: { port: 65536 } },
    { config: { port: 2775.5 } },
    { config: { port: "2776" } },
    { config: { port: "70000" } },
    { config: { port: "the usual" } },
    { config: { bindMode: "receiver" } },
    { config: { bindMode: "transmitter" } },
    { secrets: { password: " " } },
  ],
  [CallAndSmsProviderType.Snpp]: [
    { config: { port: -1 } },
    { config: { port: "444" } },
  ],
  [CallAndSmsProviderType.AwsEndUserMessaging]: [
    { config: { region: "us-east" } },
    { config: { region: "US-GOV-WEST-1" } },
    {
      config: { originationIdentity: null, voiceOriginationIdentity: "pool-1" },
    },
    { config: { authenticationType: "Server IAM Role" } },
    { config: { authenticationType: "Password" } },
    { config: { authenticationType: "IAM Role" } },
    { config: { authenticationType: "IAM Role", roleArn: "OneUptimeSms" } },
    {
      config: {
        authenticationType: "IAM Role",
        roleArn: "arn:aws:iam::123456789012:role/OneUptimeSms",
        accessKeyId: null,
      },
      secrets: { secretAccessKey: null },
    },
  ],
  [CallAndSmsProviderType.AmazonSns]: [
    { config: { authenticationType: "Server IAM Role" } },
    {
      config: {
        authenticationType: "IAM Role",
        roleArn: "arn:aws:iam::123456789012:role/OneUptimeSns",
        accessKeyId: null,
      },
      secrets: { secretAccessKey: null },
    },
  ],
  [CallAndSmsProviderType.Telnyx]: [
    { config: { fromNumber: null, smsPhoneNumbers: NUMBER } },
    { config: { fromNumber: null, messagingProfileId: "profile-1" } },
    { config: { connectionId: null, texmlApplicationId: "app-1" } },
  ],
  [CallAndSmsProviderType.Vonage]: [
    { secrets: { privateKey: null, privateKeyPem: PRIVATE_KEY } },
    {
      config: { apiKey: null },
      secrets: {
        apiSecret: null,
        privateKey: null,
        privateKeyPem: PRIVATE_KEY,
      },
    },
    { config: { apiKey: null, applicationId: null } },
    { config: { fromNumber: null, smsFrom: "OneUptime" } },
  ],
  [CallAndSmsProviderType.Plivo]: [
    { config: { fromNumber: null, smsPhoneNumbers: NUMBER } },
  ],
  [CallAndSmsProviderType.AzureCommunicationServices]: [
    { config: { endpoint: "acme.communication.azure.com" } },
    { config: { fromNumber: null, smsPhoneNumbers: NUMBER } },
  ],
  [CallAndSmsProviderType.Sinch]: [
    { config: { region: "jp" } },
    { config: { region: null } },
    { config: { fromNumber: null, smsFrom: "OneUptime" } },
  ],
  [CallAndSmsProviderType.SipVoiceGateway]: [
    { config: { gatewayUrl: "sip.example.com" } },
    { config: { sipPbxPort: 70000 } },
  ],
};

const laidOver: (fields: JSONObject, change: JSONObject) => JSONObject = (
  fields: JSONObject,
  change: JSONObject,
): JSONObject => {
  return Object.fromEntries(
    Object.entries({ ...fields, ...change }).filter(
      ([, value]: [string, unknown]): boolean => {
        return value !== null;
      },
    ),
  ) as JSONObject;
};

// The complete settings, then without each field in turn, then changed.
const settingsOf: (provider: OtherProvider) => Array<Settings> = (
  provider: OtherProvider,
): Array<Settings> => {
  const complete: Settings = COMPLETE[provider];
  const changes: Array<Partial<Settings>> = [
    {},
    ...Object.keys(complete.config).map((field: string): Partial<Settings> => {
      return { config: { [field]: null } };
    }),
    ...Object.keys(complete.secrets).map((field: string): Partial<Settings> => {
      return { secrets: { [field]: null } };
    }),
    ...CHANGES[provider],
  ];

  return changes.map((change: Partial<Settings>): Settings => {
    return {
      config: laidOver(complete.config, change.config || {}),
      secrets: laidOver(complete.secrets, change.secrets || {}),
    };
  });
};

// The settings of the file, with what this code says to each.
const expectedSettings: () => Array<JSONObject> = (): Array<JSONObject> => {
  return (Object.keys(COMPLETE) as Array<OtherProvider>).flatMap(
    (provider: OtherProvider): Array<JSONObject> => {
      return settingsOf(provider).map((settings: Settings): JSONObject => {
        const refusals: JSONObject = {};

        for (const kind of [TwilioMessageKind.SMS, TwilioMessageKind.Call]) {
          if (CallAndSmsProviderTypes.supportsKind(provider, kind)) {
            const use: TwilioConfigUse =
              kind === TwilioMessageKind.SMS
                ? TwilioConfigUse.SmsOnly
                : TwilioConfigUse.CallsOnly;
            refusals[use] = validateProviderConfiguration({
              providerType: provider,
              config: settings.config,
              secrets: settings.secrets,
              scope: "project",
              kind: kind,
              requireCredentials: true,
            });
          }
        }

        return {
          providerType: provider,
          config: settings.config,
          secrets: settings.secrets,
          refusals: refusals,
        };
      });
    },
  );
};

// What the server says to a provider that is to be used for each of the three.
interface ProviderUses {
  providerType: CallAndSmsProviderType;
  refusals: Record<TwilioConfigUse, string | null>;
}

const readFixture: () => {
  providers: Array<ProviderUses>;
  settings: Array<JSONObject>;
} = (): { providers: Array<ProviderUses>; settings: Array<JSONObject> } => {
  return JSON.parse(fs.readFileSync(FIXTURE_FILE, "utf8"));
};

describe("RustCallAndSmsProviderSettingsGuard", () => {
  test("the Rust server's tests hold it to what this code refuses", () => {
    const settings: Array<JSONObject> = expectedSettings();

    if (process.env["UPDATE_RUST_CALL_SMS_SETTINGS"] === "1") {
      fs.writeFileSync(
        FIXTURE_FILE,
        `${JSON.stringify({ ...readFixture(), settings }, null, 2)}\n`,
      );
    }

    // Written again with UPDATE_RUST_CALL_SMS_SETTINGS=1 npx jest RustCallAndSmsProviderSettingsGuard.
    expect(readFixture().settings).toEqual(settings);
  });

  test("a provider is offered for what the server takes it for", () => {
    const { providers } = readFixture();

    expect(
      providers.map((provider: ProviderUses): CallAndSmsProviderType => {
        return provider.providerType;
      }),
    ).toEqual([...CALL_AND_SMS_PROVIDER_TYPES]);

    for (const { providerType, refusals } of providers) {
      expect({
        providerType,
        sms: CallAndSmsProviderTypes.supportsSms(providerType),
        calls: CallAndSmsProviderTypes.supportsCall(providerType),
      }).toEqual({
        providerType,
        sms: refusals[TwilioConfigUse.SmsOnly] === null,
        calls: refusals[TwilioConfigUse.CallsOnly] === null,
      });
    }
  });

  test("the complete settings of every provider lack nothing", () => {
    for (const provider of Object.keys(COMPLETE) as Array<OtherProvider>) {
      for (const kind of [TwilioMessageKind.SMS, TwilioMessageKind.Call]) {
        if (CallAndSmsProviderTypes.supportsKind(provider, kind)) {
          expect(
            validateProviderConfiguration({
              providerType: provider,
              ...COMPLETE[provider],
              scope: "project",
              kind: kind,
            }),
          ).toBeNull();
        }
      }
    }
  });
});
