import getProviderBucket from "../../../Types/CallAndSMS/ProviderBucket";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

const OF_TWO: JSONObject = {
  SMPP: { host: "smsc.example.com" },
  Telnyx: { fromNumber: "+14155550100" },
};

describe("What is saved for one provider of a channel", () => {
  test.each([
    ["its own settings", OF_TWO, "SMPP", { host: "smsc.example.com" }],
    ["none, where only others have some", OF_TWO, "Plivo", {}],
    [
      "those of a column from before they were kept apart",
      { host: "smsc.example.com" },
      "SMPP",
      { host: "smsc.example.com" },
    ],
    ["none of an empty column", {}, "SMPP", {}],
    ["none of no column", undefined, "SMPP", {}],
    ["none of null", null, "SMPP", {}],
    ["none of a list", [{ host: "smsc.example.com" }], "SMPP", {}],
    ["none of a text", '{"SMPP":{"host":"smsc.example.com"}}', "SMPP", {}],
  ])(
    "%s",
    (_what: string, saved: unknown, provider: string, expected: JSONObject) => {
      expect(getProviderBucket(saved, provider)).toEqual(expected);
    },
  );

  test("a form that changes them does not change what was read", () => {
    const read: JSONObject = getProviderBucket(OF_TWO, "SMPP");

    read["host"] = "other.example.com";

    expect(OF_TWO["SMPP"]).toEqual({ host: "smsc.example.com" });
  });
});
