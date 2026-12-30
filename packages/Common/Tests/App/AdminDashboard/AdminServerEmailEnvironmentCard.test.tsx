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
 * ADMIN DASHBOARD > SETTINGS > EMAILS, WHEN ENVIRONMENT VARIABLES SET THE
 * SERVER'S EMAIL SETTINGS (#7738) - on the real page, cards and Detail, in
 * the Admin Dashboard's own English; only the network, the page chrome and
 * the side menu are stand-ins.
 *
 * Once GLOBAL_EMAIL_SERVER_TYPE is set, the page shows the settings the
 * variables set in place of the saved ones: each field with the variable
 * that sets it, whether each password or key is set (never its value),
 * what is wrong with them, what they set that nothing reads, and no Edit
 * button - the server refuses the write. Variables set without it are read
 * by nothing: the saved settings stay, editable, under a warning that names
 * them. A server that cannot say keeps the page as it was. The Admin
 * Notification Email is not the variables' and stays editable throughout.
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

import EmailSettings from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/Email/Index";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import {
  SERVER_EMAIL_ENVIRONMENT_CARD_TEST_ID,
  SERVER_EMAIL_ENVIRONMENT_FIELD_TITLES,
  SERVER_EMAIL_ENVIRONMENT_IGNORED_TEST_ID,
  SERVER_EMAIL_ENVIRONMENT_LOADING_TEST_ID,
  SERVER_EMAIL_ENVIRONMENT_UNUSED_TEST_ID,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/Email/ServerEmailEnvironmentCard";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { EmailServerType } from "../../../Models/DatabaseModels/GlobalConfig";
import Hostname from "../../../Types/API/Hostname";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPMethod from "../../../Types/API/HTTPMethod";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import Email from "../../../Types/Email";
import {
  SERVER_EMAIL_ENVIRONMENT_ROUTE,
  ServerEmailEnvironmentVariable,
} from "../../../Types/Email/ServerEmailEnvironment";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Port from "../../../Types/Port";
import { APP_API_URL } from "../../../UI/Config";
import API from "../../../UI/Utils/API/API";
import UserUtil from "../../../UI/Utils/User";
import {
  answerSendingEnvironmentAs,
  getSendingEnvironmentCase,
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

const EMAIL: Record<string, string> = (
  (ENGLISH["pages"] as Locale)["settings"] as Locale
)["email"] as Record<string, string>;

// The saved settings' Edit buttons, which the variables' settings never have.
const SAVED_EDIT_BUTTONS: Array<string> = [
  EMAIL["serverEditButton"]!,
  EMAIL["smtpEditButton"]!,
];

// The mail server's password in every environment below that sets one.
const PASSWORD: string = "the-password";
const SAVED_HOST: string = "saved-smtp.example.com";

// The settings an admin saved, which the page reads for its own cards.
const SAVED: Record<string, unknown> = {
  emailServerType: EmailServerType.CustomSMTP,
  smtpHost: new Hostname(SAVED_HOST),
  smtpPort: new Port(25),
  smtpUsername: "saved-user",
  smtpFromEmail: new Email("saved@example.com"),
  smtpFromName: "Saved Sender",
  adminNotificationEmail: new Email("admin@example.com"),
};

// What GET /global-config/email-environment answers, per test.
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

// What the server answers in the case of this name.
function answerAs(name: string): () => Promise<HTTPResponse<JSONObject>> {
  return answerSendingEnvironmentAs("email", name);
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
      <EmailSettings />
    </I18nextProvider>,
  );

  await settle();
}

async function environmentCard(): Promise<HTMLElement> {
  await waitFor(
    () => {
      expect(
        screen.getByTestId(SERVER_EMAIL_ENVIRONMENT_CARD_TEST_ID),
      ).toBeVisible();
    },
    { timeout: WAIT_FOR_TIMEOUT },
  );

  return screen.getByTestId(SERVER_EMAIL_ENVIRONMENT_CARD_TEST_ID);
}

/*
 * The value a Detail field shows, found by the variable that sets it - the
 * field's description, which only that field has.
 */
function fieldValue(card: HTMLElement, variable: string): string {
  const description: HTMLElement = within(card).getByText(variable);
  let field: HTMLElement | null = description.parentElement;

  // Up to the element that holds the title, the description and the value.
  while (
    field &&
    !(field.textContent || "").includes(
      SERVER_EMAIL_ENVIRONMENT_FIELD_TITLES[
        variable as ServerEmailEnvironmentVariable
      ],
    )
  ) {
    field = field.parentElement;
  }

  while (field && (field.textContent || "").trim() === variable) {
    field = field.parentElement;
  }

  return (field?.parentElement?.textContent || "")
    .replace(variable, "")
    .replace(
      SERVER_EMAIL_ENVIRONMENT_FIELD_TITLES[
        variable as ServerEmailEnvironmentVariable
      ],
      "",
    )
    .trim();
}

async function savedCardEditButton(name: string): Promise<HTMLElement> {
  let button: HTMLElement | null = null;

  await waitFor(
    () => {
      button = screen.getByRole("button", { name: name });
      expect(button).toBeVisible();
    },
    { timeout: WAIT_FOR_TIMEOUT },
  );

  return button as unknown as HTMLElement;
}

function expectNoSavedSettingsEditButton(): void {
  for (const name of SAVED_EDIT_BUTTONS) {
    expect(screen.queryByRole("button", { name: name })).toBeNull();
  }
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

      if (url.endsWith(SERVER_EMAIL_ENVIRONMENT_ROUTE)) {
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
    environmentAnswer = answerAs("a mail server");

    await renderPage();
    await environmentCard();

    const calls: Array<unknown> = fetchSpy.mock.calls
      .map((call: Array<unknown>): unknown => {
        return call[0];
      })
      .filter((options: unknown): boolean => {
        return String((options as { url: URL }).url).endsWith(
          SERVER_EMAIL_ENVIRONMENT_ROUTE,
        );
      });

    expect(calls).toHaveLength(1);
    expect((calls[0] as { method: HTTPMethod }).method).toBe(HTTPMethod.GET);
    expect(String((calls[0] as { url: URL }).url)).toBe(
      URL.fromURL(APP_API_URL).toString().replace(/\/$/, "") +
        SERVER_EMAIL_ENVIRONMENT_ROUTE,
    );
  });

  test("shows the variables' mail server in place of the saved one, each field with its variable, and no Edit button", async () => {
    environmentAnswer = answerAs("a mail server");

    await renderPage();

    const card: HTMLElement = await environmentCard();

    expect(within(card).getByText(EMAIL["serverCardTitle"]!)).toBeVisible();
    expect(
      within(card).getByText(
        "Set by GLOBAL_EMAIL_* in config.env (email in the Helm chart's values). Change it there and restart OneUptime.",
      ),
    ).toBeVisible();

    // Each field names the variable that sets it, in the order the page lists them.
    const variables: Array<string> = [
      "GLOBAL_EMAIL_SERVER_TYPE",
      "GLOBAL_EMAIL_SMTP_TRANSPORT",
      "GLOBAL_EMAIL_SMTP_HOST",
      "GLOBAL_EMAIL_SMTP_PORT",
      "GLOBAL_EMAIL_SMTP_REQUIRE_TLS",
      "GLOBAL_EMAIL_SMTP_AUTH_TYPE",
      "GLOBAL_EMAIL_SMTP_USERNAME",
      "GLOBAL_EMAIL_SMTP_PASSWORD",
      "GLOBAL_EMAIL_FROM_EMAIL",
      "GLOBAL_EMAIL_FROM_NAME",
    ];

    for (const variable of variables) {
      expect(within(card).getByText(variable)).toBeVisible();
    }

    const text: string = card.textContent || "";
    const positions: Array<number> = variables.map(
      (variable: string): number => {
        return text.indexOf(variable);
      },
    );

    expect(positions).toEqual(
      [...positions].sort((a: number, b: number) => {
        return a - b;
      }),
    );

    // Each value as the saved card would read it.
    expect(fieldValue(card, "GLOBAL_EMAIL_SERVER_TYPE")).toBe("Custom SMTP");
    expect(fieldValue(card, "GLOBAL_EMAIL_SMTP_TRANSPORT")).toBe("SMTP");
    expect(fieldValue(card, "GLOBAL_EMAIL_SMTP_HOST")).toBe("smtp.example.com");
    expect(fieldValue(card, "GLOBAL_EMAIL_SMTP_PORT")).toBe("587");
    expect(fieldValue(card, "GLOBAL_EMAIL_SMTP_REQUIRE_TLS")).toBe("Yes");
    expect(fieldValue(card, "GLOBAL_EMAIL_SMTP_AUTH_TYPE")).toBe(
      "Username and Password",
    );
    expect(fieldValue(card, "GLOBAL_EMAIL_SMTP_USERNAME")).toBe(
      "alerts@example.com",
    );
    expect(fieldValue(card, "GLOBAL_EMAIL_SMTP_PASSWORD")).toBe(
      EMAIL["environmentValueSet"],
    );
    expect(fieldValue(card, "GLOBAL_EMAIL_FROM_EMAIL")).toBe(
      "alerts@example.com",
    );
    expect(fieldValue(card, "GLOBAL_EMAIL_FROM_NAME")).toBe("Example Alerts");

    // Nothing to edit here, and the saved settings are not shown at all.
    expect(within(card).queryAllByRole("button")).toEqual([]);
    expectNoSavedSettingsEditButton();
    expect(screen.queryByText(SAVED_HOST)).toBeNull();
    expect(screen.queryByText(EMAIL["smtpCardTitle"]!)).toBeNull();
    expect(
      screen.queryByText(EMAIL["serverCardDescription"]!),
    ).not.toBeInTheDocument();
    // Never the password: the server does not send it, and nothing draws it.
    expect(document.body.textContent).not.toContain(PASSWORD);
    // Nothing to warn about.
    expect(
      within(card).queryByText(EMAIL["environmentProblemsTitle"]!),
    ).toBeNull();
    expect(
      screen.queryByTestId(SERVER_EMAIL_ENVIRONMENT_IGNORED_TEST_ID),
    ).toBeNull();
  });

  test("the Admin Notification Email is not the variables': still shown, still editable", async () => {
    environmentAnswer = answerAs("a mail server");

    await renderPage();
    await environmentCard();

    expect(
      await savedCardEditButton(EMAIL["adminNotificationEditButton"]!),
    ).toBeEnabled();
    expect(
      screen.getByRole("heading", {
        name: EMAIL["adminNotificationCardTitle"]!,
      }),
    ).toBeVisible();
    expect(screen.getByText("admin@example.com")).toBeVisible();
  });

  test("SendGrid: its own name, and whether the API key is set", async () => {
    environmentAnswer = answerAs("SendGrid alone");

    await renderPage();

    const card: HTMLElement = await environmentCard();

    expect(fieldValue(card, "GLOBAL_EMAIL_SERVER_TYPE")).toBe("SendGrid");
    expect(fieldValue(card, "GLOBAL_EMAIL_SENDGRID_API_KEY")).toBe(
      EMAIL["environmentValueSet"],
    );
    expect(within(card).queryByText("GLOBAL_EMAIL_SMTP_HOST")).toBeNull();
    expect(document.body.textContent).not.toContain("the-api-key");
  });

  test("Amazon SES signed in as the server's IAM role: no keys to set, and the Region", async () => {
    environmentAnswer = answerAs("Amazon SES with the server's role alone");

    await renderPage();

    const card: HTMLElement = await environmentCard();

    expect(fieldValue(card, "GLOBAL_EMAIL_SERVER_TYPE")).toBe("Amazon SES");
    expect(
      fieldValue(card, "GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE"),
    ).toBe("This Server's IAM Role");
    expect(fieldValue(card, "GLOBAL_EMAIL_AMAZON_SES_REGION")).toBe(
      "us-east-1",
    );
    expect(
      within(card).queryByText("GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID"),
    ).toBeNull();
    expect(
      within(card).queryByText("GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY"),
    ).toBeNull();
    // Left empty, the name is the product's: nothing wrong.
    expect(fieldValue(card, "GLOBAL_EMAIL_FROM_NAME")).toBe(
      EMAIL["environmentValueNotSet"],
    );
    expect(
      within(card).queryByText(EMAIL["environmentProblemsTitle"]!),
    ).toBeNull();
  });

  test("Microsoft Graph: the OAuth app, its secret only as set, and no mail server", async () => {
    environmentAnswer = answerAs("Microsoft Graph alone");

    await renderPage();

    const card: HTMLElement = await environmentCard();

    expect(fieldValue(card, "GLOBAL_EMAIL_SMTP_TRANSPORT")).toBe(
      "Microsoft Graph",
    );
    expect(fieldValue(card, "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID")).toBe(
      "client-1",
    );
    expect(fieldValue(card, "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET")).toBe(
      EMAIL["environmentValueSet"],
    );
    expect(within(card).queryByText("GLOBAL_EMAIL_SMTP_HOST")).toBeNull();
    expect(document.body.textContent).not.toContain("the-client-secret");
  });

  /*
   * Each problem is English, by the variables' names: isolated, so in Persian
   * or Arabic its line still reads left to right, its full stop at its end.
   */
  test.each([
    ["a mail server with wrong values", 7],
    ["a mail server without its password", 1],
  ])(
    "%s: that it sends nothing until it is fixed, and each problem, by the variable's name",
    async (name: string, count: number) => {
      environmentAnswer = answerAs(name);

      await renderPage();

      const card: HTMLElement = await environmentCard();
      const problems: Array<string> = getSendingEnvironmentCase("email", name)
        .answer["problems"] as Array<string>;

      expect(
        within(card).getByText(EMAIL["environmentProblemsTitle"]!),
      ).toBeVisible();
      expect(problems).toHaveLength(count);

      for (const problem of problems) {
        expect(problem).toContain("GLOBAL_EMAIL_");
        expect(within(card).getByText(problem)).toBeVisible();
        expect(within(card).getByText(problem).tagName).toBe("BDI");
      }

      // Still no Edit button: the settings are fixed where the variables are set.
      expectNoSavedSettingsEditButton();
    },
  );

  test("what is left empty is shown as not set, and a switch as off", async () => {
    environmentAnswer = answerAs("a mail server without its password");

    await renderPage();

    const card: HTMLElement = await environmentCard();

    expect(fieldValue(card, "GLOBAL_EMAIL_SMTP_PASSWORD")).toBe(
      EMAIL["environmentValueNotSet"],
    );
    expect(fieldValue(card, "GLOBAL_EMAIL_SMTP_REQUIRE_TLS")).toBe("No");
  });

  test("a type that is not one: as written, beside the problem that says so", async () => {
    environmentAnswer = answerAs("a type that is none");

    await renderPage();

    const card: HTMLElement = await environmentCard();

    expect(fieldValue(card, "GLOBAL_EMAIL_SERVER_TYPE")).toBe("postfix");
    // As written, isolated: its own direction in a right-to-left language.
    expect(within(card).getByText("postfix").tagName).toBe("BDI");
    expect(
      within(card).getByText(
        'GLOBAL_EMAIL_SERVER_TYPE must be custom-smtp, sendgrid, amazon-ses, mailgun, postmark or resend, not "postfix".',
      ),
    ).toBeVisible();
    expectNoSavedSettingsEditButton();
  });

  test("variables the chosen settings do not read: named, as changing nothing", async () => {
    environmentAnswer = answerAs("SendGrid, and a mail server beside it");

    await renderPage();

    const card: HTMLElement = await environmentCard();
    const ignored: HTMLElement = within(card).getByTestId(
      SERVER_EMAIL_ENVIRONMENT_IGNORED_TEST_ID,
    );

    expect(
      within(ignored).getByText(EMAIL["environmentIgnoredTitle"]!),
    ).toBeVisible();
    expect(within(ignored).getByText("GLOBAL_EMAIL_SMTP_HOST")).toBeVisible();
    expect(within(ignored).getByText("GLOBAL_EMAIL_SMTP_PORT")).toBeVisible();
    expect(
      within(card).queryByText(EMAIL["environmentProblemsTitle"]!),
    ).toBeNull();
    expect(document.body.textContent).not.toContain("the-api-key");
  });
});

describe("not set by environment variables", () => {
  test("the saved settings and their Edit buttons, with nothing to warn about", async () => {
    environmentAnswer = answerAs("nothing is set");

    await renderPage();

    for (const name of SAVED_EDIT_BUTTONS) {
      expect(await savedCardEditButton(name)).toBeEnabled();
    }

    expect(
      screen.queryByTestId(SERVER_EMAIL_ENVIRONMENT_CARD_TEST_ID),
    ).toBeNull();
    expect(
      screen.queryByTestId(SERVER_EMAIL_ENVIRONMENT_UNUSED_TEST_ID),
    ).toBeNull();
    expect(screen.getByText(EMAIL["serverCardDescription"]!)).toBeVisible();
  });

  test("variables set without the type: the saved settings stay editable, under a warning that names them", async () => {
    environmentAnswer = answerAs("several variables without the type");

    await renderPage();

    expect(await savedCardEditButton(EMAIL["serverEditButton"]!)).toBeEnabled();

    const warning: HTMLElement = screen.getByTestId(
      SERVER_EMAIL_ENVIRONMENT_UNUSED_TEST_ID,
    );

    expect(
      within(warning).getByText(EMAIL["environmentUnusedTitle"]!),
    ).toBeVisible();
    expect(
      within(warning).getByText(
        "GLOBAL_EMAIL_FROM_EMAIL, GLOBAL_EMAIL_SMTP_HOST and GLOBAL_EMAIL_SMTP_PASSWORD are set, but GLOBAL_EMAIL_SERVER_TYPE is not, so nothing reads them: the email settings saved in the Admin Dashboard are used. Set GLOBAL_EMAIL_SERVER_TYPE too, or remove them.",
      ),
    ).toBeVisible();
    expect(document.body.textContent).not.toContain(PASSWORD);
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
    [
      "answers with something that is not the answer",
      async (): Promise<HTTPResponse<JSONObject>> => {
        return new HTTPResponse<JSONObject>(
          200,
          { isSetByEnvironment: "yes" } as JSONObject,
          {},
        );
      },
    ],
  ] as Array<[string, () => Promise<HTTPErrorResponse>]>)(
    "a server that %s: the page as it was, the saved settings and their Edit buttons",
    async (_case: string, answer: () => Promise<HTTPErrorResponse>) => {
      environmentAnswer = answer;

      await renderPage();

      for (const name of SAVED_EDIT_BUTTONS) {
        expect(await savedCardEditButton(name)).toBeEnabled();
      }

      expect(
        screen.queryByTestId(SERVER_EMAIL_ENVIRONMENT_CARD_TEST_ID),
      ).toBeNull();
      expect(
        screen.queryByTestId(SERVER_EMAIL_ENVIRONMENT_UNUSED_TEST_ID),
      ).toBeNull();
    },
  );

  test("until the server says, neither settings and no Edit button: the card's title over a loader", async () => {
    environmentAnswer = (): Promise<never> => {
      return new Promise<never>(() => {
        // Never answers.
      });
    };

    await renderPage();

    const loading: HTMLElement = await waitFor(
      () => {
        return screen.getByTestId(SERVER_EMAIL_ENVIRONMENT_LOADING_TEST_ID);
      },
      { timeout: WAIT_FOR_TIMEOUT },
    );

    expect(within(loading).getByText(EMAIL["serverCardTitle"]!)).toBeVisible();
    expectNoSavedSettingsEditButton();
    expect(
      screen.queryByTestId(SERVER_EMAIL_ENVIRONMENT_CARD_TEST_ID),
    ).toBeNull();
  });
});

/*
 * #7460: Server Setup's "Set up email" opened Settings > Emails on four
 * cards, two of whose Edit buttons came before the mail server's. It opens
 * the page in the form of the server that sends the email - Edit SMTP
 * Config, or the provider's - once, and takes ?set-up=email off the
 * address, so the page opened again opens as it always has.
 */
describe("opened from Server Setup's Set up email", () => {
  afterEach(() => {
    window.history.replaceState({}, "", "/");
  });

  async function dialogTitled(name: string): Promise<HTMLElement> {
    let dialog: HTMLElement | null = null;

    await waitFor(
      () => {
        dialog = screen.getByRole("dialog", { name: name });
        expect(dialog).toBeVisible();
      },
      { timeout: WAIT_FOR_TIMEOUT },
    );

    return dialog as unknown as HTMLElement;
  }

  test("opens the mail server's form, and only it, and takes set-up=email off the address", async () => {
    window.history.replaceState({}, "", "/admin/settings/smtp?set-up=email");
    environmentAnswer = answerAs("nothing is set");

    await renderPage();

    expect(await dialogTitled(EMAIL["smtpEditButton"]!)).toBeVisible();
    expect(screen.getAllByRole("dialog")).toHaveLength(1);
    expect(window.location.pathname).toBe("/admin/settings/smtp");
    expect(window.location.search).toBe("");
  });

  test("on a server that sends through SendGrid: SendGrid's form", async () => {
    window.history.replaceState({}, "", "/admin/settings/smtp?set-up=email");
    environmentAnswer = answerAs("nothing is set");
    mockGetItem.mockImplementation(async (options: unknown) => {
      const item: unknown = await answerGetItem(options);

      Object.assign(item as Record<string, unknown>, {
        emailServerType: EmailServerType.Sendgrid,
      });

      return item;
    });

    await renderPage();

    expect(await dialogTitled(EMAIL["sendgridEditButton"]!)).toBeVisible();
    expect(screen.getAllByRole("dialog")).toHaveLength(1);
  });

  test("opened as usual: the cards, and no form until an Edit is pressed", async () => {
    window.history.replaceState({}, "", "/admin/settings/smtp");
    environmentAnswer = answerAs("nothing is set");

    await renderPage();

    expect(await savedCardEditButton(EMAIL["smtpEditButton"]!)).toBeEnabled();
    await settle();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("set by environment variables: nothing here to edit, so nothing opens", async () => {
    window.history.replaceState({}, "", "/admin/settings/smtp?set-up=email");
    environmentAnswer = answerAs("a mail server");

    await renderPage();
    await environmentCard();
    await settle();

    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("the Admin Notification Email comes after everything that makes email work", async () => {
    environmentAnswer = answerAs("nothing is set");

    await renderPage();
    await savedCardEditButton(EMAIL["adminNotificationEditButton"]!);

    const editButtons: Array<string> = screen
      .getAllByRole("button")
      .map((button: HTMLElement) => {
        return (button.textContent || "").trim();
      })
      .filter((name: string) => {
        return [
          EMAIL["serverEditButton"],
          EMAIL["smtpEditButton"],
          EMAIL["adminNotificationEditButton"],
        ].includes(name);
      });

    expect(editButtons).toEqual([
      EMAIL["serverEditButton"],
      EMAIL["smtpEditButton"],
      EMAIL["adminNotificationEditButton"],
    ]);
  });

  test("the other ways to be told of an outage are one click away, and not on this page (#18913)", async () => {
    await renderPage();
    await savedCardEditButton(EMAIL["adminNotificationEditButton"]!);

    expect(
      screen.getByText(/also tell you of an outage by push, SMS, Slack/),
    ).toBeVisible();
    expect(
      screen.getByRole("link", { name: "Outage Notifications" }),
    ).toHaveAttribute(
      "href",
      String(RouteMap[PageMap.HEALTH_OUTAGE_NOTIFICATIONS]),
    );

    for (const name of ["Outage Notifications", "Alert Destinations"]) {
      expect(screen.queryByRole("heading", { name: name })).toBeNull();
    }
  });
});

describe("the field titles", () => {
  test("one for each variable, each a title the Admin Dashboard already shows", () => {
    expect(Object.keys(SERVER_EMAIL_ENVIRONMENT_FIELD_TITLES).sort()).toEqual(
      Object.values(ServerEmailEnvironmentVariable).sort(),
    );

    for (const title of Object.values(SERVER_EMAIL_ENVIRONMENT_FIELD_TITLES)) {
      expect({ title, isKey: title in ENGLISH }).toEqual({
        title,
        isKey: true,
      });
    }
  });
});
