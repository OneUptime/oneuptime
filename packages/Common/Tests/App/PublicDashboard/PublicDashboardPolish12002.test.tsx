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
import React from "react";
import { MemoryRouter } from "react-router-dom";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { AUTH_PAGE_TEST_ID } from "../../../UI/Components/AuthPage/AuthPage";
import Navigation from "../../../UI/Utils/Navigation";
import MasterPasswordPage from "../../../../App/FeatureSet/PublicDashboard/src/Pages/MasterPassword/MasterPassword";
import {
  MASTER_PASSWORD_PROMPT_TEST_ID,
  MASTER_PASSWORD_TITLE_TEST_ID,
} from "../../../../App/FeatureSet/PublicDashboard/src/Pages/MasterPassword/MasterPasswordCopy";
import SignInPage from "../../../../App/FeatureSet/PublicDashboard/src/Pages/SignIn/SignIn";
import ResetPasswordPage from "../../../../App/FeatureSet/PublicDashboard/src/Pages/SignIn/ResetPassword";
import {
  RESET_PASSWORD_COPY,
  RESET_PASSWORD_DONE_TEST_ID,
} from "../../../../App/FeatureSet/PublicDashboard/src/Pages/SignIn/SignInCopy";
import API from "../../../../App/FeatureSet/PublicDashboard/src/Utils/API";
import PublicDashboardUtil from "../../../../App/FeatureSet/PublicDashboard/src/Utils/PublicDashboard";
import PublicDashboardSignIn from "../../../../App/FeatureSet/PublicDashboard/src/Utils/SignIn";
import "../../../../App/FeatureSet/PublicDashboard/src/Utils/i18n";
import i18next from "i18next";

const DASHBOARD_ID: ObjectID = new ObjectID(
  "dddddddd-dddd-dddd-dddd-dddddddddddd",
);

describe("Public Dashboard auth parity & polish (#12002)", () => {
  beforeEach(async () => {
    await i18next.changeLanguage("en");
    jest
      .spyOn(PublicDashboardUtil, "getDashboardId")
      .mockReturnValue(DASHBOARD_ID);
    jest
      .spyOn(PublicDashboardUtil, "requiresMasterPassword")
      .mockReturnValue(true);
    jest
      .spyOn(PublicDashboardUtil, "isMasterPasswordValidated")
      .mockReturnValue(false);
    jest.spyOn(PublicDashboardUtil, "isPreviewPage").mockReturnValue(true);
    jest
      .spyOn(Navigation, "getCurrentPath")
      .mockReturnValue(
        new Route(
          `/public-dashboard/${DASHBOARD_ID.toString()}/reset-password/token-abc`,
        ),
      );
    jest.spyOn(Navigation, "navigate").mockImplementation(() => {});
  });

  afterEach(async () => {
    cleanup();
    jest.restoreAllMocks();
    await i18next.changeLanguage("en");
  });

  test("MasterPassword renders on AuthPage with i18n, optional dashboard logo, and password visibility toggle", async () => {
    await i18next.changeLanguage("de");

    render(
      <MemoryRouter>
        <MasterPasswordPage
          dashboardName="Checkout Health"
          logoUrl="data:image/png;base64,iVBORw0KGgo="
        />
      </MemoryRouter>,
    );

    expect(screen.getByTestId(AUTH_PAGE_TEST_ID)).toBeInTheDocument();
    expect(screen.getByTestId(MASTER_PASSWORD_TITLE_TEST_ID)).toHaveTextContent(
      "Checkout Health",
    );
    expect(
      screen.getByTestId(MASTER_PASSWORD_PROMPT_TEST_ID),
    ).toHaveTextContent(
      "Geben Sie das Passwort ein, um dieses Dashboard anzusehen.",
    );
    expect(screen.getByAltText("Checkout Health")).toHaveAttribute(
      "src",
      "data:image/png;base64,iVBORw0KGgo=",
    );
    expect(
      screen.getByRole("button", { name: "Passwort anzeigen" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Dashboard entsperren" }),
    ).toBeInTheDocument();
  });

  test("SignIn includes a password visibility toggle", async () => {
    jest.spyOn(PublicDashboardSignIn, "getSignInMethods").mockResolvedValue({
      isPasswordSignInAllowed: true,
      samlProviders: [],
      oidcProviders: [],
    });

    render(
      <MemoryRouter>
        <SignInPage dashboardName="Checkout Health" />
      </MemoryRouter>,
    );

    expect(
      await screen.findByRole("button", { name: "Show password" }),
    ).toBeInTheDocument();
  });

  test("ResetPassword uses getNewPasswordFields (requirements + toggle) and shows checkmark success state with Sign In button", async () => {
    jest
      .spyOn(API, "post")
      .mockResolvedValue(new HTTPResponse<JSONObject>(200, {}, {}));

    render(
      <MemoryRouter>
        <ResetPasswordPage dashboardName="Checkout Health" />
      </MemoryRouter>,
    );

    // Live password requirements and show/hide toggle are rendered.
    expect(
      screen.getByRole("button", { name: "Show password" }),
    ).toBeInTheDocument();
    expect(screen.getByText(/characters minimum/i)).toBeInTheDocument();

    const passwordInput: HTMLElement = screen.getByLabelText(
      RESET_PASSWORD_COPY.passwordLabel,
    );
    fireEvent.change(passwordInput, {
      target: { value: "correct horse battery staple 2026" },
    });

    await act(async () => {
      fireEvent.click(
        screen.getByRole("button", { name: RESET_PASSWORD_COPY.submit }),
      );
    });

    await waitFor(() => {
      expect(screen.getByTestId(RESET_PASSWORD_DONE_TEST_ID)).toHaveTextContent(
        RESET_PASSWORD_COPY.done,
      );
    });

    const signInButton: HTMLElement = screen.getByTestId(
      "dashboard-reset-password-sign-in",
    );
    expect(signInButton).toHaveTextContent("Sign In");
    fireEvent.click(signInButton);
    expect(Navigation.navigate).toHaveBeenCalled();
  });
});
