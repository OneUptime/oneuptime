import { describe, expect, jest, test } from "@jest/globals";
import LogScrubRule from "Common/Models/DatabaseModels/LogScrubRule";
import { buildScrubPatternForDataType } from "Common/Server/Utils/DataSecurity/Telemetry/TelemetryScrubCoverage";
import { compileScrubRule } from "Common/Server/Utils/Telemetry/ScrubEngine/CompiledScrubRule";
import LogScrubAction from "Common/Types/Log/LogScrubAction";
import LogScrubPatternType from "Common/Types/Log/LogScrubPatternType";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  findSensitiveValues,
  TextMatch,
} from "Common/Utils/DataSecurity/TextScanner";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import SessionReplayScrubService, {
  CompiledScrubRule,
  SessionReplayScrubResult,
} from "../../FeatureSet/Telemetry/Services/SessionReplayScrubService";

/*
 * ---------------------------------------------------------------------------
 * A SESSION REPLAY'S NUMBER DATA SECURITY FINDS A VALUE IN IS HIDDEN BY THE
 * RULE ITS COVERAGE COUNTS, UNDER ANY KEY (#11565).
 *
 * A custom event a page sends carries numbers as numbers: a card number
 * under `payment.ref`, under `card_number`. Data Security finds a card in
 * those digits alone, and its coverage counts a Credit Card rule for it -
 * and a Sensitive Attribute Keys rule under a key that looks secret - while
 * both rules kept every number of a recording but one under a key that
 * names its type. Now each hides such a number where its type's detectors
 * validate a value in it, as a log's rule does; a timestamp, a count, an AI
 * call's token count under a key that looks secret, and rrweb's own node
 * ids and positions stay the numbers they are.
 * ---------------------------------------------------------------------------
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0193b0a1-0000-7000-8000-000000a11565",
);

const REDACTED: string = "[REDACTED]";

// Luhn-valid cards no processor publishes, sent as numbers.
const VISA: number = 4539148803436467;
const MASTERCARD: number = 5425233430109903;

function ruleOf(
  patternType: LogScrubPatternType,
  customRegex?: string | undefined,
): CompiledScrubRule {
  const rule: LogScrubRule = new LogScrubRule();
  rule.projectId = PROJECT_ID;
  rule.patternType = patternType;
  rule.scrubAction = LogScrubAction.Redact;

  if (customRegex) {
    rule.customRegex = customRegex;
  }

  const compiled: CompiledScrubRule | null = compileScrubRule(rule);

  if (!compiled) {
    throw new Error(`No rule of ${patternType}.`);
  }

  return compiled;
}

const CREDIT_CARD: CompiledScrubRule = ruleOf(LogScrubPatternType.CreditCard);
const SENSITIVE_KEYS: CompiledScrubRule = ruleOf(
  LogScrubPatternType.SensitiveKeys,
);

// A custom event the page sent with rrweb's addCustomEvent.
function customEvent(payload: JSONObject): JSONObject {
  return {
    type: 5,
    timestamp: 1_732_780_804_000,
    data: { tag: "checkout", payload },
  };
}

function payloadOf(event: JSONObject): JSONObject {
  return (event["data"] as JSONObject)["payload"] as JSONObject;
}

async function scrub(
  events: Array<JSONObject>,
  rules: Array<CompiledScrubRule>,
): Promise<SessionReplayScrubResult> {
  const result: SessionReplayScrubResult =
    await SessionReplayScrubService.scrubEvents(events, rules);

  expect(result.isComplete).toBe(true);

  return result;
}

// The first PESEL up from a number that Data Security finds alone in its digits, and no other type.
function aPesel(): number {
  for (let value: number = 85031212340; value < 85031312340; value++) {
    const found: Array<TextMatch> = findSensitiveValues(String(value)).filter(
      (match: TextMatch): boolean => {
        return !match.isTestValue;
      },
    );

    if (found.length === 1 && found[0]!.dataTypeId === "pl-pesel") {
      return value;
    }
  }

  throw new Error("No PESEL found.");
}

describe("a Credit Card rule hides a card sent as a number in a recording (#11565)", () => {
  test("under a key that names nothing, and under one that names it", async () => {
    const event: JSONObject = customEvent({
      "payment.ref": VISA,
      card: { number: MASTERCARD },
      orderId: 1732838400000,
      total: 4539148803436468,
      count: 3,
    });

    const result: SessionReplayScrubResult = await scrub(
      [event],
      [CREDIT_CARD],
    );

    expect(payloadOf(event)).toEqual({
      "payment.ref": REDACTED,
      card: { number: REDACTED },
      // A time, an id that fails the Luhn check and a count stay numbers.
      orderId: 1732838400000,
      total: 4539148803436468,
      count: 3,
    });
    expect(result.stringsScrubbed).toBe(2);
  });

  test("rrweb's own numbers stay, though a node id has a card's digits", async () => {
    const moved: JSONObject = {
      type: 3,
      timestamp: 1_732_780_801_000,
      data: {
        source: 1,
        positions: [{ x: 941, y: 377, id: VISA, timeOffset: -50 }],
      },
    };
    const before: string = JSON.stringify(moved);

    await scrub([moved], [CREDIT_CARD, SENSITIVE_KEYS]);

    expect(JSON.stringify(moved)).toBe(before);
  });
});

describe("a Sensitive Attribute Keys rule hides a number under a key that looks secret where Data Security finds data in it (#11565)", () => {
  test("a card and an SSN sent as numbers are hidden; token counts, a time and a count stay", async () => {
    const event: JSONObject = customEvent({
      card_number: VISA,
      ssn: 536221234,
      token: 2012345678,
      "gen_ai.usage.input_tokens": 1532,
      secret_version: 3,
    });

    await scrub([event], [SENSITIVE_KEYS]);

    expect(payloadOf(event)).toEqual({
      card_number: REDACTED,
      ssn: REDACTED,
      token: 2012345678,
      "gen_ai.usage.input_tokens": 1532,
      secret_version: 3,
    });
  });
});

describe("Scrub It's Custom Regex rule for a type hides a number of it in a recording (#11565)", () => {
  test("a PESEL sent as a number; a number of its shape whose checksum fails stays", async () => {
    const pesel: number = aPesel();
    const rule: CompiledScrubRule = ruleOf(
      LogScrubPatternType.Custom,
      buildScrubPatternForDataType("pl-pesel")!,
    );
    const nearMiss: number = pesel + 1;

    expect(
      findSensitiveValues(String(nearMiss)).some((match: TextMatch) => {
        return match.dataTypeId === "pl-pesel";
      }),
    ).toBe(false);

    const event: JSONObject = customEvent({ ref: pesel, other: nearMiss });

    await scrub([event], [rule]);

    expect(payloadOf(event)).toEqual({ ref: REDACTED, other: nearMiss });
  });

  test("a pattern a person wrote keeps a number, as it always has", async () => {
    const pesel: number = aPesel();
    const event: JSONObject = customEvent({ ref: pesel });

    await scrub(
      [event],
      [ruleOf(LogScrubPatternType.Custom, "(?<![0-9])[0-9]{11}(?![0-9])")],
    );

    expect(payloadOf(event)).toEqual({ ref: pesel });
  });
});
