import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import fs from "fs";
import path from "path";
import React from "react";
import LazyOtpCodeInput from "../../../UI/Components/OtpCodeInput/LazyOtpCodeInput";
import LazyAuthenticatorAppSetupCode from "../../../UI/Components/AuthenticatorAppSetupCode/LazyAuthenticatorAppSetupCode";
import {
  CARD_FRAME_CLASS_NAME as CARD_CLASSES_FRAME,
  CARD_PADDING_CLASS_NAME as CARD_CLASSES_PADDING,
} from "../../../UI/Components/Card/CardClasses";
import {
  CARD_FRAME_CLASS_NAME as CARD_FRAME,
  CARD_PADDING_CLASS_NAME as CARD_PADDING,
} from "../../../UI/Components/Card/Card";
import { FormType as FormTypeFromTypes } from "../../../UI/Components/Forms/Types/FormType";
import { FormType as FormTypeFromModelForm } from "../../../UI/Components/Forms/ModelForm";

/*
 * Regression guards for the first-load bundle splits keeping public pages
 * under their gzip budgets (packages/Common/Scripts/first-load-budgets.js):
 *
 *   - Login.tsx loads OtpCodeInput and AuthenticatorAppSetupCode lazily so
 *     first-time /accounts/login visitors do not download 2FA controls before
 *     reaching a second-step screen;
 *   - ModelAPI.ts imports FormType from Types/FormType rather than
 *     ModelForm.tsx so pages that only read models (such as a status page
 *     overview) do not pull the form framework into their first load;
 *   - PageSkeleton.tsx imports card frame/padding class names from
 *     CardClasses.ts rather than Card.tsx.
 */

const PACKAGES_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");

afterEach(() => {
  cleanup();
});

describe("first-load lazy wrappers and decoupled exports", () => {
  test("LazyOtpCodeInput loads OtpCodeInput and forwards value changes", async () => {
    const changes: Array<string> = [];

    render(
      <LazyOtpCodeInput
        dataTestId="lazy-otp"
        onChange={(value: string) => {
          changes.push(value);
        }}
      />,
    );

    const input: HTMLElement = await screen.findByTestId("lazy-otp");

    fireEvent.change(input, { target: { value: "123456" } });
    expect(changes).toContain("123456");
  });

  test("LazyAuthenticatorAppSetupCode loads AuthenticatorAppSetupCode with its setup key", async () => {
    render(
      <LazyAuthenticatorAppSetupCode otpUrl="otpauth://totp/OneUptime:ada?secret=ABCDEFGH" />,
    );

    const toggle: HTMLElement = await screen.findByTestId(
      "authenticator-setup-key-toggle",
    );

    fireEvent.click(toggle);
    expect(screen.getByText(/ABCD/)).toBeInTheDocument();
  });

  test("Accounts Login.tsx uses LazyOtpCodeInput and LazyAuthenticatorAppSetupCode", () => {
    const source: string = fs.readFileSync(
      path.join(
        PACKAGES_ROOT,
        "App",
        "FeatureSet",
        "Accounts",
        "src",
        "Pages",
        "Login.tsx",
      ),
      "utf8",
    );

    expect(source).toContain(
      'import OtpCodeInput from "Common/UI/Components/OtpCodeInput/LazyOtpCodeInput";',
    );
    expect(source).not.toContain(
      '"Common/UI/Components/OtpCodeInput/OtpCodeInput"',
    );
    expect(source).toContain(
      'import AuthenticatorAppSetupCode from "Common/UI/Components/AuthenticatorAppSetupCode/LazyAuthenticatorAppSetupCode";',
    );
    expect(source).not.toContain(
      '"Common/UI/Components/AuthenticatorAppSetupCode/AuthenticatorAppSetupCode"',
    );
  });

  test("ModelAPI.ts reads FormType from Types/FormType while ModelForm.tsx re-exports it", () => {
    const modelApiSource: string = fs.readFileSync(
      path.join(
        PACKAGES_ROOT,
        "Common",
        "UI",
        "Utils",
        "ModelAPI",
        "ModelAPI.ts",
      ),
      "utf8",
    );

    expect(modelApiSource).toContain(
      'import { FormType } from "../../Components/Forms/Types/FormType";',
    );
    expect(modelApiSource).not.toContain("../../Components/Forms/ModelForm");
    expect(FormTypeFromModelForm).toBe(FormTypeFromTypes);
  });

  test("PageSkeleton.tsx reads card class names from CardClasses while Card.tsx re-exports them", () => {
    const skeletonSource: string = fs.readFileSync(
      path.join(
        PACKAGES_ROOT,
        "Common",
        "UI",
        "Components",
        "Page",
        "PageSkeleton.tsx",
      ),
      "utf8",
    );

    expect(skeletonSource).toContain("../Card/CardClasses");
    expect(skeletonSource).not.toContain('"../Card/Card"');
    expect(CARD_FRAME).toBe(CARD_CLASSES_FRAME);
    expect(CARD_PADDING).toBe(CARD_CLASSES_PADDING);
  });
});
