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
  within,
} from "@testing-library/react";
import { SpyInstance } from "jest-mock";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import EmailVerificationToken from "../../../Models/DatabaseModels/EmailVerificationToken";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import { SIGN_UP_PASSWORD_WRONG_MESSAGE } from "../../../Types/Accounts/SignInMessages";
import { JSONObject } from "../../../Types/JSON";
import { SignInMethods } from "../../../Types/SSO/SignInMethods";
import ModelAPI, {
  ModelAPIHttpResponse,
} from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import SensitiveUrlToken from "../../../UI/Utils/SensitiveUrlToken";
import ar from "../../../../App/FeatureSet/Accounts/src/Locales/ar.json";
import da from "../../../../App/FeatureSet/Accounts/src/Locales/da.json";
import de from "../../../../App/FeatureSet/Accounts/src/Locales/de.json";
import en from "../../../../App/FeatureSet/Accounts/src/Locales/en.json";
import es from "../../../../App/FeatureSet/Accounts/src/Locales/es.json";
import fa from "../../../../App/FeatureSet/Accounts/src/Locales/fa.json";
import fr from "../../../../App/FeatureSet/Accounts/src/Locales/fr.json";
import hi from "../../../../App/FeatureSet/Accounts/src/Locales/hi.json";
import it from "../../../../App/FeatureSet/Accounts/src/Locales/it.json";
import ja from "../../../../App/FeatureSet/Accounts/src/Locales/ja.json";
import ko from "../../../../App/FeatureSet/Accounts/src/Locales/ko.json";
import nl from "../../../../App/FeatureSet/Accounts/src/Locales/nl.json";
import no from "../../../../App/FeatureSet/Accounts/src/Locales/no.json";
import pt from "../../../../App/FeatureSet/Accounts/src/Locales/pt.json";
import ru from "../../../../App/FeatureSet/Accounts/src/Locales/ru.json";
import sv from "../../../../App/FeatureSet/Accounts/src/Locales/sv.json";
import zhCN from "../../../../App/FeatureSet/Accounts/src/Locales/zh-CN.json";
import zhTW from "../../../../App/FeatureSet/Accounts/src/Locales/zh-TW.json";
import i18n from "../../../../App/FeatureSet/Accounts/src/Utils/i18n";
import * as SignInMethodsUtil from "../../../../App/FeatureSet/Accounts/src/Utils/SignInMethods";
import VerifyEmailPage from "../../../../App/FeatureSet/Accounts/src/Pages/VerifyEmail";

/*
 * A verification link opened where its account was not signed up for.
 *
 * Anyone can sign up with somebody else's address and a password of their
 * own, and OneUptime then emails the address a genuine link. The link alone
 * used to switch that password on. Now the server verifies nothing by it
 * where nobody has signed in with the password yet: the page asks for the
 * password, or goes on without it, which takes it away. A link that moves an
 * account to a new address waits for somebody signed in to that account.
 *
 * The real page is driven with only the network and the URL's token mocked.
 * VerifyEmailResend.test.tsx holds a link that works and one that does not.
 */

jest.mock("../../../../App/FeatureSet/Accounts/src/Utils/SignInMethods", () => {
  return {
    __esModule: true,
    readSignInMethods: jest.fn(),
  };
});

const LINK_TOKEN: string = "8f2d1c3a-4b5e-4f60-8a71-92b3c4d5e6f7";
const EMAIL: string = "ada+ops@example.com";
const PASSWORD: string = "lantern river meadow";

const FORM: string = "verify-email-password";
const SUCCESS: string = "verify-email-success";
const ERROR: string = "verify-email-error";
const SIGN_IN_NEEDED: string = "verify-email-sign-in";
const VERIFY_BUTTON: string = "Verify Email";
const WITHOUT_PASSWORD_BUTTON: string = "Verify Without Password";

type VerifyAnswer = () => Promise<ModelAPIHttpResponse<EmailVerificationToken>>;

// What each POST /verify-email answers with, in order; the last one repeats.
let verifyAnswers: Array<VerifyAnswer> = [];
let createOrUpdate: SpyInstance<typeof ModelAPI.createOrUpdate>;
let signInMethods: SignInMethods | null = null;

const answer: (miscData: JSONObject) => VerifyAnswer = (
  miscData: JSONObject,
): VerifyAnswer => {
  return async (): Promise<ModelAPIHttpResponse<EmailVerificationToken>> => {
    const response: ModelAPIHttpResponse<EmailVerificationToken> =
      new ModelAPIHttpResponse<EmailVerificationToken>(200, {}, {});
    // ModelAPI hands the route's `_miscData` over as miscData.
    response.miscData = miscData;
    return response;
  };
};

const refuse: (statusCode: number, message: string) => VerifyAnswer = (
  statusCode: number,
  message: string,
): VerifyAnswer => {
  return async (): Promise<ModelAPIHttpResponse<EmailVerificationToken>> => {
    throw new HTTPErrorResponse(statusCode, { message: message }, {});
  };
};

const passwordRequired: VerifyAnswer = answer({
  passwordRequired: true,
  email: EMAIL,
});
const verified: VerifyAnswer = answer({ email: EMAIL });
const passwordRemoved: VerifyAnswer = answer({
  passwordRemoved: true,
  email: EMAIL,
});

const settle: () => Promise<void> = async (): Promise<void> => {
  await act(async () => {
    for (let tick: number = 0; tick < 50; tick++) {
      await Promise.resolve();
    }
  });
};

const renderPage: () => Promise<void> = async (): Promise<void> => {
  render(
    <MemoryRouter>
      <VerifyEmailPage />
    </MemoryRouter>,
  );
  await settle();
};

const heading: () => HTMLElement = (): HTMLElement => {
  return screen.getByRole("heading", { level: 1 });
};

const press: (name: string) => Promise<void> = async (
  name: string,
): Promise<void> => {
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: name }));
  });
  await settle();
};

const typePassword: (password: string) => Promise<void> = async (
  password: string,
): Promise<void> => {
  await act(async () => {
    fireEvent.change(screen.getByTestId("password"), {
      target: { value: password },
    });
  });
};

interface Posted {
  token: string;
  given: JSONObject;
}

// What each request carried: the link's token, and what was given beside it.
const posted: () => Array<Posted> = (): Array<Posted> => {
  return createOrUpdate.mock.calls.map(
    (call: Parameters<typeof ModelAPI.createOrUpdate>): Posted => {
      return {
        token: (call[0].model as EmailVerificationToken).token!.toString(),
        given: call[0].miscDataProps as JSONObject,
      };
    },
  );
};

const expectStillAsked: () => void = (): void => {
  expect(screen.getByTestId(FORM)).toBeInTheDocument();
  expect(screen.queryByTestId(SUCCESS)).toBeNull();
  expect(screen.queryByTestId(ERROR)).toBeNull();
  // The link has verified nothing yet, so it is still needed.
  expect(SensitiveUrlToken.clear).not.toHaveBeenCalled();
};

describe("a verification link opened where nobody signed up", () => {
  beforeEach(() => {
    verifyAnswers = [passwordRequired];
    signInMethods = {
      isSsoRequired: false,
      ssoProviders: [],
      hasProjectSsoProviders: false,
      isMagicLinkLoginEnabled: true,
    };
    jest
      .mocked(SignInMethodsUtil.readSignInMethods)
      .mockImplementation(async (): Promise<SignInMethods | null> => {
        return signInMethods;
      });
    jest.spyOn(Navigation, "navigate").mockImplementation(() => {});
    jest.spyOn(SensitiveUrlToken, "read").mockReturnValue(LINK_TOKEN);
    jest.spyOn(SensitiveUrlToken, "clear").mockImplementation(() => {});

    let calls: number = 0;
    createOrUpdate = jest
      .spyOn(ModelAPI, "createOrUpdate")
      .mockImplementation(
        async (): Promise<ModelAPIHttpResponse<EmailVerificationToken>> => {
          const next: VerifyAnswer =
            verifyAnswers[Math.min(calls, verifyAnswers.length - 1)]!;
          calls++;
          return await next();
        },
      ) as unknown as SpyInstance<typeof ModelAPI.createOrUpdate>;
  });

  afterEach(async () => {
    cleanup();
    jest.restoreAllMocks();

    if (i18n.language !== "en") {
      await i18n.changeLanguage("en");
    }
  });

  test("asks for the password chosen at sign-up and does not say the email is verified", async () => {
    await renderPage();

    expectStillAsked();
    expect(posted()).toEqual([{ token: LINK_TOKEN, given: {} }]);
    expect(heading()).toHaveTextContent("Verify your email");
    expect(screen.getByTestId(FORM)).toHaveTextContent(
      `Enter the password you chose when you signed up with ${EMAIL}.`,
    );
    expect(screen.getByTestId("password")).toHaveAttribute("type", "password");
    expect(screen.getByTestId("password")).toHaveAttribute(
      "autocomplete",
      "current-password",
    );
    expect(document.body).not.toHaveTextContent("Your email is verified.");

    // One way on is the page's own; the other says what becomes of the password.
    const buttons: Array<string> = within(screen.getByTestId(FORM))
      .getAllByRole("button")
      .map((button: HTMLElement): string => {
        return button.textContent || "";
      })
      .filter(Boolean);
    expect(buttons).toEqual([VERIFY_BUTTON, WITHOUT_PASSWORD_BUTTON]);
    expect(
      screen.getByRole("button", { name: VERIFY_BUTTON }).className,
    ).toContain("bg-indigo-600");
    expect(
      screen.getByRole("button", { name: WITHOUT_PASSWORD_BUTTON }).className,
    ).not.toContain("bg-indigo-600");
    expect(screen.getByTestId(FORM)).toHaveTextContent(
      "The password chosen at sign-up then stops working",
    );
  });

  test("the password verifies the address, and the page leads to sign in", async () => {
    verifyAnswers = [passwordRequired, verified];
    await renderPage();
    await typePassword(PASSWORD);
    await press(VERIFY_BUTTON);

    expect(posted()[1]).toEqual({
      token: LINK_TOKEN,
      given: { password: PASSWORD },
    });
    expect(screen.getByTestId(SUCCESS)).toBeInTheDocument();
    expect(screen.queryByTestId(FORM)).toBeNull();
    expect(heading()).toHaveTextContent("Your email is verified.");
    // Focus follows, or a screen reader is left on a field that is gone.
    expect(heading()).toHaveFocus();
    expect(
      screen.getByRole("link", { name: "Continue to sign in" }),
    ).toHaveAttribute(
      "href",
      `/accounts/login?email=${encodeURIComponent(EMAIL)}`,
    );
    expect(SensitiveUrlToken.clear).toHaveBeenCalledTimes(1);
  });

  test("an empty password is not sent", async () => {
    await renderPage();
    await press(VERIFY_BUTTON);

    expect(createOrUpdate).toHaveBeenCalledTimes(1);
    expectStillAsked();
  });

  test("a wrong password stays on the form, which says what to do", async () => {
    verifyAnswers = [
      passwordRequired,
      refuse(400, SIGN_UP_PASSWORD_WRONG_MESSAGE),
      verified,
    ];
    await renderPage();
    await typePassword("another password altogether");
    await press(VERIFY_BUTTON);

    expectStillAsked();
    expect(screen.getByTestId(FORM)).toHaveTextContent(
      en.verifyEmail.wrongPassword,
    );
    expect(document.body).not.toHaveTextContent(
      "This verification link is no longer valid",
    );

    await typePassword(PASSWORD);
    await press(VERIFY_BUTTON);
    expect(screen.getByTestId(SUCCESS)).toBeInTheDocument();
  });

  test.each([
    [
      "too many tries",
      refuse(429, "Too many attempts. Please try again in 15 minutes."),
      "Too many attempts. Please try again in 15 minutes.",
    ],
    [
      "a server that failed",
      refuse(500, "Server Error"),
      "The server ran into a problem it could not explain.",
    ],
  ])(
    "%s leaves the form for another try",
    async (_label: string, refusal: VerifyAnswer, message: string) => {
      verifyAnswers = [passwordRequired, refusal, verified];
      await renderPage();
      await typePassword(PASSWORD);
      await press(VERIFY_BUTTON);

      expectStillAsked();
      expect(screen.getByTestId(FORM)).toHaveTextContent(message);

      await press(VERIFY_BUTTON);
      expect(screen.getByTestId(SUCCESS)).toBeInTheDocument();
    },
  );

  test("a link that ended meanwhile offers a new one", async () => {
    verifyAnswers = [
      passwordRequired,
      refuse(
        400,
        "Link expired. Please sign in and we will send you a new link to verify your email.",
      ),
    ];
    await renderPage();
    await typePassword(PASSWORD);
    await press(VERIFY_BUTTON);

    expect(screen.queryByTestId(FORM)).toBeNull();
    expect(screen.getByTestId(ERROR)).toBeInTheDocument();
    expect(screen.getByTestId("resend-verification-email")).toBeEnabled();
  });

  test("going on without the password says that it is gone and leads to a new one", async () => {
    verifyAnswers = [passwordRequired, passwordRemoved];
    await renderPage();
    await press(WITHOUT_PASSWORD_BUTTON);

    expect(posted()[1]).toEqual({
      token: LINK_TOKEN,
      given: { withoutPassword: true },
    });
    const success: HTMLElement = screen.getByTestId(SUCCESS);
    expect(heading()).toHaveTextContent("Your email is verified.");
    expect(heading()).toHaveFocus();
    expect(success).toHaveTextContent(
      "The password chosen at sign-up no longer works.",
    );
    // Not "You can now sign in": there is no password to do it with.
    expect(success).not.toHaveTextContent(en.verifyEmail.successDescription);
    expect(
      within(success).getByRole("link", { name: "Choose a New Password" }),
    ).toHaveAttribute("href", "/accounts/forgot-password");
    expect(
      within(success).getByRole("link", { name: en.login.emailSignInLink }),
    ).toHaveAttribute("href", "/accounts/magic-link");
    expect(SensitiveUrlToken.clear).toHaveBeenCalledTimes(1);
  });

  test("offers only what the server takes", async () => {
    verifyAnswers = [passwordRequired, passwordRemoved];
    signInMethods = { ...signInMethods!, isMagicLinkLoginEnabled: false };
    await renderPage();
    await press(WITHOUT_PASSWORD_BUTTON);

    expect(screen.getAllByRole("link")).toHaveLength(1);
    expect(screen.getByRole("link")).toHaveAttribute(
      "href",
      "/accounts/forgot-password",
    );
  });

  test("where the server requires single sign-on, leads to sign in", async () => {
    verifyAnswers = [passwordRequired, passwordRemoved];
    signInMethods = {
      ...signInMethods!,
      isSsoRequired: true,
      isMagicLinkLoginEnabled: false,
    };
    await renderPage();
    await press(WITHOUT_PASSWORD_BUTTON);

    expect(screen.getAllByRole("link")).toHaveLength(1);
    expect(
      screen.getByRole("link", { name: "Continue to sign in" }),
    ).toHaveAttribute(
      "href",
      `/accounts/login?email=${encodeURIComponent(EMAIL)}`,
    );
  });

  test("too many opened links is no problem of this one", async () => {
    const message: string =
      "Too many attempts. Please try again in 15 minutes.";
    verifyAnswers = [refuse(429, message), verified];
    await renderPage();

    expect(screen.getByTestId(ERROR)).toHaveTextContent(message);
    expect(document.body).not.toHaveTextContent(
      "This verification link is no longer valid",
    );
    expect(screen.queryByTestId("resend-verification-email")).toBeNull();

    await press("Try again");
    expect(screen.getByTestId(SUCCESS)).toBeInTheDocument();
  });

  test("a new address waits for who is signed in to the account", async () => {
    verifyAnswers = [answer({ signInRequired: true, email: EMAIL })];
    await renderPage();

    const block: HTMLElement = screen.getByTestId(SIGN_IN_NEEDED);
    expect(heading()).toHaveTextContent("Sign in to change your email address");
    expect(block).toHaveTextContent(EMAIL);
    expect(block).toHaveTextContent("Nothing has changed.");
    expect(
      within(block).getByRole("link", { name: "Sign In" }),
    ).toHaveAttribute(
      // Not the new address: the account does not have it yet.
      "href",
      "/accounts/login",
    );
    expect(screen.queryByTestId(SUCCESS)).toBeNull();
    expect(screen.queryByTestId(FORM)).toBeNull();
    // The link is opened again once they are signed in.
    expect(SensitiveUrlToken.clear).not.toHaveBeenCalled();
  });

  test.each([
    [FORM, { passwordRequired: true, email: EMAIL }],
    [SIGN_IN_NEEDED, { signInRequired: true, email: EMAIL }],
  ])(
    "%s is right-to-left in Persian",
    async (testId: string, miscData: JSONObject) => {
      verifyAnswers = [answer(miscData)];
      await act(async () => {
        await i18n.changeLanguage("fa");
      });
      await renderPage();

      expect(
        screen.getByTestId(testId).closest<HTMLElement>("[dir]"),
      ).toHaveAttribute("dir", "rtl");
      expect(heading().textContent).toMatch(/[؀-ۿ]/);
    },
  );
});

describe("the page's words", () => {
  const LOCALES: Array<[string, typeof en.verifyEmail]> = [
    ["ar", ar.verifyEmail],
    ["da", da.verifyEmail],
    ["de", de.verifyEmail],
    ["es", es.verifyEmail],
    ["fa", fa.verifyEmail],
    ["fr", fr.verifyEmail],
    ["hi", hi.verifyEmail],
    ["it", it.verifyEmail],
    ["ja", ja.verifyEmail],
    ["ko", ko.verifyEmail],
    ["nl", nl.verifyEmail],
    ["no", no.verifyEmail],
    ["pt", pt.verifyEmail],
    ["ru", ru.verifyEmail],
    ["sv", sv.verifyEmail],
    ["zh-CN", zhCN.verifyEmail],
    ["zh-TW", zhTW.verifyEmail],
  ];

  test.each(LOCALES)(
    "%s has every one of them in its own language",
    (_language: string, words: typeof en.verifyEmail) => {
      expect(Object.keys(words).sort()).toEqual(
        Object.keys(en.verifyEmail).sort(),
      );

      for (const key of Object.keys(en.verifyEmail) as Array<
        keyof typeof en.verifyEmail
      >) {
        expect(words[key]).not.toBe(en.verifyEmail[key]);
        expect(words[key].includes("{{email}}")).toBe(
          en.verifyEmail[key].includes("{{email}}"),
        );
      }
    },
  );

  test("the server and the page say the same of a wrong password", () => {
    expect(en.verifyEmail.wrongPassword).toBe(SIGN_UP_PASSWORD_WRONG_MESSAGE);
  });
});
