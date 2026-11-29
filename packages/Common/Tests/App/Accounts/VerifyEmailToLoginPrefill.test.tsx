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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import EmailVerificationToken from "../../../Models/DatabaseModels/EmailVerificationToken";
import ModelAPI, {
  ModelAPIHttpResponse,
} from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import SensitiveUrlToken from "../../../UI/Utils/SensitiveUrlToken";
import UserUtil from "../../../UI/Utils/User";
import "../../../../App/FeatureSet/Accounts/src/Utils/i18n";
import VerifyEmail from "../../../../App/FeatureSet/Accounts/src/Pages/VerifyEmail";
import LoginPage from "../../../../App/FeatureSet/Accounts/src/Pages/Login";

jest.mock("../../../../App/FeatureSet/Accounts/src/Utils/SignInMethods", () => {
  return (
    jest.requireActual(
      "./SignInMethodsStandIn",
    ) as typeof import("./SignInMethodsStandIn")
  ).signInMethodsNotRequired();
});

describe("VerifyEmail to Login email prefill", () => {
  const TOKEN: string = "44444444-4444-4444-8444-444444444444";

  beforeEach(() => {
    jest.spyOn(UserUtil, "isLoggedIn").mockReturnValue(false);
    jest.spyOn(Navigation, "navigate").mockImplementation(() => {});
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("VerifyEmail links Continue to sign in with ?email= from verification response", async () => {
    jest.spyOn(SensitiveUrlToken, "read").mockReturnValue(TOKEN);
    jest.spyOn(SensitiveUrlToken, "clear").mockImplementation(() => {});
    jest.spyOn(Navigation, "getQueryStringByName").mockReturnValue("");
    jest
      .spyOn(ModelAPI, "createOrUpdate")
      .mockImplementation(
        async (): Promise<ModelAPIHttpResponse<EmailVerificationToken>> => {
          const response: ModelAPIHttpResponse<EmailVerificationToken> =
            new ModelAPIHttpResponse<EmailVerificationToken>(200, {}, {});
          response.miscData = { email: "ada+ops@example.com" };
          return response;
        },
      );

    render(
      <MemoryRouter>
        <VerifyEmail />
      </MemoryRouter>,
    );

    const signInLink: HTMLElement = await screen.findByRole("link", {
      name: "Continue to sign in",
    });

    expect(signInLink).toHaveAttribute(
      "href",
      "/accounts/login?email=ada%2Bops%40example.com",
    );
  });

  test("Login prefills the email field from ?email= while keeping it editable", async () => {
    jest
      .spyOn(Navigation, "getQueryStringByName")
      .mockImplementation((key: string): string => {
        return key === "email" ? "ada+ops@example.com" : "";
      });

    render(
      <MemoryRouter>
        <LoginPage />
      </MemoryRouter>,
    );

    const emailInput: HTMLElement = await screen.findByTestId("email");

    await waitFor(() => {
      expect(emailInput).toHaveValue("ada+ops@example.com");
    });
    expect(emailInput).not.toBeDisabled();
    expect(emailInput).not.toHaveAttribute("readonly");

    fireEvent.change(emailInput, {
      target: { value: "grace@example.com" },
    });
    expect(emailInput).toHaveValue("grace@example.com");
  });
});
