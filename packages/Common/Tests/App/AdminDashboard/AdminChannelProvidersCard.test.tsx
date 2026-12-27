import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React, { FunctionComponent, ReactElement } from "react";
import { I18nextProvider } from "react-i18next";
import ChannelProvidersCard, {
  CHANNEL_PROVIDERS_CARD_TEST_ID,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/CallSMS/ChannelProvidersCard";
import useSavedProviders from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/CallSMS/SavedProviders";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import { CallAndSmsProviderType } from "../../../Types/CallAndSMS/CallAndSmsProviderType";
import { readTwilioEnvironmentAs } from "../../Helpers/SendingEnvironmentAnswers";
import getJestMockFunction, { MockFunction } from "../../MockType";

const mockGetItem: MockFunction = getJestMockFunction();
const mockUpdateById: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return mockGetItem(...args);
      },
      updateById: (...args: Array<unknown>): unknown => {
        return mockUpdateById(...args);
      },
    },
  };
});

const ADMIN_EN: Record<string, unknown> = JSON.parse(
  fs.readFileSync(
    path.resolve(
      __dirname,
      "../../../../App/FeatureSet/AdminDashboard/src/Locales/en.json",
    ),
    "utf8",
  ),
) as Record<string, unknown>;

async function createAdminI18n(): Promise<i18n> {
  const instance: i18n = createInstance();
  await instance.init({
    lng: "en",
    resources: {
      en: {
        translation: ADMIN_EN,
      },
    },
    interpolation: {
      escapeValue: false,
    },
  });
  return instance;
}

// The card with what is saved as its page reads it, where no variable names a provider.
const TheCard: FunctionComponent<{ onSaveSuccess?: () => void }> = (props: {
  onSaveSuccess?: () => void;
}): ReactElement => {
  return (
    <ChannelProvidersCard
      environment={readTwilioEnvironmentAs("nothing is set")}
      saved={useSavedProviders()}
      onSaveSuccess={() => {
        props.onSaveSuccess?.();
      }}
    />
  );
};

describe("Admin Dashboard ChannelProvidersCard (mix-and-match SMS and Call providers)", () => {
  beforeEach(() => {
    mockGetItem.mockReset();
    mockUpdateById.mockReset();
    mockUpdateById.mockResolvedValue({});
  });

  afterEach(() => {
    cleanup();
  });

  test("displays independent active SMS and Call providers (e.g. SMPP + SIP Voice Gateway)", async () => {
    const config: GlobalConfig = new GlobalConfig();
    config.smsProvider = CallAndSmsProviderType.Smpp;
    config.smsProviderConfig = {
      [CallAndSmsProviderType.Smpp]: {
        host: "smsc.internal",
        port: 2775,
      },
    };
    config.callProvider = CallAndSmsProviderType.SipVoiceGateway;
    config.callProviderConfig = {
      [CallAndSmsProviderType.SipVoiceGateway]: {
        gatewayUrl: "http://sip-voice-gateway:3500",
      },
    };
    mockGetItem.mockResolvedValue(config);

    const i18nInstance: i18n = await createAdminI18n();

    render(
      <I18nextProvider i18n={i18nInstance}>
        <TheCard />
      </I18nextProvider>,
    );

    expect(
      screen.getByTestId(CHANNEL_PROVIDERS_CARD_TEST_ID),
    ).toBeInTheDocument();

    await waitFor(() => {
      expect(screen.getByTestId("admin-sms-provider-name")).toHaveTextContent(
        "SMPP",
      );
      expect(screen.getByTestId("admin-call-provider-name")).toHaveTextContent(
        "SIP Voice Gateway",
      );
    });
  });

  test("allows saving SMS provider independently without touching Call provider", async () => {
    const config: GlobalConfig = new GlobalConfig();
    config.smsProvider = CallAndSmsProviderType.Twilio;
    config.callProvider = CallAndSmsProviderType.Twilio;
    mockGetItem.mockResolvedValue(config);

    const onSaveSuccess: MockFunction = getJestMockFunction();
    const i18nInstance: i18n = await createAdminI18n();

    render(
      <I18nextProvider i18n={i18nInstance}>
        <TheCard
          onSaveSuccess={() => {
            onSaveSuccess();
          }}
        />
      </I18nextProvider>,
    );

    fireEvent.click(await screen.findByTestId("configure-sms-provider-btn"));

    // Select SMPP for SMS (voice-only SIP Gateway must not appear in SMS picker)
    expect(
      screen.queryByTestId(
        `provider-option-${CallAndSmsProviderType.SipVoiceGateway}`,
      ),
    ).not.toBeInTheDocument();

    fireEvent.click(
      screen.getByTestId(`provider-option-${CallAndSmsProviderType.Smpp}`),
    );
    fireEvent.change(screen.getByTestId("provider-field-host"), {
      target: { value: "smsc.corp.local" },
    });
    fireEvent.change(screen.getByTestId("provider-field-port"), {
      target: { value: "2775" },
    });
    fireEvent.change(screen.getByTestId("provider-field-systemId"), {
      target: { value: "oneuptime" },
    });
    fireEvent.change(screen.getByTestId("provider-field-password"), {
      target: { value: "smpp-secret-123" },
    });

    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(mockUpdateById).toHaveBeenCalledTimes(1);
    });

    const callArg: Record<string, unknown> = mockUpdateById.mock
      .calls[0]![0] as Record<string, unknown>;
    const payload: Record<string, unknown> = callArg["data"] as Record<
      string,
      unknown
    >;

    expect(payload["smsProvider"]).toBe(CallAndSmsProviderType.Smpp);
    expect(payload["callProvider"]).toBeUndefined();
    expect(payload["smsProviderConfig"]).toEqual({
      [CallAndSmsProviderType.Smpp]: {
        host: "smsc.corp.local",
        port: 2775,
        systemId: "oneuptime",
      },
    });
    expect(JSON.parse(payload["smsProviderSecrets"] as string)).toEqual({
      [CallAndSmsProviderType.Smpp]: {
        password: "smpp-secret-123",
      },
    });
    await waitFor(() => {
      expect(onSaveSuccess).toHaveBeenCalledTimes(1);
    });
  });

  test("says that the saved providers cannot be read, names none, and reads them again when asked", async () => {
    const config: GlobalConfig = new GlobalConfig();
    config.smsProvider = CallAndSmsProviderType.Telnyx;
    mockGetItem.mockRejectedValueOnce(new Error("The server is starting."));
    mockGetItem.mockResolvedValue(config);

    render(
      <I18nextProvider i18n={await createAdminI18n()}>
        <TheCard />
      </I18nextProvider>,
    );

    expect(
      await screen.findByText("The server is starting."),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("admin-sms-provider-name")).toBeNull();
    expect(screen.queryByTestId("configure-sms-provider-btn")).toBeNull();

    fireEvent.click(screen.getByTestId("refresh-button"));

    expect(
      await screen.findByTestId("admin-sms-provider-name"),
    ).toHaveTextContent("Telnyx");
    expect(screen.queryByText("The server is starting.")).toBeNull();
  });
});
