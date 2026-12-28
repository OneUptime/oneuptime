import { describe, expect, test } from "@jest/globals";
import {
  ExtendTrialResult,
  emptyExtendTrialResult,
  readExtendTrialResult,
  toExtendTrialResultJSON,
} from "../../../Types/Billing/ExtendTrialResult";
import { JSONObject } from "../../../Types/JSON";

describe("ExtendTrialResult", () => {
  test("round-trips voided invoice ids and failures", () => {
    const result: ExtendTrialResult = {
      voidedInvoiceIds: ["in_open_1", "in_open_2"],
      failedToVoidInvoices: [
        {
          invoiceId: "in_open_3",
          invoiceNumber: "ACME-0010",
          error: "Stripe rate limited",
        },
        {
          invoiceId: "in_open_4",
          error: "Could not void this invoice.",
        },
      ],
    };

    const json: JSONObject = toExtendTrialResultJSON(result);

    expect(json).toEqual({
      voidedInvoiceIds: ["in_open_1", "in_open_2"],
      failedToVoidInvoices: [
        {
          invoiceId: "in_open_3",
          invoiceNumber: "ACME-0010",
          error: "Stripe rate limited",
        },
        {
          invoiceId: "in_open_4",
          error: "Could not void this invoice.",
        },
      ],
    });
    expect("voidOpenInvoicesError" in json).toBe(false);
    expect(readExtendTrialResult(json)).toEqual(result);
  });

  test("round-trips voidOpenInvoicesError when set", () => {
    const result: ExtendTrialResult = {
      voidedInvoiceIds: [],
      failedToVoidInvoices: [],
      voidOpenInvoicesError: "Stripe is unavailable",
    };

    const json: JSONObject = toExtendTrialResultJSON(result);

    expect(json["voidOpenInvoicesError"]).toBe("Stripe is unavailable");
    expect(readExtendTrialResult(json)).toEqual(result);
  });

  test.each([null, undefined, "ok", 42, true, ["in_1"]])(
    "returns an empty result for non-object payload %p",
    (value: unknown) => {
      expect(readExtendTrialResult(value as never)).toEqual(
        emptyExtendTrialResult(),
      );
    },
  );

  test("filters malformed entries from voidedInvoiceIds and failedToVoidInvoices", () => {
    expect(
      readExtendTrialResult({
        voidedInvoiceIds: ["in_1", "", "  ", 42, null],
        failedToVoidInvoices: [
          null,
          "not-an-object",
          { error: "missing id" },
          { invoiceId: "  ", error: "blank id" },
          { invoiceId: "in_2", invoiceNumber: "   ", error: "failed" },
        ],
        voidOpenInvoicesError: "   ",
      }),
    ).toEqual({
      voidedInvoiceIds: ["in_1"],
      failedToVoidInvoices: [
        {
          invoiceId: "in_2",
          invoiceNumber: undefined,
          error: "failed",
        },
      ],
    });
  });
});
