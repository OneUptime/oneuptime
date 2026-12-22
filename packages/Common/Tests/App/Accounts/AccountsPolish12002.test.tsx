import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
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
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import { ThemePreference } from "../../../Types/Theme/ThemePreference";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Clipboard from "../../../UI/Utils/Clipboard";
import LoginUtil from "../../../UI/Utils/Login";
import Navigation from "../../../UI/Utils/Navigation";
import ThemeUtil from "../../../UI/Utils/Theme";
import UserUtil from "../../../UI/Utils/User";
import UiAnalytics from "../../../UI/Utils/Analytics";
import GlobalConfigUtil from "../../../UI/Utils/GlobalConfig";
import LoginPage from "../../../../App/FeatureSet/Accounts/src/Pages/Login";
import ForgotPasswordPage from "../../../../App/FeatureSet/Accounts/src/Pages/ForgotPassword";
import MagicLinkPage from "../../../../App/FeatureSet/Accounts/src/Pages/MagicLink";
import ResetPasswordPage from "../../../../App/FeatureSet/Accounts/src/Pages/ResetPassword";
import AccountsFooter from "../../../../App/FeatureSet/Accounts/src/Components/Footer/Footer";
import i18n from "../../../../App/FeatureSet/Accounts/src/Utils/i18n";

jest.mock("../../../UI/Config", () => {
  const URLClass: typeof import("../../../Types/API/URL").default = (
    jest.requireActual(
      "../../../Types/API/URL",
    ) as typeof import("../../../Types/API/URL")
  ).default;
  const host: string = "https://oneuptime.test";
  return {
    __esModule: true,
    ACCOUNTS_URL: URLClass.fromString(`${host}/accounts`),
    DASHBOARD_URL: URLClass.fromString(`${host}/dashboard`),
    IDENTITY_URL: URLClass.fromString(`${host}/identity`),
    APP_API_URL: URLClass.fromString(`${host}/api`),
    HOME_URL: URLClass.fromString(host),
    CAPTCHA_ENABLED: false,
    CAPTCHA_SITE_KEY: "",
    GoogleSignInClientId: "",
    MicrosoftSignInClientId: "",
    DISABLE_SIGNUP: false,
    BILLING_ENABLED: false,
    IS_SAAS_SERVICE: false,
    env: (): string => {
      return "";
    },
  };
});

jest.mock("../../../UI/Components/EditionLabel/EditionLabel", () => {
  return {
    __esModule: true,
    default: () => {
      return null;
    },
  };
});

const USER_JSON: JSONObject = {
  _id: "00000000-0000-0000-0000-000000000042",
  email: "ada@gmail.com",
  name: "Ada Lovelace",
};

const TOTP_METHOD: JSONObject = {
  _id: "11111111-1111-1111-1111-111111111111",
  name: "Authenticator",
};

describe("Accounts polish (#12002)", () => {
  beforeEach(async () => {
    await i18n.changeLanguage("en");
    window.localStorage.clear();
    document.documentElement.classList.remove("dark");
    jest.spyOn(UserUtil, "isLoggedIn").mockReturnValue(false);
    jest.spyOn(Navigation, "navigate").mockImplementation(() => {});
    jest.spyOn(Navigation, "getQueryStringByName").mockReturnValue("");
    jest.spyOn(UiAnalytics, "userAuth").mockImplementation(() => {});
    jest.spyOn(UiAnalytics, "capture").mockImplementation(() => {});
    jest.spyOn(LoginUtil, "login").mockImplementation(() => {});
    jest.spyOn(GlobalConfigUtil, "fetchVars").mockResolvedValue({
      canSendEmail: true,
    } as never);
    jest.spyOn(API, "get").mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          isSsoRequired: false,
          isMagicLinkLoginEnabled: true,
          ssoProviders: [],
        },
        {},
      ),
    );
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("Login shows password visibility toggle, autofocuses email by default, and smart-focuses password when ?email= is prefilled", async () => {
    const user: ReturnType<typeof userEvent.setup> = userEvent.setup();

    render(
      <MemoryRouter>
        <LoginPage />
      </MemoryRouter>,
    );

    const emailInput: HTMLElement = await screen.findByTestId("email");
    const passwordInput: HTMLElement = screen.getByTestId("password");

    expect(emailInput).toHaveFocus();
    expect(passwordInput).toHaveAttribute("type", "password");

    const toggleButton: HTMLElement = screen.getByRole("button", {
      name: "Show password",
    });
    await user.click(toggleButton);
    expect(passwordInput).toHaveAttribute("type", "text");
    expect(
      screen.getByRole("button", { name: "Hide password" }),
    ).toBeInTheDocument();

    cleanup();

    // Now open with ?email= prefilled: Password field should receive focus.
    jest
      .spyOn(Navigation, "getQueryStringByName")
      .mockImplementation((name: string): string => {
        return name === "email" ? "ada@gmail.com" : "";
      });

    render(
      <MemoryRouter>
        <LoginPage />
      </MemoryRouter>,
    );

    const prefilledPassword: HTMLElement =
      await screen.findByTestId("password");
    expect(prefilledPassword).toHaveFocus();
  });

  test("ResetPassword enables show/hide password toggle on both New Password and Confirm Password", async () => {
    render(
      <MemoryRouter>
        <ResetPasswordPage />
      </MemoryRouter>,
    );

    const toggleButtons: Array<HTMLElement> = await screen.findAllByRole(
      "button",
      {
        name: "Show password",
      },
    );
    expect(toggleButtons).toHaveLength(2);
  });

  test("2FA TOTP input strips spaces/hyphens on paste, auto-submits once without double-posting, and backup codes copy confirms only on clipboard success", async () => {
    const user: ReturnType<typeof userEvent.setup> = userEvent.setup();
    const postedUrls: Array<string> = [];

    jest.spyOn(ModelAPI, "createOrUpdate").mockResolvedValue({
      data: { ...USER_JSON },
      miscData: {
        totpAuthList: [TOTP_METHOD],
        webAuthnList: [],
        backupCodeCount: 0,
      },
    } as never);

    jest
      .spyOn(API, "post")
      .mockImplementation(
        async (
          options: Parameters<typeof API.post>[0],
        ): Promise<HTTPResponse<JSONObject>> => {
          const url: string = options.url?.toString() || "";
          postedUrls.push(url);
          if (url.endsWith("/verify-totp-auth")) {
            return new HTTPResponse<JSONObject>(
              200,
              {
                ...USER_JSON,
                _miscData: {
                  token: "jwt-123",
                  backupCodes: ["AAAA-BBBB", "CCCC-DDDD"],
                },
              },
              {},
            );
          }
          return new HTTPResponse<JSONObject>(200, {}, {});
        },
      );

    render(
      <MemoryRouter>
        <LoginPage />
      </MemoryRouter>,
    );

    await user.type(await screen.findByTestId("email"), "ada@gmail.com");
    await user.type(screen.getByTestId("password"), "correct horse battery");
    await user.click(screen.getByTestId("Sign in"));

    const otpInput: HTMLInputElement = (await screen.findByTestId(
      "code",
    )) as HTMLInputElement;
    expect(otpInput).toHaveAttribute("autocomplete", "one-time-code");
    expect(otpInput).toHaveFocus();

    // Pasting a formatted code strips the hyphen and auto-submits once.
    fireEvent.paste(otpInput, {
      clipboardData: {
        getData: () => {
          return "123-456";
        },
      },
    });

    const copyButton: HTMLElement =
      await screen.findByTestId("backup-codes-copy");

    expect(
      postedUrls.filter((u: string) => {
        return u.endsWith("/verify-totp-auth");
      }),
    ).toHaveLength(1);

    // Failed clipboard write must NOT show "Copied" and must show fallback note.
    const copySpy: SpyInstance<typeof Clipboard.copyToClipboard> = jest
      .spyOn(Clipboard, "copyToClipboard")
      .mockResolvedValueOnce(false);
    const selectSpy: SpyInstance<typeof Clipboard.selectForManualCopy> = jest
      .spyOn(Clipboard, "selectForManualCopy")
      .mockImplementation(() => {});

    await user.click(copyButton);
    expect(copySpy).toHaveBeenCalledWith("AAAA-BBBB\nCCCC-DDDD");
    expect(selectSpy).toHaveBeenCalled();
    expect(
      await screen.findByTestId("backup-codes-copy-failed"),
    ).toBeInTheDocument();
    expect(copyButton).toHaveTextContent("Copy codes");

    // Successful clipboard write shows "Copied".
    copySpy.mockResolvedValueOnce(true);
    await user.click(copyButton);
    await waitFor(() => {
      expect(copyButton).toHaveTextContent("Copied");
    });
  });

  test("ForgotPassword sent card renders mail emblem, non-enumerating text without echoing email, Open Gmail CTA, and Try another email", async () => {
    const user: ReturnType<typeof userEvent.setup> = userEvent.setup();
    jest.spyOn(ModelAPI, "createOrUpdate").mockResolvedValue({
      data: { email: "ada@gmail.com" },
    } as never);

    render(
      <MemoryRouter>
        <ForgotPasswordPage />
      </MemoryRouter>,
    );

    const emailField: HTMLElement = await screen.findByLabelText(/Email/i);
    await user.type(emailField, "ada@gmail.com");
    await user.click(
      screen.getByRole("button", { name: "Send Password Reset Link" }),
    );

    const sentCard: HTMLElement = await screen.findByTestId(
      "forgot-password-sent",
    );
    expect(sentCard).toHaveTextContent("Check your email");
    expect(sentCard).toHaveTextContent(
      "If an account uses this email address, we have emailed it a link to choose a password. Please do not forget to check spam.",
    );
    // Must never echo the email address (non-enumeration).
    expect(document.body.textContent).not.toContain("ada@gmail.com");

    const openWebmail: HTMLElement = screen.getByTestId(
      "forgot-password-open-webmail",
    );
    expect(openWebmail).toHaveTextContent("Open Gmail");
    expect(openWebmail).toHaveAttribute(
      "href",
      "https://mail.google.com/mail/u/0/#inbox",
    );

    await user.click(screen.getByTestId("forgot-password-try-another-email"));
    expect(await screen.findByTestId("forgot-password-card")).toBeVisible();
  });

  test("MagicLink sent card renders mail emblem, echoed email, and Open Outlook CTA", async () => {
    const user: ReturnType<typeof userEvent.setup> = userEvent.setup();
    jest.spyOn(ModelAPI, "createOrUpdate").mockResolvedValue({
      data: { email: "ada@outlook.com" },
    } as never);

    render(
      <MemoryRouter>
        <MagicLinkPage />
      </MemoryRouter>,
    );

    await user.type(await screen.findByTestId("email"), "ada@outlook.com");
    await user.click(
      screen.getByRole("button", { name: "Email me a sign-in link" }),
    );

    const sentCard: HTMLElement = await screen.findByTestId("magic-link-sent");
    expect(sentCard).toHaveTextContent("Check your email");
    expect(sentCard).toHaveTextContent("ada@outlook.com");

    const openWebmail: HTMLElement = screen.getByTestId(
      "magic-link-open-webmail",
    );
    expect(openWebmail).toHaveTextContent("Open Outlook");
    expect(openWebmail).toHaveAttribute(
      "href",
      "https://outlook.live.com/mail/0/",
    );
  });

  test("Accounts Footer includes a quiet Light / Dark / System theme switcher beside LanguageSwitcher", async () => {
    const user: ReturnType<typeof userEvent.setup> = userEvent.setup();
    const setPrefSpy: SpyInstance<typeof ThemeUtil.setPreference> = jest.spyOn(
      ThemeUtil,
      "setPreference",
    );

    render(
      <MemoryRouter>
        <AccountsFooter />
      </MemoryRouter>,
    );

    const switcher: HTMLElement = screen.getByTestId("accounts-theme-switcher");
    expect(switcher).toBeInTheDocument();

    const darkButton: HTMLElement = screen.getByTestId("accounts-theme-dark");
    await act(async () => {
      await user.click(darkButton);
    });
    expect(setPrefSpy).toHaveBeenCalledWith(ThemePreference.Dark);

    cleanup();

    // Form domain pages stay always-light and omit the theme switcher.
    render(
      <MemoryRouter>
        <AccountsFooter isOnFormDomain={true} />
      </MemoryRouter>,
    );
    expect(screen.queryByTestId("accounts-theme-switcher")).toBeNull();
  });
});
