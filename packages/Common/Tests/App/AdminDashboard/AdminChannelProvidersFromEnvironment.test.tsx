import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import React, { ReactElement, ReactNode } from "react";
import { I18nextProvider } from "react-i18next";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

/*
 * ADMIN DASHBOARD > SETTINGS > CALL AND SMS, WHEN GLOBAL_SMS_PROVIDER OR
 * GLOBAL_CALL_PROVIDER NAMES WHAT THE SERVER SENDS THROUGH (#20647) - on the
 * real page and cards, in the Admin Dashboard's own English; only the
 * network, the page chrome and the side menu are stand-ins.
 *
 * The page names the provider of each channel that the server sends through:
 * the variable's, in place of the saved one, with what is wrong with it and
 * where it is changed, and no button for it. The channel without a variable
 * is chosen here as before.
 */

jest.setTimeout(60000);

const mockGetItem: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return mockGetItem(...args);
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

import CallSmsSettings from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/CallSMS/Index";
import {
  CALL_AND_SMS_GATEWAY_CARD_COPY,
  CALL_AND_SMS_GATEWAY_CARD_TEST_ID,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/CallSMS/CallAndSmsGatewayCard";
import { PROVIDER_PROBLEM_TITLE } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/CallSMS/ChannelProvidersCard";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { SERVER_TWILIO_ENVIRONMENT_ROUTE } from "../../../Types/CallAndSMS/ServerTwilioEnvironment";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../UI/Utils/API/API";
import UserUtil from "../../../UI/Utils/User";
import {
  ADMIN_DASHBOARD_CODES,
  readAdminDashboardLocale,
} from "../../Helpers/AdminDashboardLocales";
import {
  answerSendingEnvironmentAs,
  getSendingEnvironmentCase,
} from "../../Helpers/SendingEnvironmentAnswers";

const SMS_ALONE: string = "SMS through Amazon SNS";
const CALLS_ALONE: string = "calls through a voice gateway";

const SMS_SET_BY: string =
  "Set by GLOBAL_SMS_PROVIDER in config.env (smsProvider in the Helm chart's values). Change it there and restart OneUptime.";
const CALLS_SET_BY: string =
  "Set by GLOBAL_CALL_PROVIDER in config.env (callProvider in the Helm chart's values). Change it there and restart OneUptime.";

type Channel = "sms" | "call";

// What was saved on the page, which a variable then stands in front of.
let saved: Record<string, unknown>;

const SAVED_APART: Record<string, unknown> = {
  smsProvider: "Telnyx",
  smsProviderConfig: { Telnyx: { fromNumber: "+14155550100" } },
  callProvider: "Plivo",
  callProviderConfig: { Plivo: { fromNumber: "+14155550123" } },
};

// What GET /global-config/twilio-environment answers, per test.
let environmentAnswer: () => Promise<
  HTTPResponse<JSONObject> | HTTPErrorResponse
>;

async function answerGetItem(options: unknown): Promise<unknown> {
  const call: { modelType: { new (): BaseModel }; id: ObjectID } = options as {
    modelType: { new (): BaseModel };
    id: ObjectID;
  };
  const item: BaseModel = new call.modelType();

  return Object.assign(item, { _id: call.id.toString() }, saved);
}

async function settle(): Promise<void> {
  for (let index: number = 0; index < 20; index++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

async function renderPage(): Promise<void> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: readAdminDashboardLocale("en") } },
    interpolation: { escapeValue: false },
  });

  render(
    <I18nextProvider i18n={instance}>
      <CallSmsSettings />
    </I18nextProvider>,
  );

  await settle();
}

async function panelOf(channel: Channel): Promise<HTMLElement> {
  return await screen.findByTestId(
    `admin-${channel}-provider-panel`,
    {},
    { timeout: 20000 },
  );
}

function nameIn(panel: HTMLElement, channel: Channel): HTMLElement {
  return within(panel).getByTestId(`admin-${channel}-provider-name`);
}

// The channel as one is that no variable names a provider for: the saved one, changed here.
async function expectChosenHere(
  channel: Channel,
  name: string,
  number: string,
): Promise<void> {
  const panel: HTMLElement = await panelOf(channel);

  expect(nameIn(panel, channel)).toHaveTextContent(name);
  expect(panel).toHaveTextContent(number);
  expect(panel).not.toHaveTextContent("Set by");
  expect(
    within(panel).getByTestId(`configure-${channel}-provider-btn`),
  ).toBeEnabled();
}

beforeEach(() => {
  saved = SAVED_APART;
  mockGetItem.mockReset();
  mockGetItem.mockImplementation(answerGetItem);

  // Everyone in the admin dashboard is a master admin.
  getJestSpyOn(UserUtil, "isMasterAdmin").mockReturnValue(true);

  getJestSpyOn(API, "fetch").mockImplementation(
    async (options: unknown): Promise<unknown> => {
      const url: string = String((options as { url: URL }).url);

      if (url.endsWith(SERVER_TWILIO_ENVIRONMENT_ROUTE)) {
        return environmentAnswer();
      }

      // Everything else the page asks - the setup checklist - is not answered.
      return new HTTPErrorResponse(500, { message: "Not in this test." }, {});
    },
  );
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a channel that its variable names the provider of", () => {
  test.each([
    [
      "SMS",
      SMS_ALONE,
      "sms",
      "Amazon SNS",
      SMS_SET_BY,
      ["call", "Plivo", "+14155550123"],
    ],
    [
      "calls",
      CALLS_ALONE,
      "call",
      "SIP Voice Gateway",
      CALLS_SET_BY,
      ["sms", "Telnyx", "+14155550100"],
    ],
  ] as Array<
    [string, string, Channel, string, string, [Channel, string, string]]
  >)(
    "%s: named with its variable in place of the saved one, and not changed here; the other channel as before",
    async (
      _channel: string,
      answered: string,
      channel: Channel,
      name: string,
      setBy: string,
      [other, otherName, otherNumber]: [Channel, string, string],
    ) => {
      environmentAnswer = answerSendingEnvironmentAs("twilio", answered);

      await renderPage();

      const panel: HTMLElement = await panelOf(channel);

      expect(nameIn(panel, channel)).toHaveTextContent(name);
      expect(within(panel).getByText(setBy)).toBeVisible();
      expect(within(panel).queryAllByRole("button")).toEqual([]);
      // Neither the saved provider nor its number: nothing goes out through it.
      expect(panel).not.toHaveTextContent(
        channel === "sms" ? /Telnyx|\+1415/ : /Plivo|\+1415/,
      );
      expect(screen.queryByText(PROVIDER_PROBLEM_TITLE)).toBeNull();

      await expectChosenHere(other, otherName, otherNumber);
    },
  );

  test("both: neither is changed here", async () => {
    environmentAnswer = answerSendingEnvironmentAs(
      "twilio",
      "SMS through Amazon SNS, and calls through Twilio",
    );

    await renderPage();

    const sms: HTMLElement = await panelOf("sms");
    const call: HTMLElement = await panelOf("call");

    expect(nameIn(sms, "sms")).toHaveTextContent("Amazon SNS");
    expect(within(sms).getByText(SMS_SET_BY)).toBeVisible();
    expect(nameIn(call, "call")).toHaveTextContent("Twilio");
    expect(within(call).getByText(CALLS_SET_BY)).toBeVisible();
    expect(screen.queryByTestId("configure-sms-provider-btn")).toBeNull();
    expect(screen.queryByTestId("configure-call-provider-btn")).toBeNull();
  });

  test.each([
    "a provider that lacks its key, and one that OneUptime does not know",
    "settings of a provider that cannot be read, and one that makes no calls",
  ])(
    "what is wrong with the variables is said in its channel, by their names: %s",
    async (answered: string) => {
      const { answer }: { answer: JSONObject } = getSendingEnvironmentCase(
        "twilio",
        answered,
      );

      environmentAnswer = answerSendingEnvironmentAs("twilio", answered);

      await renderPage();

      for (const [channel, column] of [
        ["sms", "smsProvider"],
        ["call", "callProvider"],
      ] as Array<[Channel, string]>) {
        const said: JSONObject = answer[column] as JSONObject;
        const panel: HTMLElement = await panelOf(channel);
        const problem: HTMLElement = within(panel).getByText(
          said["problem"] as string,
        );

        expect(within(panel).getByText(PROVIDER_PROBLEM_TITLE)).toBeVisible();
        expect(problem).toBeVisible();
        // The server's English line keeps its own direction in Persian or Arabic.
        expect(problem.tagName).toBe("BDI");
        // A provider that is none has no name to show.
        expect(nameIn(panel, channel)).toHaveTextContent(
          said["provider"] === "Gateway"
            ? "Custom Webhook Gateway"
            : (said["provider"] as string) || "None",
        );
        expect(within(panel).queryAllByRole("button")).toEqual([]);
      }
    },
  );
});

describe("neither variable set", () => {
  test("both are chosen here, as before", async () => {
    environmentAnswer = answerSendingEnvironmentAs("twilio", "nothing is set");

    await renderPage();
    await expectChosenHere("sms", "Telnyx", "+14155550100");
    await expectChosenHere("call", "Plivo", "+14155550123");
  });

  test("a server that cannot say leaves both to choose here", async () => {
    environmentAnswer = async (): Promise<HTTPErrorResponse> => {
      return new HTTPErrorResponse(500, { message: "Server error" }, {});
    };

    await renderPage();
    await expectChosenHere("sms", "Telnyx", "+14155550100");
    await expectChosenHere("call", "Plivo", "+14155550123");
  });

  test("until the server says, no provider that may be another and no button that may not apply", async () => {
    environmentAnswer = (): Promise<never> => {
      return new Promise<never>(() => {
        // Never answers.
      });
    };

    await renderPage();

    expect(mockGetItem).toHaveBeenCalled();
    expect(screen.queryByTestId("admin-sms-provider-panel")).toBeNull();
    expect(screen.queryByTestId("admin-call-provider-panel")).toBeNull();
    expect(
      within(screen.getByTestId(CALL_AND_SMS_GATEWAY_CARD_TEST_ID)).queryByRole(
        "button",
      ),
    ).toBeNull();
  });
});

describe("the card for both channels, above them", () => {
  beforeEach(() => {
    saved = { callAndSmsProvider: "Twilio" };
  });

  async function gatewayCard(): Promise<HTMLElement> {
    const card: HTMLElement = await screen.findByTestId(
      CALL_AND_SMS_GATEWAY_CARD_TEST_ID,
    );

    await waitFor(
      () => {
        expect(
          within(card).getByRole("button", { name: "Edit Provider" }),
        ).toBeEnabled();
      },
      { timeout: 20000 },
    );

    return card;
  }

  test.each([
    [
      "calls only, while SMS have a variable",
      SMS_ALONE,
      CALL_AND_SMS_GATEWAY_CARD_COPY.countsForCallsOnly,
    ],
    [
      "SMS only, while calls have a variable",
      CALLS_ALONE,
      CALL_AND_SMS_GATEWAY_CARD_COPY.countsForSmsOnly,
    ],
  ])(
    "says that it counts for %s",
    async (_case: string, answered: string, sentence: string) => {
      environmentAnswer = answerSendingEnvironmentAs("twilio", answered);

      await renderPage();

      const card: HTMLElement = await gatewayCard();

      expect(card).toHaveTextContent(sentence);
      expect(card).toHaveTextContent(
        CALL_AND_SMS_GATEWAY_CARD_COPY.description,
      );
    },
  );

  test.each([
    ["both have one", "SMS through Amazon SNS, and calls through Twilio", {}],
    [
      "SMS have one, and calls a provider that was chosen below",
      SMS_ALONE,
      { callProvider: "Plivo" },
    ],
  ])(
    "is not drawn while %s, which leaves it nothing to count for",
    async (
      _case: string,
      answered: string,
      chosen: Record<string, unknown>,
    ) => {
      environmentAnswer = answerSendingEnvironmentAs("twilio", answered);
      saved = chosen;

      await renderPage();
      await panelOf("sms");

      expect(
        screen.queryByTestId(CALL_AND_SMS_GATEWAY_CARD_TEST_ID),
      ).toBeNull();
    },
  );

  test("says nothing of them while neither has one", async () => {
    environmentAnswer = answerSendingEnvironmentAs("twilio", "nothing is set");

    await renderPage();

    expect(await gatewayCard()).not.toHaveTextContent("This counts for");
  });
});

test("every language words what the page says of the variables", () => {
  for (const language of ADMIN_DASHBOARD_CODES) {
    for (const sentence of [
      PROVIDER_PROBLEM_TITLE,
      CALL_AND_SMS_GATEWAY_CARD_COPY.countsForCallsOnly,
      CALL_AND_SMS_GATEWAY_CARD_COPY.countsForSmsOnly,
    ]) {
      const worded: unknown = readAdminDashboardLocale(language)[sentence];

      expect({
        language,
        sentence,
        isWorded:
          typeof worded === "string" &&
          (worded === sentence) === (language === "en"),
      }).toEqual({ language, sentence, isWorded: true });
    }
  }
});
