import fs from "fs";
import path from "path";
import { describe, expect, test } from "@jest/globals";
import {
  isProjectNameServerError,
  isPromoCodeServerError,
} from "../../../../UI/Components/Project/CreateProjectServerErrors";
import { FastestRun, fastestRun } from "../../../Helpers/FastestRun";

/*
 * Project/CreateProjectServerErrors: which of the server's answers to a new
 * project are about the promo code, and which about the name, so the Create
 * New Project dialog says each under its field (Field.ownsServerError).
 *
 * The answers are read from ProjectService itself, so a reworded one that
 * no longer names its field fails here rather than going back to the top of
 * the dialog unnoticed.
 */

const BILLING_ERROR_SOURCE: string = fs.readFileSync(
  path.resolve(
    __dirname,
    "../../../../../../rust/crates/ou-billing/src/error.rs",
  ),
  "utf8",
);

describe("the promo code's answers", () => {
  const promoAnswers: Array<string> = [
    "Promo code is invalid.",
    "Invalid promo code",
    "This promocode has already been used.",
    "This promocode is assigned to a different user and cannot be used.",
    "Promocode is not valid for this plan. Please select the Growth plan.",
    // Reworded to say what to do next (#6836), and still the field's.
    "This promo code is not valid. Check it for typos, or leave Promo Code empty to create the project without it.",
    "This promo code has already been used. Leave Promo Code empty to create the project without it.",
    "This promo code belongs to another account. Leave Promo Code empty to create the project without it.",
  ];

  test.each(promoAnswers)("%p is the promo code's", (message: string) => {
    expect(isPromoCodeServerError(message)).toBe(true);
    expect(isProjectNameServerError(message)).toBe(false);
  });

  test("the Rust billing crate's promo code error names the promo code", () => {
    const match: RegExpMatchArray | null = BILLING_ERROR_SOURCE.match(
      /pub const PROMO_CODE_INVALID:\s*&str\s*=\s*"([^"]+)";/,
    );
    const message: string = match?.[1] || "";

    expect(message).toBe("Invalid promo code");
    expect(isPromoCodeServerError(message)).toBe(true);
    expect(isProjectNameServerError(message)).toBe(false);
  });
});

describe("the name's answer", () => {
  test("a name another of the reader's projects has is the name's", () => {
    expect(
      isProjectNameServerError("Project with the same name already exists"),
    ).toBe(true);
    expect(
      isPromoCodeServerError("Project with the same name already exists"),
    ).toBe(false);
  });

  test("the reworded duplicate-name refusal is recognised as the name's", () => {
    expect(
      isProjectNameServerError(
        "You already have a project with the same name. Choose another name.",
      ),
    ).toBe(true);
  });
});

describe("answers about nothing on the form", () => {
  test.each([
    "Server error. Please try again.",
    "You do not have permission to create projects.",
    "",
  ])("%p is neither field's", (message: string) => {
    expect(isPromoCodeServerError(message)).toBe(false);
    expect(isProjectNameServerError(message)).toBe(false);
  });

  test("a long answer is read in time that grows with it", () => {
    const long: string = `${"promo ".repeat(80000)}code`;

    const run: FastestRun<boolean> = fastestRun({
      run: (): boolean => {
        return isPromoCodeServerError(long) || isProjectNameServerError(long);
      },
      limitInMs: 2000,
    });

    expect(run.result).toBe(true);
    expect(run.inMs).toBeLessThan(2000);
  });
});
