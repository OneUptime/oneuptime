import { describe, expect, test } from "@jest/globals";
import ToolResultSerializer, {
  SECURITY_OBSERVABLE_RULE_NAMES,
  SerializedResult,
} from "../../../../../Server/Utils/AI/Toolbox/Serializer";
import { JSONObject } from "../../../../../Types/JSON";
import { DIGIT_ZEROS } from "../../../../../Utils/DataSecurity/DigitReadings";
import {
  findSensitiveValues,
  TextMatch,
} from "../../../../../Utils/DataSecurity/TextScanner";
import { FastestRun, fastestRun } from "../../../../Helpers/FastestRun";

/*
 * ---------------------------------------------------------------------------
 * A TOOL RESULT HIDES EVERY CARD DATA SECURITY'S CARD DETECTORS FIND — IN A
 * ROW OR IN GROUPS, IN EVERY READING — AND KEEPS SPAN IDS, TRACE IDS,
 * TIMESTAMPS AND NON-CARD ORDER NUMBERS (#11707).
 * ---------------------------------------------------------------------------
 */

function redacted(text: string): string {
  return ToolResultSerializer.redact(text).text;
}

function foundCards(text: string): Array<string> {
  return findSensitiveValues(text)
    .filter((match: TextMatch): boolean => {
      return match.dataTypeId === "credit-card-number";
    })
    .map((match: TextMatch): string => {
      return text.slice(match.start, match.end);
    });
}

describe("a card Data Security finds is hidden in a row or in groups, in every reading", () => {
  test.each([
    [
      "16 contiguous digits (Visa)",
      "charged 4111111111111111 ok",
      "charged [redacted-card] ok",
    ],
    [
      "16 contiguous digits (Visa non-test)",
      "payment.ref=4539148803436467 status=ok",
      "payment.ref=[redacted-card] status=ok",
    ],
    [
      "16 contiguous digits (Mastercard)",
      "card=5555555555554444 declined",
      "card=[redacted-card] declined",
    ],
    [
      "16 contiguous digits (Discover)",
      "pan:6011111111111117",
      "pan:[redacted-card]",
    ],
    [
      "15 contiguous digits (American Express)",
      "amex 378282246310005 settled",
      "amex [redacted-card] settled",
    ],
    [
      "grouped American Express (4-6-5)",
      "amex 3782 822463 10005 settled",
      "amex [redacted-card] settled",
    ],
    [
      "14 contiguous digits (Diners Club)",
      "diners 36227206271667 ok",
      "diners [redacted-card] ok",
    ],
    [
      "19 contiguous digits (UnionPay)",
      "unionpay 6205500000000000004 ok",
      "unionpay [redacted-card] ok",
    ],
    [
      "in JSON as a bare number",
      '{"paymentRef": 4111111111111111, "status": "ok"}',
      '{"paymentRef": [redacted-card], "status": "ok"}',
    ],
    [
      "in a percent-encoded URL (contiguous)",
      "GET /login?next=%2Fpay%3Fcard%3D4111111111111111%26x%3D1",
      "GET /login?next=%2Fpay%3Fcard%3D[redacted-card]%26x%3D1",
    ],
    [
      "in a URL with %20 between groups",
      "GET /pay?card=4539%201488%200343%206467&step=2",
      "GET /pay?card=[redacted-card]&step=2",
    ],
    [
      "in a query string with plus signs between groups",
      "GET /pay?card=4539+1488+0343+6467&step=2",
      "GET /pay?card=[redacted-card]&step=2",
    ],
    [
      "in a nested query string with escaped plus signs",
      "q=a+b&return=%2Fpay%3Fcard%3D4539%2B1488%2B0343%2B6467",
      "q=a+b&return=%2Fpay%3Fcard%3D[redacted-card]",
    ],
    [
      "contiguous in fullwidth digits",
      "カード ４１１１１１１１１１１１１１１１ 決済",
      "カード [redacted-card] 決済",
    ],
    [
      "contiguous in Arabic-Indic digits",
      "بطاقة ٤١١١١١١١١١١١١١١١",
      "بطاقة [redacted-card]",
    ],
    [
      "contiguous in Persian digits",
      "کارت ۴۱۱۱۱۱۱۱۱۱۱۱۱۱۱۱",
      "کارت [redacted-card]",
    ],
    [
      "grouped with fullwidth hyphens",
      "カード ４１１１－１１１１－１１１１－１１１１ で決済",
      "カード [redacted-card] で決済",
    ],
    [
      "grouped with en dashes",
      "card 4111–1111–1111–1111 ok",
      "card [redacted-card] ok",
    ],
  ])("%s: %s", (_label: string, text: string, expected: string) => {
    expect(redacted(text)).toBe(expected);
    expect(foundCards(text).length).toBeGreaterThan(0);
  });

  test("a grouped valid card is counted as a single redaction (not double-counted)", () => {
    const result: { text: string; count: number } = ToolResultSerializer.redact(
      "card 4111 1111 1111 1111 and 4111111111111111",
    );

    expect(result.text).toBe("card [redacted-card] and [redacted-card]");
    expect(result.count).toBe(2);
  });

  test("a grouped 4-4-4-4 number stays hidden via the grouped pattern even when it fails Luhn", () => {
    const result: { text: string; count: number } = ToolResultSerializer.redact(
      "card 1234 5678 1234 5678",
    );

    expect(result.text).toBe("card [redacted-card]");
    expect(result.count).toBe(1);
  });

  test("serialized rows hide a bare card sent as a number or string under any key, and non-standard groupings under card keys", () => {
    const rows: Array<JSONObject> = [
      {
        paymentRef: 4111111111111111,
        body: "declined 5555555555554444",
        card_number: "4111 11 1111 1111 11",
      },
    ];
    const result: SerializedResult = ToolResultSerializer.serializeRows(rows);

    expect(result.text).toBe(
      "- paymentRef=[redacted-card] | body=declined [redacted-card] | card_number=[redacted-card]",
    );
    expect(result.redactionCount).toBe(3);
  });

  test("security results still hide bare and grouped card numbers", () => {
    expect(SECURITY_OBSERVABLE_RULE_NAMES).not.toContain("credit-card");

    const out: string = ToolResultSerializer.redact(
      "from 203.0.113.7 card 4111111111111111 grouped 4111-1111-1111-1111",
      { keepSecurityObservables: true },
    ).text;

    expect(out).toBe(
      "from 203.0.113.7 card [redacted-card] grouped [redacted-card]",
    );
  });
});

describe("span ids, trace ids, Unix times and non-card numbers survive", () => {
  test.each([
    ["a 16-hex span id", "spanId=00f067aa0ba902b7"],
    ["an all-numeric 16-digit span id", "spanId=1234567890123456"],
    [
      "an all-numeric 16-digit span id with Visa prefix that fails Luhn",
      "spanId=4111111111111112",
    ],
    ["a 32-hex W3C trace id", "traceId=4bf92f3577b34da6a3ce929d0e0e4736"],
    ["a Unix time in seconds", "time=1732752000 level=info"],
    ["a Unix time in milliseconds", "ts=1732752000123 level=info"],
    ["a Unix time in microseconds", "ts=1732752000123456 level=info"],
    ["a Unix time in nanoseconds", "timeUnixNano=1732752000123456789"],
    [
      "a 16-digit order number that fails the Luhn check",
      "order=4539148803436460",
    ],
    [
      "a 16-digit order number outside card brand prefixes",
      "order=9876543210987654",
    ],
    ["a 15-digit order number that fails Luhn", "order=378282246310004"],
    [
      "a fullwidth 16-digit span id that is not a card",
      "span １２３４５６７８９０１２３４５６",
    ],
  ])("%s: %s", (_label: string, text: string) => {
    expect(redacted(text)).toBe(text);
    expect(foundCards(text)).toEqual([]);
  });
});

const LENGTH: number = 400_000;
const LIMIT_IN_MS: number = 2000;

function repeat(unit: string, length: number): string {
  return unit.repeat(Math.ceil(length / unit.length)).slice(0, length);
}

const EVERY_SCRIPT_DIGITS: string = DIGIT_ZEROS.map((zero: number): string => {
  return String.fromCharCode(zero + 4);
}).join("");

describe("the card rule reads a tool result in time in line with its length", () => {
  test.each([
    ["digits without end", repeat("4", LENGTH)],
    ["contiguous cards back to back", repeat("4111111111111111 ", LENGTH)],
    ["grouped cards back to back", repeat("4111-1111-1111-1111 ", LENGTH)],
    ["every script's digits in turn", repeat(EVERY_SCRIPT_DIGITS, LENGTH)],
  ])("%s", (_label: string, text: string) => {
    const timed: FastestRun<number> = fastestRun({
      run: (): number => {
        return ToolResultSerializer.redact(text).count;
      },
      limitInMs: LIMIT_IN_MS,
    });

    expect(timed.inMs).toBeLessThan(LIMIT_IN_MS);
  });
});
