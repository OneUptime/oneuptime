import { describe, expect, test } from "@jest/globals";
import EmailPreheaderUtil from "../../../Utils/Email/EmailPreheaderUtil";

describe("EmailPreheaderUtil", () => {
  test("joins non-empty parts with middle dots and normalizes whitespace", () => {
    expect(
      EmailPreheaderUtil.build([
        "Critical",
        "  Checkout\n\nAPI  ",
        "Database timeout",
      ]),
    ).toBe("Critical · Checkout API · Database timeout");
  });

  test("omits empty strings, null/undefined, bare dash placeholders, and duplicates", () => {
    expect(
      EmailPreheaderUtil.build([
        "",
        null,
        undefined,
        " - ",
        "Critical",
        "Critical",
        "   ",
        "Production",
      ]),
    ).toBe("Critical · Production");
  });

  test("truncates long preview lines cleanly with an ellipsis at MAX_LENGTH", () => {
    const longPart: string = "x".repeat(220);
    const result: string = EmailPreheaderUtil.build([longPart]);

    expect(result.length).toBe(EmailPreheaderUtil.MAX_LENGTH);
    expect(result.endsWith("…")).toBe(true);
  });

  test("returns empty string when no usable parts are provided", () => {
    expect(EmailPreheaderUtil.build([null, undefined, "", "   ", "-"])).toBe(
      "",
    );
  });
});
