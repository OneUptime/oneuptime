import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import User from "../../../Models/DatabaseModels/User";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import * as UIConfig from "../../../UI/Config";
import API from "../../../UI/Utils/API/API";
import ModelAPI, {
  ModelAPIHttpResponse,
} from "../../../UI/Utils/ModelAPI/ModelAPI";
import LoginUtil from "../../../UI/Utils/Login";
import Navigation from "../../../UI/Utils/Navigation";
import UiAnalytics from "../../../UI/Utils/Analytics";
import UserUtil from "../../../UI/Utils/User";
import i18n from "../../../../App/FeatureSet/Accounts/src/Utils/i18n";
import RegisterPage from "../../../../App/FeatureSet/Accounts/src/Pages/Register";
import {
  FIRST_ACCOUNT_ANSWER_TIMEOUT_IN_MS,
  fetchIsAwaitingFirstAccount,
} from "../../../../App/FeatureSet/Accounts/src/Utils/FirstAccount";
import { FIRST_ACCOUNT_API_URL } from "../../../../App/FeatureSet/Accounts/src/Utils/ApiPaths";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import { IDENTITY_URL } from "../../../UI/Config";
import en from "../../../../App/FeatureSet/Accounts/src/Locales/en.json";
import { FIRST_ADMIN_SETUP_LINK_TEST_ID } from "../../../../App/FeatureSet/Accounts/src/Components/FirstAdminSetupLink/FirstAdminSetupLink";
import {
  SETUP_TOKEN_MISC_DATA_KEY,
  SETUP_TOKEN_QUERY_PARAM,
} from "../../../Types/Accounts/FirstAdminSetup";
import { SIGN_UP_TWO_FACTOR_REQUIRED_FIELD } from "../../../Types/Accounts/MasterAdminTwoFactorRequirement";

jest.mock("../../../UI/Config", () => {
  return {
    ...(jest.requireActual(
      "../../../UI/Config",
    ) as typeof import("../../../UI/Config")),
    __esModule: true,
    BILLING_ENABLED: false,
    CAPTCHA_ENABLED: false,
    // Google sign-up is offered wherever the server has an account.
    GoogleSignInClientId: "register-self-hosted",
  };
});

/*
 * The register page on a self-hosted server (#5229's follow-ups). It read
 * like OneUptime Cloud's - "Join thousands of businesses ...", "No credit
 * card required." - on a server its own admin had just installed, and the
 * first person through never learned that their account would run it.
 *
 *   - OneUptime Cloud (billing on): as before, and it never asks the server.
 *   - A self-hosted server: no line under the title (the UI review took out
 *     "Create your account on this OneUptime server.", which only said the
 *     title again), and no card line.
 *   - A self-hosted server with no account yet (POST /identity/first-account
 *     says so): the account made here becomes its admin, and there is
 *     nobody to sign in as, so the way to sign in is not offered. Only the
 *     setup link the install printed (?setup= and the server's setup token,
 *     #12837) creates it: opened without one, the page says where the link
 *     is, and draws no form the server would refuse. With one, the sign-up
 *     carries the token, and offers no Google or Microsoft sign-up, which
 *     would carry none.
 *   - Until the server answers, the page draws nothing of its own: never a
 *     line or a "Sign in." link that the answer then takes away.
 */

type FirstAccountAnswer =
  | "yes"
  | "no"
  | "error"
  | "throws"
  | "other-shape"
  | "held";

let answer: FirstAccountAnswer = "no";
let asked: Array<string> = [];

// The setup token in the link the page was opened with: ?setup=...
let setupQuery: string | null = null;

const SETUP_TOKEN: string = "the-servers-setup-token";

// For "held": the first-account answer waits until a test gives it.
let giveHeldAnswer: ((awaiting: boolean) => void) | null = null;

const english: typeof en = en;

beforeEach(() => {
  answer = "no";
  asked = [];
  giveHeldAnswer = null;
  setupQuery = null;
  Object.defineProperty(UIConfig, "BILLING_ENABLED", { value: false });
  jest.spyOn(UserUtil, "isLoggedIn").mockReturnValue(false);
  jest.spyOn(UserUtil, "getUtmParams").mockReturnValue({});
  jest.spyOn(UserUtil, "getAttributionClickIds").mockReturnValue(null);
  jest.spyOn(UserUtil, "getFirstTouchAttribution").mockReturnValue(null);
  jest.spyOn(Navigation, "navigate").mockImplementation(() => {});
  jest
    .spyOn(Navigation, "getQueryStringByName")
    .mockImplementation((key: string): string | null => {
      if (key === SETUP_TOKEN_QUERY_PARAM) {
        return setupQuery;
      }

      // The email-link prefill: jsdom loses a paste into the Email input.
      return key === "email" ? "ada@example.com" : null;
    });
  jest.spyOn(UiAnalytics, "userAuth").mockImplementation(() => {});
  jest.spyOn(UiAnalytics, "capture").mockImplementation(() => {});
  jest.spyOn(UiAnalytics, "captureRevenueEvent").mockImplementation(() => {});
  jest.spyOn(LoginUtil, "login").mockImplementation(() => {});
  jest
    .spyOn(ModelAPI, "createOrUpdate")
    .mockImplementation(async (): Promise<ModelAPIHttpResponse<User>> => {
      const response: ModelAPIHttpResponse<User> =
        new ModelAPIHttpResponse<User>(
          200,
          {
            _id: "33333333-3333-4333-8333-333333333333",
            email: "ada@example.com",
            name: "Ada Lovelace",
          },
          {},
        );
      response.miscData = { token: "signup-session" };
      return response;
    });
  /*
   * The server does not require single sign-on, and says so at once: the
   * page waits only for the first-account answer, which each test gives.
   */
  jest
    .spyOn(API, "get")
    .mockImplementation(
      async (): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
        return new HTTPResponse<JSONObject>(
          200,
          {
            isSsoRequired: false,
            ssoProviders: [],
            hasProjectSsoProviders: false,
          },
          {},
        );
      },
    );
  jest
    .spyOn(API, "post")
    .mockImplementation(
      async (
        options: Parameters<typeof API.post>[0],
      ): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
        asked.push(options.url?.toString() || "");

        if (answer === "throws") {
          throw new Error("network down");
        }

        if (answer === "held") {
          return new Promise<HTTPResponse<JSONObject>>(
            (resolve: (response: HTTPResponse<JSONObject>) => void) => {
              giveHeldAnswer = (awaiting: boolean): void => {
                resolve(
                  new HTTPResponse<JSONObject>(
                    200,
                    { isAwaitingFirstAccount: awaiting },
                    {},
                  ),
                );
              };
            },
          );
        }

        if (answer === "error") {
          return new HTTPErrorResponse(404, { message: "Not found" }, {});
        }

        if (answer === "other-shape") {
          return new HTTPResponse<JSONObject>(
            200,
            { isAwaitingFirstAccount: "yes" },
            {},
          );
        }

        return new HTTPResponse<JSONObject>(
          200,
          { isAwaitingFirstAccount: answer === "yes" },
          {},
        );
      },
    );
});

afterEach(async () => {
  cleanup();
  window.sessionStorage.clear();
  jest.restoreAllMocks();
  await i18n.changeLanguage("en");
});

async function renderPage(): Promise<void> {
  render(
    <MemoryRouter>
      <RegisterPage />
    </MemoryRouter>,
  );
  await screen.findByTestId("password");
}

// Lets every other answer land and the page draw what it would.
async function settle(): Promise<void> {
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 100);
    });
  });
}

const firstAccountRequests: () => Array<string> = (): Array<string> => {
  return asked.filter((url: string) => {
    return url.endsWith("/first-account");
  });
};

// Signs up with the form as drawn: what the sign-up sent, beside the account.
async function signUp(): Promise<JSONObject> {
  const user: ReturnType<typeof userEvent.setup> = userEvent.setup({
    delay: null,
  });

  await waitFor(() => {
    expect(screen.getByTestId("email")).toHaveValue("ada@example.com");
  });
  await user.clear(screen.getByTestId("name"));
  await user.paste("Ada Lovelace");
  await user.click(screen.getByTestId("password"));
  await user.paste("lantern river meadow");

  await act(async () => {
    fireEvent.click(
      screen.getByRole("button", { name: english.register.submitButton }),
    );
  });

  await waitFor(() => {
    expect(ModelAPI.createOrUpdate).toHaveBeenCalledTimes(1);
  });

  return (jest.mocked(ModelAPI.createOrUpdate).mock.calls[0]![0]
    .miscDataProps || {}) as JSONObject;
}

describe("a self-hosted server's register page", () => {
  test("has no line under its title, and asks for no card", async () => {
    await renderPage();

    await waitFor(() => {
      expect(firstAccountRequests()).toHaveLength(1);
    });
    expect(
      screen.getByRole("heading", { level: 1, name: english.register.title }),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("register-subtitle")).toBeNull();
    expect(screen.queryByText(english.register.subtitle)).toBeNull();
    expect(
      screen.queryByText(english.register.firstAccountSubtitle),
    ).toBeNull();
    expect(screen.queryByTestId("register-no-credit-card")).toBeNull();
    expect(screen.queryByText(english.register.noCreditCard)).toBeNull();
    // People who have an account can still go and sign in.
    expect(screen.getByTestId("register-have-account")).toHaveTextContent(
      english.register.haveAccountPrompt,
    );
    expect(screen.getByTestId("google-sign-in")).toBeInTheDocument();
  });

  test("with no account yet, opened without the setup link: where the link is, and no form", async () => {
    answer = "yes";
    render(
      <MemoryRouter>
        <RegisterPage />
      </MemoryRouter>,
    );

    expect(
      await screen.findByTestId(FIRST_ADMIN_SETUP_LINK_TEST_ID),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("heading", {
        level: 1,
        name: english.register.setupLinkTitle,
      }),
    ).toBeInTheDocument();
    expect(screen.getByTestId("register-subtitle")).toHaveTextContent(
      english.register.setupLinkSubtitle,
    );
    expect(
      screen.getByTestId(FIRST_ADMIN_SETUP_LINK_TEST_ID),
    ).toHaveTextContent(english.register.setupLinkOpen);
    // Where the person who installed the server prints the link again.
    for (const place of [
      english.register.setupLinkDockerCompose,
      english.register.setupLinkKubernetes,
      english.register.setupLinkLog,
    ]) {
      expect(screen.getByText(place)).toBeInTheDocument();
    }
    expect(english.register.setupLinkDockerCompose).toContain(
      "npm run status-check",
    );
    expect(english.register.setupLinkKubernetes).toContain("helm status");
    expect(english.register.setupLinkLog).toContain(
      "Create the admin account at",
    );
    // No form the server would refuse, no way to sign in, no Google.
    expect(screen.queryByTestId("password")).toBeNull();
    expect(screen.queryByTestId("email")).toBeNull();
    expect(screen.queryByTestId("register-have-account")).toBeNull();
    expect(screen.queryByTestId("google-sign-in")).toBeNull();
  });

  test("with no account yet, the setup link is not asked for again after a reload", async () => {
    answer = "yes";
    setupQuery = SETUP_TOKEN;
    await renderPage();
    cleanup();

    // The page took the token out of the address.
    setupQuery = null;
    await renderPage();

    expect(screen.queryByTestId(FIRST_ADMIN_SETUP_LINK_TEST_ID)).toBeNull();
    expect((await signUp())[SETUP_TOKEN_MISC_DATA_KEY]).toBe(SETUP_TOKEN);
  });

  test("a setup link that holds only whitespace is no setup link", async () => {
    answer = "yes";
    setupQuery = "   ";
    render(
      <MemoryRouter>
        <RegisterPage />
      </MemoryRouter>,
    );

    expect(
      await screen.findByTestId(FIRST_ADMIN_SETUP_LINK_TEST_ID),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("password")).toBeNull();
  });

  test("with no account yet, opened with the setup link: the account made here becomes its admin, and there is no one to sign in as", async () => {
    answer = "yes";
    setupQuery = SETUP_TOKEN;
    await renderPage();

    await waitFor(() => {
      expect(screen.getByTestId("register-subtitle")).toHaveTextContent(
        english.register.firstAccountSubtitle,
      );
    });
    expect(english.register.firstAccountSubtitle).toBe(
      "This OneUptime server has no accounts yet. The account you create now becomes its admin.",
    );
    expect(screen.queryByTestId("register-have-account")).toBeNull();
    expect(screen.queryByText(english.register.loginLink)).toBeNull();
    expect(screen.queryByTestId("register-no-credit-card")).toBeNull();
    // Google's sign-up carries no setup token: the server would refuse it.
    expect(screen.queryByTestId("google-sign-in")).toBeNull();
    expect(screen.queryByTestId(FIRST_ADMIN_SETUP_LINK_TEST_ID)).toBeNull();
  });

  test("the sign-up from the setup link carries its token, without the whitespace around it", async () => {
    answer = "yes";
    setupQuery = ` ${SETUP_TOKEN} `;
    await renderPage();

    const sent: JSONObject = await signUp();

    expect(sent[SETUP_TOKEN_MISC_DATA_KEY]).toBe(SETUP_TOKEN);
  });

  test("a server that has accounts draws its form, setup link or not, and is sent the token, which it ignores", async () => {
    answer = "no";
    setupQuery = SETUP_TOKEN;
    await renderPage();

    expect(screen.queryByTestId(FIRST_ADMIN_SETUP_LINK_TEST_ID)).toBeNull();
    expect(screen.getByTestId("register-have-account")).toBeInTheDocument();

    const sent: JSONObject = await signUp();

    expect(sent[SETUP_TOKEN_MISC_DATA_KEY]).toBe(SETUP_TOKEN);
  });

  test("a sign-up without the setup link sends no token", async () => {
    await renderPage();

    const sent: JSONObject = await signUp();

    expect(sent[SETUP_TOKEN_MISC_DATA_KEY]).toBeUndefined();
  });

  test.each(["error", "throws", "other-shape"] as Array<FirstAccountAnswer>)(
    "an answer that is not a clear yes (%s) reads as a server that has accounts",
    async (given: FirstAccountAnswer) => {
      answer = given;
      await renderPage();

      await waitFor(() => {
        expect(firstAccountRequests()).toHaveLength(1);
      });
      expect(screen.queryByTestId("register-subtitle")).toBeNull();
      expect(screen.getByTestId("register-have-account")).toBeInTheDocument();
    },
  );

  test("draws nothing of its own until the server answers: never a line or a sign-in link it then takes away", async () => {
    answer = "held";
    setupQuery = SETUP_TOKEN;
    render(
      <MemoryRouter>
        <RegisterPage />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(firstAccountRequests()).toHaveLength(1);
    });
    // Everything else answered and drawn: only the first-account answer is held.
    await settle();
    expect(screen.getByTestId("auth-page-skeleton")).toBeInTheDocument();
    // Asked, not answered: the loader, and none of the page.
    expect(screen.queryByTestId("password")).toBeNull();
    expect(screen.queryByTestId("register-subtitle")).toBeNull();
    expect(screen.queryByTestId("register-have-account")).toBeNull();
    expect(screen.queryByText(english.register.loginLink)).toBeNull();

    await act(async () => {
      giveHeldAnswer?.(true);
    });

    await screen.findByTestId("password");
    expect(screen.getByTestId("register-subtitle")).toHaveTextContent(
      english.register.firstAccountSubtitle,
    );
    expect(screen.queryByTestId("register-have-account")).toBeNull();
  });

  test("an answer of no, once it lands, draws the page with its way to sign in", async () => {
    answer = "held";
    render(
      <MemoryRouter>
        <RegisterPage />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(firstAccountRequests()).toHaveLength(1);
    });
    await settle();
    expect(screen.queryByTestId("password")).toBeNull();
    expect(screen.queryByTestId("register-have-account")).toBeNull();

    await act(async () => {
      giveHeldAnswer?.(false);
    });

    await screen.findByTestId("password");
    expect(screen.getByTestId("register-have-account")).toHaveTextContent(
      english.register.haveAccountPrompt,
    );
    expect(screen.queryByTestId("register-subtitle")).toBeNull();
  });

  test("in German too", async () => {
    answer = "yes";
    setupQuery = SETUP_TOKEN;
    await i18n.changeLanguage("de");
    await renderPage();

    await waitFor(() => {
      expect(screen.getByTestId("register-subtitle")).toHaveTextContent(
        "Dieser OneUptime-Server hat noch keine Konten.",
      );
    });
  });
});

describe("a self-hosted server that requires single sign-on", () => {
  test("offers SSO at once: it does not wait for the first-account answer it has no use for", async () => {
    answer = "held";
    jest
      .spyOn(API, "get")
      .mockImplementation(
        async (): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
          return new HTTPResponse<JSONObject>(
            200,
            {
              isSsoRequired: true,
              ssoProviders: [
                {
                  type: "GlobalSSO",
                  id: "11111111-1111-4111-8111-111111111111",
                  name: "Okta",
                  description: "",
                },
              ],
              hasProjectSsoProviders: false,
            },
            {},
          );
        },
      );

    render(
      <MemoryRouter>
        <RegisterPage />
      </MemoryRouter>,
    );

    // Well before the first-account answer could time out, and still unanswered.
    expect(
      await screen.findByTestId("sso-provider", {}, { timeout: 1000 }),
    ).toBeInTheDocument();
    expect(1000).toBeLessThan(FIRST_ACCOUNT_ANSWER_TIMEOUT_IN_MS);
    expect(firstAccountRequests()).toHaveLength(1);
    expect(screen.queryByTestId("password")).toBeNull();
  });
});

describe("OneUptime Cloud's register page", () => {
  beforeEach(() => {
    Object.defineProperty(UIConfig, "BILLING_ENABLED", { value: true });
  });

  afterEach(() => {
    Object.defineProperty(UIConfig, "BILLING_ENABLED", { value: false });
  });

  test("is as it was, and never asks the server whether it has an account", async () => {
    answer = "yes";
    await renderPage();

    expect(screen.getByTestId("register-subtitle")).toHaveTextContent(
      english.register.subtitle,
    );
    expect(screen.getByTestId("register-no-credit-card")).toHaveTextContent(
      english.register.noCreditCard,
    );
    expect(screen.getByTestId("register-have-account")).toBeInTheDocument();
    expect(firstAccountRequests()).toEqual([]);
  });
});

describe("fetchIsAwaitingFirstAccount", () => {
  test("posts to /identity/first-account and reads a clear yes", async () => {
    answer = "yes";

    await expect(fetchIsAwaitingFirstAccount()).resolves.toBe(true);
    expect(firstAccountRequests()).toHaveLength(1);
    // The identity API's route, beside /identity/signup and /identity/login.
    expect(firstAccountRequests()[0]).toBe(FIRST_ACCOUNT_API_URL.toString());
    expect(FIRST_ACCOUNT_API_URL.toString()).toBe(
      URL.fromURL(IDENTITY_URL)
        .addRoute(new Route("/first-account"))
        .toString(),
    );
  });

  test.each([
    "no",
    "error",
    "throws",
    "other-shape",
  ] as Array<FirstAccountAnswer>)(
    "anything else (%s) is no",
    async (given: FirstAccountAnswer) => {
      answer = given;

      await expect(fetchIsAwaitingFirstAccount()).resolves.toBe(false);
    },
  );

  test("a server that does not answer in time is no, so the page always draws", async () => {
    answer = "held";
    const started: number = Date.now();

    await expect(fetchIsAwaitingFirstAccount(50)).resolves.toBe(false);
    expect(Date.now() - started).toBeLessThan(
      FIRST_ACCOUNT_ANSWER_TIMEOUT_IN_MS,
    );
    // The register page waits a few seconds at most.
    expect(FIRST_ACCOUNT_ANSWER_TIMEOUT_IN_MS).toBeLessThanOrEqual(5000);
  });

  test("an answer within the time still counts", async () => {
    answer = "held";
    const asking: Promise<boolean> = fetchIsAwaitingFirstAccount(5000);

    await waitFor(() => {
      expect(giveHeldAnswer).not.toBeNull();
    });
    giveHeldAnswer?.(true);

    await expect(asking).resolves.toBe(true);
  });
});

/*
 * #13125: a sign-up the server answers with the account and no session,
 * because the new account must use two-factor authentication - the first
 * admin of a server that requires it of every master admin. The page signs
 * nobody in: it sends its person to sign in with their new password, where
 * they take their second step, or set one up.
 */
describe("a new account that must use two-factor authentication", () => {
  test("the first admin is not signed in here: the page sends them to sign in, with their address", async () => {
    answer = "yes";
    setupQuery = SETUP_TOKEN;
    jest
      .spyOn(ModelAPI, "createOrUpdate")
      .mockImplementation(async (): Promise<ModelAPIHttpResponse<User>> => {
        const response: ModelAPIHttpResponse<User> =
          new ModelAPIHttpResponse<User>(
            200,
            {
              _id: "33333333-3333-4333-8333-333333333333",
              email: "ada@example.com",
              name: "Ada Lovelace",
            },
            {},
          );
        response.miscData = { [SIGN_UP_TWO_FACTOR_REQUIRED_FIELD]: true };
        return response;
      });

    await renderPage();
    await signUp();

    const shown: HTMLElement = await screen.findByTestId(
      "register-two-factor-required",
    );

    expect(LoginUtil.login).not.toHaveBeenCalled();
    expect(shown).toHaveTextContent(english.register.twoFactorRequiredTitle);
    expect(shown).toHaveTextContent(english.register.twoFactorRequiredMessage);
    expect(
      screen.getByRole("link", {
        name: english.register.twoFactorRequiredSignIn,
      }),
    ).toHaveAttribute("href", "/accounts/login?email=ada%40example.com");
    expect(screen.queryByTestId("password")).toBeNull();
  });

  test("an account the server signs in is signed in here, as before", async () => {
    answer = "yes";
    setupQuery = SETUP_TOKEN;
    await renderPage();
    await signUp();

    await waitFor(() => {
      expect(LoginUtil.login).toHaveBeenCalledTimes(1);
    });
    expect(jest.mocked(LoginUtil.login).mock.calls[0]![0]).toMatchObject({
      token: "signup-session",
    });
    expect(screen.queryByTestId("register-two-factor-required")).toBeNull();
  });

  test("in German too", async () => {
    answer = "yes";
    setupQuery = SETUP_TOKEN;
    jest
      .spyOn(ModelAPI, "createOrUpdate")
      .mockImplementation(async (): Promise<ModelAPIHttpResponse<User>> => {
        const response: ModelAPIHttpResponse<User> =
          new ModelAPIHttpResponse<User>(
            200,
            { email: "ada@example.com", name: "Ada Lovelace" },
            {},
          );
        response.miscData = { [SIGN_UP_TWO_FACTOR_REQUIRED_FIELD]: true };
        return response;
      });
    await renderPage();
    await signUp();
    await screen.findByTestId("register-two-factor-required");

    await act(async () => {
      await i18n.changeLanguage("de");
    });

    expect(
      screen.getByTestId("register-two-factor-required"),
    ).toHaveTextContent("Ihr Konto ist bereit");
    expect(screen.getByRole("link", { name: "Anmelden" })).toHaveAttribute(
      "href",
      "/accounts/login?email=ada%40example.com",
    );
  });
});
