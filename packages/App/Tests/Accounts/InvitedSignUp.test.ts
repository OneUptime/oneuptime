import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import nodePath from "path";
import {
  isInvitedSignUp,
  shouldAskForCompanyDetails,
} from "../../FeatureSet/Accounts/src/Utils/InvitedSignUp";

/*
 * THE SIGN-UP OF SOMEBODY WHO WAS INVITED (issue #6807): email (locked),
 * name and password - no company name and no phone number, on OneUptime
 * Cloud and on a self-hosted server alike. Everybody else signs up as
 * before.
 */

const REGISTER: string = fs.readFileSync(
  nodePath.join(
    __dirname,
    "..",
    "..",
    "FeatureSet",
    "Accounts",
    "src",
    "Pages",
    "Register.tsx",
  ),
  "utf8",
);

const INVITATION: { email: string; token: string } = {
  email: "grace@example.com",
  token: "a-claim-token",
};

describe("who signs up from an invitation", () => {
  test("an invitation link carries the email and its claim token", () => {
    expect(isInvitedSignUp(INVITATION)).toBe(true);
  });

  test("an email alone is not an invitation, nor a token alone, nor blanks", () => {
    expect(isInvitedSignUp({ email: INVITATION.email, token: null })).toBe(
      false,
    );
    expect(isInvitedSignUp({ email: null, token: INVITATION.token })).toBe(
      false,
    );
    expect(isInvitedSignUp({ email: " ", token: " " })).toBe(false);
    expect(isInvitedSignUp({ email: undefined, token: undefined })).toBe(false);
  });
});

describe("what the sign-up form asks", () => {
  test("neither invited nor standard sign-ups ask for a company or a phone", () => {
    expect(shouldAskForCompanyDetails({ isInvitedSignUp: true })).toBe(false);
    expect(shouldAskForCompanyDetails({ isInvitedSignUp: false })).toBe(false);
  });

  test("the form reads the invitation from its own address", () => {
    expect(REGISTER).toContain('Navigation.getQueryStringByName("email")');
    expect(REGISTER).toContain('Navigation.getQueryStringByName("token")');
  });

  test("sign-up asks only for email, name and a single password with show/hide toggle", () => {
    for (const field of [
      "companyName: true",
      "companyPhoneNumber: true",
      "selfHostedCompanyName: true",
      "selfHostedPhoneNumber: true",
      "confirmPassword",
    ]) {
      expect(REGISTER).not.toContain(field);
    }
    expect(REGISTER).toContain("includeConfirmation: false");
    expect(REGISTER).toContain("showPasswordToggle: true");
  });
});
