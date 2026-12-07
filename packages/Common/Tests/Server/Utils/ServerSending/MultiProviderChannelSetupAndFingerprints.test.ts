import { describe, expect, test } from "@jest/globals";
import ServerChannelSetup, {
  ServerChannelSetupSettings,
} from "../../../../Server/Utils/ServerSending/ServerChannelSetup";
import ServerSendingSettings, {
  ServerSendingSettingsRow,
} from "../../../../Server/Utils/ServerSending/ServerSendingSettings";
import { getCallAndSmsSentThrough } from "../../../../Server/Utils/ServerSetup/ServerSetupChecklist";
import { CallAndSmsProviderType } from "../../../../Types/CallAndSMS/CallAndSmsProviderType";
import {
  ServerSendingChannel,
  ServerSendingSettingsFingerprints,
} from "../../../../Types/ServerSending/ServerSendingStatus";
import { TwilioMessageKind } from "../../../../Utils/Project/TwilioAccount";

describe("Mix-and-match ServerChannelSetup, ServerSendingSettings & ServerSetupChecklist", () => {
  test("ServerChannelSetup evaluates SMS and Call independently for mixed providers", () => {
    const config: ServerChannelSetupSettings = {
      smsProvider: CallAndSmsProviderType.Smpp,
      smsProviderConfig: {
        SMPP: { host: "smsc.local", port: 2775, systemId: "oneuptime" },
      },
      smsProviderSecrets: JSON.stringify({
        SMPP: { password: "smpp-secret" },
      }),
      callProvider: CallAndSmsProviderType.SipVoiceGateway,
      callProviderConfig: {
        "SIP Voice Gateway": { gatewayUrl: "http://sip-gw.local:3200" },
      },
    };

    expect(
      ServerChannelSetup.getSetUpProblem(ServerSendingChannel.SMS, config),
    ).toBeNull();
    expect(
      ServerChannelSetup.getSetUpProblem(ServerSendingChannel.Call, config),
    ).toBeNull();

    // Missing SMPP password should flag SMS only, leaving Call ready
    const missingSmppPass: ServerChannelSetupSettings = {
      ...config,
      smsProviderSecrets: undefined,
    };
    expect(
      ServerChannelSetup.getSetUpProblem(
        ServerSendingChannel.SMS,
        missingSmppPass,
      ),
    ).toContain("Password is required");
    expect(
      ServerChannelSetup.getSetUpProblem(
        ServerSendingChannel.Call,
        missingSmppPass,
      ),
    ).toBeNull();
  });

  test("ServerSendingSettings produces distinct fingerprints for SMS vs Call when mixed", () => {
    const row: ServerSendingSettingsRow = {
      smsProvider: CallAndSmsProviderType.Smpp,
      smsProviderConfig: { SMPP: { host: "smsc.local", systemId: "ou" } },
      smsProviderSecrets: JSON.stringify({ SMPP: { password: "p1" } }),
      callProvider: CallAndSmsProviderType.Telnyx,
      callProviderConfig: {
        Telnyx: { fromNumber: "+15551234567", texmlApplicationId: "app-1" },
      },
      callProviderSecrets: JSON.stringify({ Telnyx: { apiKey: "k1" } }),
    };

    const smsFp: ServerSendingSettingsFingerprints | null =
      ServerSendingSettings.getFingerprints(ServerSendingChannel.SMS, row);
    const callFp: ServerSendingSettingsFingerprints | null =
      ServerSendingSettings.getFingerprints(ServerSendingChannel.Call, row);

    expect(smsFp).not.toBeNull();
    expect(callFp).not.toBeNull();
    expect(smsFp!.current).not.toBe(callFp!.current);

    // Changing only the Call secret changes Call fingerprint, not SMS fingerprint
    const rotatedCallRow: ServerSendingSettingsRow = {
      ...row,
      callProviderSecrets: JSON.stringify({ Telnyx: { apiKey: "k2" } }),
    };

    expect(
      ServerSendingSettings.getFingerprints(
        ServerSendingChannel.SMS,
        rotatedCallRow,
      )!.current,
    ).toBe(smsFp!.current);
    expect(
      ServerSendingSettings.getFingerprints(
        ServerSendingChannel.Call,
        rotatedCallRow,
      )!.current,
    ).not.toBe(callFp!.current);
  });

  test("ServerSetupChecklist.getCallAndSmsSentThrough reports independent provider labels", () => {
    const config: {
      smsProvider: CallAndSmsProviderType;
      callProvider: CallAndSmsProviderType;
    } = {
      smsProvider: CallAndSmsProviderType.Smpp,
      callProvider: CallAndSmsProviderType.SipVoiceGateway,
    };

    expect(getCallAndSmsSentThrough(config, TwilioMessageKind.SMS)).toBe(
      "SMPP",
    );
    expect(getCallAndSmsSentThrough(config, TwilioMessageKind.Call)).toBe(
      "SIP Voice Gateway",
    );
  });

  test("ServerChannelSetup.getChannelsWrittenBy scopes smsProvider writes to SMS and callProvider writes to Call", () => {
    expect(
      ServerChannelSetup.getChannelsWrittenBy({
        smsProvider: CallAndSmsProviderType.Smpp,
      }),
    ).toEqual([ServerSendingChannel.SMS]);

    expect(
      ServerChannelSetup.getChannelsWrittenBy({
        callProvider: CallAndSmsProviderType.Telnyx,
      }),
    ).toEqual([ServerSendingChannel.Call]);
  });
});
