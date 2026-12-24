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
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React, { ReactElement, ReactNode } from "react";
import { I18nextProvider } from "react-i18next";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

/*
 * ADMIN DASHBOARD > SETTINGS > CALL AND SMS, WHEN ENVIRONMENT VARIABLES SET
 * THE SERVER'S TWILIO ACCOUNT (#7515) - on the real page, cards and Detail,
 * in the Admin Dashboard's own English; only the network, the page chrome
 * and the side menu are stand-ins.
 *
 * Once GLOBAL_TWILIO_ACCOUNT_SID is set, the page shows the account the
 * variables set in place of the saved one: each field with the variable
 * that sets it, whether there is an auth token (never the token), what is
 * wrong with them, and no Edit button - the server refuses the write.
 * Variables set without it are read by nothing: the saved account stays,
 * editable, under a warning that names them. A server that cannot say keeps
 * the page as it was.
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
      createOrUpdate: async (): Promise<unknown> => {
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

import CallSmsSettings from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/CallSMS/Index";
import {
  SERVER_TWILIO_ENVIRONMENT_CARD_TEST_ID,
  SERVER_TWILIO_ENVIRONMENT_LOADING_TEST_ID,
  SERVER_TWILIO_ENVIRONMENT_UNUSED_TEST_ID,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/CallSMS/ServerTwilioEnvironmentCard";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPMethod from "../../../Types/API/HTTPMethod";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { SERVER_TWILIO_ENVIRONMENT_ROUTE } from "../../../Types/CallAndSMS/ServerTwilioEnvironment";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { APP_API_URL } from "../../../UI/Config";
import API from "../../../UI/Utils/API/API";
import UserUtil from "../../../UI/Utils/User";
import {
  answerSendingEnvironmentAs,
  getSendingEnvironmentCase,
  SendingEnvironmentCase,
} from "../../Helpers/SendingEnvironmentAnswers";

const WAIT_FOR_TIMEOUT: number = 20000;

const LOCALES_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "AdminDashboard",
  "src",
  "Locales",
);

type Locale = Record<string, unknown>;

const ENGLISH: Locale = JSON.parse(
  fs.readFileSync(path.join(LOCALES_DIR, "en.json"), "utf8"),
) as Locale;

const CALL_SMS: Record<string, string> = (
  (ENGLISH["pages"] as Locale)["settings"] as Locale
)["callSms"] as Record<string, string>;

// The saved account's Edit button, which the variables' account never has.
const EDIT_BUTTON: string = CALL_SMS["editButton"] as string;

// An account that the variables set, each of its fields by its own.
const ACCOUNT: SendingEnvironmentCase = getSendingEnvironmentCase(
  "twilio",
  "an account for calls and SMS",
);
const ENV_SID: string = ACCOUNT.answer["accountSid"] as string;
const SAVED_SID: string = "AC11111111111111111111111111111111";

// The Twilio account an admin saved, which the page reads for its own card.
const SAVED: Record<string, unknown> = {
  twilioAccountSID: SAVED_SID,
  twilioPrimaryPhoneNumber: "+15550001111",
};

// What GET /global-config/twilio-environment answers, per test.
let environmentAnswer: () => Promise<
  HTTPResponse<JSONObject> | HTTPErrorResponse
>;
let fetchSpy: jest.SpyInstance;

interface ItemCall {
  modelType: { new (): BaseModel };
  id: ObjectID;
  select: Record<string, unknown>;
}

async function answerGetItem(options: unknown): Promise<unknown> {
  const call: ItemCall = options as ItemCall;
  const item: BaseModel = new call.modelType();

  (item as unknown as Record<string, unknown>)["_id"] = call.id.toString();
  Object.assign(item, SAVED);

  return item;
}

// What the server answers in the case of this name, one its own test holds it to.
function answerAs(name: string): () => Promise<HTTPResponse<JSONObject>> {
  return answerSendingEnvironmentAs("twilio", name);
}

// What the server says is wrong with the variables in the case of this name.
function problemsOf(name: string): Array<string> {
  return getSendingEnvironmentCase("twilio", name).answer[
    "problems"
  ] as Array<string>;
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
    resources: { en: { translation: ENGLISH } },
    interpolation: { escapeValue: false },
  });

  render(
    <I18nextProvider i18n={instance}>
      <CallSmsSettings />
    </I18nextProvider>,
  );

  await settle();
}

async function environmentCard(): Promise<HTMLElement> {
  await waitFor(
    () => {
      expect(
        screen.getByTestId(SERVER_TWILIO_ENVIRONMENT_CARD_TEST_ID),
      ).toBeVisible();
    },
    { timeout: WAIT_FOR_TIMEOUT },
  );

  return screen.getByTestId(SERVER_TWILIO_ENVIRONMENT_CARD_TEST_ID);
}

// The value a Detail field shows, found by its title.
function fieldValue(card: HTMLElement, title: string): string {
  const label: HTMLElement = within(card).getByText(title);
  const field: HTMLElement | null = label.closest("[id]")
    ? (label.closest("[id]") as HTMLElement)
    : label.parentElement;

  return (field?.parentElement?.textContent || "").trim();
}

async function savedCardEditButton(): Promise<HTMLElement> {
  let button: HTMLElement | null = null;

  await waitFor(
    () => {
      button = screen.getByRole("button", { name: EDIT_BUTTON });
      expect(button).toBeVisible();
    },
    { timeout: WAIT_FOR_TIMEOUT },
  );

  return button as unknown as HTMLElement;
}

beforeEach(() => {
  mockGetItem.mockReset();
  mockGetItem.mockImplementation(answerGetItem);

  // Everyone in the admin dashboard is a master admin.
  getJestSpyOn(UserUtil, "isMasterAdmin").mockReturnValue(true);

  environmentAnswer = answerAs("nothing is set");

  fetchSpy = getJestSpyOn(API, "fetch").mockImplementation(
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

describe("set by environment variables", () => {
  test("asks the server once, with a GET to its route", async () => {
    environmentAnswer = answerAs(ACCOUNT.name);

    await renderPage();
    await environmentCard();

    const calls: Array<unknown> = fetchSpy.mock.calls
      .map((call: Array<unknown>): unknown => {
        return call[0];
      })
      .filter((options: unknown): boolean => {
        return String((options as { url: URL }).url).endsWith(
          SERVER_TWILIO_ENVIRONMENT_ROUTE,
        );
      });

    expect(calls).toHaveLength(1);
    expect((calls[0] as { method: HTTPMethod }).method).toBe(HTTPMethod.GET);
    expect(String((calls[0] as { url: URL }).url)).toBe(
      URL.fromURL(APP_API_URL).toString().replace(/\/$/, "") +
        SERVER_TWILIO_ENVIRONMENT_ROUTE,
    );
  });

  test("shows the variables' account in place of the saved one, each field with its variable, and no Edit button", async () => {
    environmentAnswer = answerAs(ACCOUNT.name);

    await renderPage();

    const card: HTMLElement = await environmentCard();

    expect(within(card).getByText(CALL_SMS["cardTitle"]!)).toBeVisible();
    expect(
      within(card).getByText(
        "Set by GLOBAL_TWILIO_* in config.env (twilio in the Helm chart's values). Change it there and restart OneUptime.",
      ),
    ).toBeVisible();
    expect(within(card).getByText(ENV_SID)).toBeVisible();
    expect(within(card).getByText("Calls and SMS")).toBeVisible();
    expect(within(card).getByText(CALL_SMS["authTokenSet"]!)).toBeVisible();

    // Each field names the variable that sets it.
    for (const variable of [
      "GLOBAL_TWILIO_USED_FOR",
      "GLOBAL_TWILIO_ACCOUNT_SID",
      "GLOBAL_TWILIO_AUTH_TOKEN",
      "GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER",
      "GLOBAL_TWILIO_SMS_PHONE_NUMBERS",
      "GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS",
    ]) {
      expect(within(card).getByText(variable)).toBeVisible();
    }

    // Nothing to edit here, and the saved account is not shown at all.
    expect(within(card).queryAllByRole("button")).toEqual([]);
    expect(screen.queryByRole("button", { name: EDIT_BUTTON })).toBeNull();
    expect(screen.queryByText(SAVED_SID)).toBeNull();
    expect(
      screen.queryByText(CALL_SMS["cardDescription"]!),
    ).not.toBeInTheDocument();
    // Nothing to warn about.
    expect(
      within(card).queryByText(CALL_SMS["environmentProblemsTitle"]!),
    ).toBeNull();
  });

  test("used for SMS only: the SMS numbers, and no numbers to make calls from", async () => {
    environmentAnswer = answerAs("an account for SMS only");

    await renderPage();

    const card: HTMLElement = await environmentCard();

    expect(within(card).getByText("SMS only")).toBeVisible();
    expect(
      within(card).getByText("GLOBAL_TWILIO_SMS_PHONE_NUMBERS"),
    ).toBeVisible();
    expect(
      within(card).queryByText("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER"),
    ).toBeNull();
    expect(
      within(card).queryByText("GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS"),
    ).toBeNull();
  });

  test("with something wrong: that it sends nothing until it is fixed, and each problem, by the variable's name", async () => {
    environmentAnswer = answerAs("an account with wrong values");

    await renderPage();

    const card: HTMLElement = await environmentCard();
    const problems: Array<string> = problemsOf("an account with wrong values");

    expect(
      within(card).getByText(CALL_SMS["environmentProblemsTitle"]!),
    ).toBeVisible();
    expect(problems.length).toBeGreaterThan(1);
    /*
     * English, by the variables' names: isolated, so in Persian or Arabic
     * each line still reads left to right, its full stop at its end (#7804).
     */
    for (const problem of problems) {
      expect(problem).toContain("GLOBAL_TWILIO_");
      expect(within(card).getByText(problem)).toBeVisible();
      expect(within(card).getByText(problem).tagName).toBe("BDI");
    }
    // Still no Edit button: the account is fixed where the variables are set.
    expect(screen.queryByRole("button", { name: EDIT_BUTTON })).toBeNull();
  });
});

describe("not set by environment variables", () => {
  test("the saved account and its Edit button, with nothing to warn about", async () => {
    environmentAnswer = answerAs("nothing is set");

    await renderPage();

    expect(await savedCardEditButton()).toBeEnabled();
    expect(
      screen.queryByTestId(SERVER_TWILIO_ENVIRONMENT_CARD_TEST_ID),
    ).toBeNull();
    expect(
      screen.queryByTestId(SERVER_TWILIO_ENVIRONMENT_UNUSED_TEST_ID),
    ).toBeNull();
    expect(screen.getByText(CALL_SMS["cardDescription"]!)).toBeVisible();
  });

  test("variables set without the account SID: the saved account stays editable, under a warning that names them", async () => {
    environmentAnswer = answerAs("several variables without the account");

    await renderPage();

    expect(await savedCardEditButton()).toBeEnabled();

    const warning: HTMLElement = screen.getByTestId(
      SERVER_TWILIO_ENVIRONMENT_UNUSED_TEST_ID,
    );

    expect(
      within(warning).getByText(CALL_SMS["environmentUnusedTitle"]!),
    ).toBeVisible();
    const line: HTMLElement = within(warning).getByText(
      problemsOf("several variables without the account")[0]!,
    );

    expect(line).toBeVisible();
    // The server's English line keeps its own direction in Persian or Arabic.
    expect(line.tagName).toBe("BDI");
  });

  test.each([
    [
      "answers with an error",
      async (): Promise<HTTPErrorResponse> => {
        return new HTTPErrorResponse(500, { message: "Server error" }, {});
      },
    ],
    [
      "cannot be reached",
      async (): Promise<never> => {
        throw new Error("Network error");
      },
    ],
  ] as Array<[string, () => Promise<HTTPErrorResponse>]>)(
    "a server that %s: the page as it was, the saved account and its Edit button",
    async (_case: string, answer: () => Promise<HTTPErrorResponse>) => {
      environmentAnswer = answer;

      await renderPage();

      expect(await savedCardEditButton()).toBeEnabled();
      expect(
        screen.queryByTestId(SERVER_TWILIO_ENVIRONMENT_CARD_TEST_ID),
      ).toBeNull();
      expect(
        screen.queryByTestId(SERVER_TWILIO_ENVIRONMENT_UNUSED_TEST_ID),
      ).toBeNull();
    },
  );

  test("until the server says, neither account and no Edit button: the card's title over a loader", async () => {
    environmentAnswer = (): Promise<never> => {
      return new Promise<never>(() => {
        // Never answers.
      });
    };

    await renderPage();

    const loading: HTMLElement = screen.getByTestId(
      SERVER_TWILIO_ENVIRONMENT_LOADING_TEST_ID,
    );

    expect(within(loading).getByText(CALL_SMS["cardTitle"]!)).toBeVisible();
    expect(screen.queryByRole("button", { name: EDIT_BUTTON })).toBeNull();
    expect(
      screen.queryByTestId(SERVER_TWILIO_ENVIRONMENT_CARD_TEST_ID),
    ).toBeNull();
  });
});

describe("the field values", () => {
  test("the auth token reads Set", async () => {
    environmentAnswer = answerAs(ACCOUNT.name);

    await renderPage();

    const card: HTMLElement = await environmentCard();

    expect(fieldValue(card, "Twilio Auth Token")).toContain(
      CALL_SMS["authTokenSet"],
    );
  });

  test("an auth token that is missing reads Not set", async () => {
    environmentAnswer = answerAs("an account of which nothing else is said");

    await renderPage();

    const card: HTMLElement = await environmentCard();

    expect(fieldValue(card, "Twilio Auth Token")).toContain(
      CALL_SMS["authTokenNotSet"],
    );
  });

  /*
   * A value as written in its variable keeps its own direction in a
   * right-to-left page (#7804): Detail isolates the SID, a text value
   * (IsolatedText). A word for a value is the page's own, and reads in the
   * page's direction - a <bdi> would turn a translated phrase around.
   */
  test("the account SID as written is isolated; Used For and the token's Set are the page's words", async () => {
    environmentAnswer = answerAs(ACCOUNT.name);

    await renderPage();

    const card: HTMLElement = await environmentCard();

    expect(within(card).getByText(ENV_SID).tagName).toBe("BDI");
    expect(within(card).getByText("Calls and SMS").tagName).not.toBe("BDI");
    expect(within(card).getByText(CALL_SMS["authTokenSet"]!).tagName).not.toBe(
      "BDI",
    );
  });
});

/*
 * The variables are server settings, not a record: there is no ID or
 * creation time to put on a line under the fields, so Detail draws none, and
 * the card needs no switch to turn it off (#7775: showRecordLine={false} is
 * the custom fields card's alone, by RecordIdLineGuard).
 */
describe("not a record", () => {
  test("its fields, with no ID or Created line under them", async () => {
    environmentAnswer = answerAs(ACCOUNT.name);

    await renderPage();

    const card: HTMLElement = await environmentCard();

    // The fields are drawn, down to the last one...
    expect(
      within(card).getByText("GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS"),
    ).toBeVisible();
    // ...and nothing under them.
    expect(within(card).queryByTestId("detail-record-line")).toBeNull();
    expect(within(card).queryByTestId("detail-id-line")).toBeNull();
    expect(within(card).queryByTestId("detail-created-at")).toBeNull();
  });
});
