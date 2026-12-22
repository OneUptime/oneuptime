import ExceptionCode from "../../../Types/Exception/ExceptionCode";
import ServiceUnavailableException from "../../../Types/Exception/ServiceUnavailableException";
import UsageWriteOutcomeUnknownException from "../../../Types/Exception/UsageWriteOutcomeUnknownException";
import { describe, expect, test } from "@jest/globals";

/*
 * A usage write whose outcome is not known keeps the rows it was for
 * claimed: they are neither charged again nor given back (#12373). These
 * pin how such a write is told apart from a refusal, which gives them back.
 */
describe("UsageWriteOutcomeUnknownException", () => {
  test("is a service-unavailable failure, with its message", () => {
    const error: UsageWriteOutcomeUnknownException =
      new UsageWriteOutcomeUnknownException("socket hang up");

    expect(error).toBeInstanceOf(ServiceUnavailableException);
    expect(error).toBeInstanceOf(Error);
    expect(error.code).toBe(ExceptionCode.ServiceUnavailableException);
    expect(error.message).toBe("socket hang up");
    expect(error.isUsageWriteOutcomeUnknown).toBe(true);
  });

  test("is told apart by its class", () => {
    expect(
      UsageWriteOutcomeUnknownException.isOutcomeUnknown(
        new UsageWriteOutcomeUnknownException("timed out"),
      ),
    ).toBe(true);
  });

  test("and by its mark, when another copy of the module made it", () => {
    const fromAnotherCopy: Error = Object.assign(new Error("timed out"), {
      isUsageWriteOutcomeUnknown: true,
    });

    expect(
      UsageWriteOutcomeUnknownException.isOutcomeUnknown(fromAnotherCopy),
    ).toBe(true);
  });

  test.each([
    ["a plain error", new Error("Payment method was removed")],
    [
      "another service-unavailable failure",
      new ServiceUnavailableException("Stripe is down"),
    ],
    ["a mark that is not exactly true", { isUsageWriteOutcomeUnknown: "true" }],
    ["a mark that is false", { isUsageWriteOutcomeUnknown: false }],
    ["null", null],
    ["undefined", undefined],
    ["a string", "isUsageWriteOutcomeUnknown"],
  ])(
    "is not %s: a refusal gives its rows back",
    (_name: string, error: unknown) => {
      expect(UsageWriteOutcomeUnknownException.isOutcomeUnknown(error)).toBe(
        false,
      );
    },
  );
});
