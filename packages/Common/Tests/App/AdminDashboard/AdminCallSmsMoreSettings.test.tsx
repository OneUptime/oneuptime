import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React, { ReactElement, ReactNode } from "react";
import { I18nextProvider } from "react-i18next";
import CallSmsSettings from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/CallSMS/Index";
import UnverifiedAdminPhonePolicyCard, {
  UNVERIFIED_ADMIN_PHONE_POLICY_SWITCH_TEST_ID,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/CallSMS/UnverifiedAdminPhonePolicyCard";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import ServerTwilioEnvironment, {
  SERVER_TWILIO_ENVIRONMENT_ROUTE,
  ServerTwilioEnvironmentAnswer,
} from "../../../Types/CallAndSMS/ServerTwilioEnvironment";
import { JSONObject } from "../../../Types/JSON";
import API from "../../../UI/Utils/API/API";
import getJestMockFunction, { MockFunction } from "../../MockType";

jest.setTimeout(60000);

jest.mock("../../../UI/Config", () => {
  const actualConfig: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;
  const mockedConfig: Record<string, unknown> = { ...actualConfig };

  Object.defineProperty(mockedConfig, "BILLING_ENABLED", {
    get: (): boolean => {
      return false;
    },
  });

  return mockedConfig;
});

const mockGetItem: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return mockGetItem(...args);
      },
      createOrUpdate: async (): Promise<unknown> => {
        return { data: {} };
      },
      updateById: async (): Promise<unknown> => {
        return { data: {} };
      },
      getList: async (): Promise<unknown> => {
        return { data: [], count: 0, skip: 0, limit: 10 };
      },
      count: async (): Promise<number> => {
        return 0;
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

interface MockPageProps {
  children?: ReactNode | undefined;
}

jest.mock("../../../UI/Components/Page/Page", () => {
  return {
    __esModule: true,
    default: (props: MockPageProps): ReactElement => {
      return <main data-testid="admin-page">{props.children}</main>;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/SideMenu",
  () => {
    return {
      __esModule: true,
      default: (): null => {
        return null;
      },
    };
  },
);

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

describe("Admin Dashboard > Settings > Call and SMS > More settings", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/admin/settings/call-sms");

    const config: GlobalConfig = new GlobalConfig();
    config.allowUnverifiedAdminPhoneNotifications = false;
    mockGetItem.mockResolvedValue(config);

    const twilioEnv: ServerTwilioEnvironmentAnswer =
      ServerTwilioEnvironment.toAnswer(
        ServerTwilioEnvironment.read({}),
        ServerTwilioEnvironment.readCallVoice({}),
        ServerTwilioEnvironment.readLetProjectsChooseCallVoice(
          {},
          { isBillingEnabled: false },
        ),
      );

    const mockApiResponse: (args: {
      url?: { toString?: () => string };
    }) => Promise<HTTPResponse<JSONObject>> = async (args: {
      url?: { toString?: () => string };
    }): Promise<HTTPResponse<JSONObject>> => {
      const urlStr: string = args?.url?.toString?.() || "";
      if (urlStr.includes(SERVER_TWILIO_ENVIRONMENT_ROUTE)) {
        return new HTTPResponse<JSONObject>(
          200,
          JSON.parse(JSON.stringify(twilioEnv)) as JSONObject,
          {},
        );
      }

      return new HTTPResponse<JSONObject>(200, { checks: [] }, {});
    };

    jest
      .spyOn(API, "fetch")
      .mockImplementation(mockApiResponse as unknown as typeof API.fetch);
    jest
      .spyOn(API, "get")
      .mockImplementation(mockApiResponse as unknown as typeof API.get);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    mockGetItem.mockReset();
    window.history.replaceState(null, "", "/");
  });

  test("renders the More settings fold closed by default and opens it at #admin-added-phone-verification", async () => {
    const adminI18n: i18n = await createAdminI18n();

    const { unmount } = render(
      <I18nextProvider i18n={adminI18n}>
        <CallSmsSettings />
      </I18nextProvider>,
    );

    const fold: HTMLElement = await screen.findByTestId(
      "call-sms-more-settings",
    );
    const toggleButton: HTMLElement | null = fold.querySelector(
      "button[aria-expanded]",
    );
    expect(toggleButton).toHaveAttribute("aria-expanded", "false");

    unmount();

    const anchor: string = "admin-added-phone-verification";
    window.history.replaceState(null, "", `#${anchor}`);

    render(
      <I18nextProvider i18n={adminI18n}>
        <CallSmsSettings />
      </I18nextProvider>,
    );

    await waitFor(() => {
      const openedFold: HTMLElement = screen.getByTestId(
        "call-sms-more-settings",
      );
      const openedButton: HTMLElement | null = openedFold.querySelector(
        "button[aria-expanded]",
      );
      expect(openedButton).toHaveAttribute("aria-expanded", "true");
    });
  });

  test("hides UnverifiedAdminPhonePolicyCard on OneUptime Cloud (isBillingEnabled=true)", async () => {
    const adminI18n: i18n = await createAdminI18n();

    render(
      <I18nextProvider i18n={adminI18n}>
        <UnverifiedAdminPhonePolicyCard isBillingEnabled={true} />
      </I18nextProvider>,
    );

    expect(
      screen.queryByTestId(UNVERIFIED_ADMIN_PHONE_POLICY_SWITCH_TEST_ID),
    ).not.toBeInTheDocument();
  });
});
