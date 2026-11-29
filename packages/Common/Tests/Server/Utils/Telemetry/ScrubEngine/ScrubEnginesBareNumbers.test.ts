import { describe, expect, test } from "@jest/globals";
import MetricPipelineRule from "../../../../../Models/DatabaseModels/MetricPipelineRule";
import {
  buildMetricScrubFilters,
  buildScrubPatternForDataType,
  CoveringScrubRule,
  isFindingScrubbed,
  METRIC_REDACT_REPLACEMENT,
} from "../../../../../Server/Utils/DataSecurity/Telemetry/TelemetryScrubCoverage";
import {
  planScrubRuleCandidates,
  ScrubRuleCandidate,
} from "../../../../../Server/Utils/DataSecurity/Telemetry/TelemetryScrubPlanner";
import MetricPipelineEngine, {
  MutableMetricRow,
} from "../../../../../Server/Utils/Telemetry/MetricPipelineEngine";
import ScrubAction from "../../../../../Server/Utils/Telemetry/ScrubAction";
import {
  compileScrubRule,
  CompiledScrubRule,
  ScrubEngineRule,
} from "../../../../../Server/Utils/Telemetry/ScrubEngine/CompiledScrubRule";
import LogScrubEngine from "../../../../../Server/Utils/Telemetry/ScrubEngine/LogScrubEngine";
import TraceScrubEngine, {
  ExceptionContent,
} from "../../../../../Server/Utils/Telemetry/ScrubEngine/TraceScrubEngine";
import { DataStoreKind } from "../../../../../Types/DataSecurity/DataStoreKind";
import {
  getScrubTarget,
  ScrubTarget,
} from "../../../../../Types/DataSecurity/TelemetryScrubTarget";
import { JSONObject, JSONValue } from "../../../../../Types/JSON";
import LogScrubAction from "../../../../../Types/Log/LogScrubAction";
import LogScrubField from "../../../../../Types/Log/LogScrubField";
import LogScrubPatternType from "../../../../../Types/Log/LogScrubPatternType";
import MetricPipelineRuleType from "../../../../../Types/Metrics/MetricPipelineRuleType";
import ObjectID from "../../../../../Types/ObjectID";
import TraceScrubField from "../../../../../Types/Trace/TraceScrubField";
import { DataTypeDetector } from "../../../../../Utils/DataSecurity/Detector";
import { getBuiltInDetectorsOf } from "../../../../../Utils/DataSecurity/Detectors/Index";
import {
  findSensitiveValues,
  TextMatch,
} from "../../../../../Utils/DataSecurity/TextScanner";
import { getContextFreeDetectorsOf } from "../../../../../Utils/Telemetry/ScrubPatternOfDataType";
import {
  findSensitiveKeyNumbers,
  isSensitiveDataInNumber,
} from "../../../../../Utils/Telemetry/ScrubSensitiveKeyNumbers";

/*
 * ---------------------------------------------------------------------------
 * A VALUE DATA SECURITY FINDS IN A NUMBER'S DIGITS ALONE IS HIDDEN BY THE
 * RULE ITS COVERAGE COUNTS, SENT AS A NUMBER UNDER ANY KEY (#11565).
 *
 * The table stores a number as its text, and Data Security reads that
 * text: a card number sent as a JSON number under a key that names
 * nothing - payment.ref: 4539148803436467 - is a card to it, by its shape,
 * its brand's range and length and its Luhn check, and its coverage counts
 * a Credit Card rule for the finding. But a rule kept every number under a
 * key that names nothing (#11383's choice, for timestamps and ids), so the
 * card stayed while the finding said it was hidden. So did a PESEL or a
 * CPF sent as a number, under Scrub It's Custom Regex rule for its type,
 * and a card or an SSN sent as a number under a key that looks secret,
 * under a Sensitive Attribute Keys rule.
 *
 * Now each rule hides such a number where its type's own detectors find a
 * value in its digits and validate it - in a log's attributes, a span's,
 * an event's, a link's and an exception's, and a session replay's (App's
 * suite) - while a timestamp, a count, an id that fails the check, and an
 * AI call's token counts under a key that looks secret stay the numbers
 * they are. A metric's rule reads a number as its text already, and still
 * hides it.
 * ---------------------------------------------------------------------------
 */

const PROJECT_ID: string = "0192f1a0-0000-7000-8000-000000115650";
const RULE_ID: string = "0192f1a0-0000-7000-8000-000000115651";

const ACTIONS: ReadonlyArray<string> = [
  LogScrubAction.Redact,
  LogScrubAction.Mask,
  LogScrubAction.Hash,
];

// A key that names no type: Data Security reads its value by its shape alone.
const UNNAMED_KEY: string = "payment.ref";

function compiled(rule: ScrubEngineRule): CompiledScrubRule {
  const result: CompiledScrubRule | null = compileScrubRule({
    _id: RULE_ID,
    projectId: new ObjectID(PROJECT_ID),
    ...rule,
  });

  expect(result).not.toBeNull();

  return result!;
}

function logRule(
  patternType: string,
  action: string = LogScrubAction.Redact,
  more: Partial<ScrubEngineRule> = {},
): CompiledScrubRule {
  return compiled({
    patternType,
    scrubAction: action,
    fieldsToScrub: LogScrubField.Both,
    ...more,
  });
}

function traceRule(
  patternType: string,
  action: string = LogScrubAction.Redact,
  more: Partial<ScrubEngineRule> = {},
): CompiledScrubRule {
  return compiled({
    patternType,
    scrubAction: action,
    fieldsToScrub: TraceScrubField.All,
    ...more,
  });
}

// What a rule makes of a value's text, by its action: the very function the engines write with.
function hiddenAs(
  text: string,
  action: string,
  patternType: string = LogScrubPatternType.CreditCard,
): string {
  return ScrubAction.apply({
    match: text,
    action,
    patternType,
    projectId: PROJECT_ID,
  });
}

function logAttributes(
  attributes: JSONObject,
  rule: CompiledScrubRule,
): JSONObject {
  return LogScrubEngine.scrubLog(
    { body: "", attributes: JSON.parse(JSON.stringify(attributes)) },
    [rule],
    null,
    { countValues: false },
  )["attributes"] as JSONObject;
}

// A body with its Luhn check digit: what makes a card's number pass it.
function withLuhnCheckDigit(body: string): string {
  let sum: number = 0;

  for (let index: number = 0; index < body.length; index++) {
    let digit: number = Number(body[body.length - 1 - index]);

    if (index % 2 === 0) {
      digit *= 2;

      if (digit > 9) {
        digit -= 9;
      }
    }

    sum += digit;
  }

  return `${body}${(10 - (sum % 10)) % 10}`;
}

// What Data Security finds in a text with every built-in detector: no test value.
function findsIn(text: string): Array<TextMatch> {
  return findSensitiveValues(text).filter((match: TextMatch): boolean => {
    return !match.isTestValue;
  });
}

// Cards of each brand, sent as numbers: none of them a published test number.
const CARDS: ReadonlyArray<[string, number]> = [
  ["Visa", Number(withLuhnCheckDigit("453914880343646"))],
  ["Mastercard", Number(withLuhnCheckDigit("542523343010990"))],
  ["American Express", Number(withLuhnCheckDigit("34567890123456"))],
  ["Discover", Number(withLuhnCheckDigit("601155667788990"))],
  ["JCB", Number(withLuhnCheckDigit("353011234567890"))],
];

/*
 * Numbers no rule hides: a Unix time in seconds, milliseconds and
 * microseconds, an order id one digit from a card (its Luhn check fails),
 * sixteen digits that pass the check but start as no brand does, a count,
 * a price, a port and a negative.
 */
const KEPT_NUMBERS: ReadonlyArray<number> = [
  1732838400,
  1732838400000,
  1732838400000000,
  4539148803436468,
  Number(withLuhnCheckDigit("912345678901234")),
  Number(withLuhnCheckDigit("712345678901234")),
  42,
  19.99,
  8080,
  -1,
  0,
];

describe("preconditions: what Data Security finds in these numbers' text", () => {
  test("each card is a card to it, and no test number", () => {
    for (const [brand, card] of CARDS) {
      expect([
        brand,
        findsIn(String(card)).map((match: TextMatch): string => {
          return match.dataTypeId;
        }),
      ]).toEqual([brand, ["credit-card-number"]]);
    }
  });

  test("no near miss is anything to it", () => {
    for (const value of KEPT_NUMBERS) {
      expect([value, findsIn(String(value))]).toEqual([value, []]);
    }
  });
});

describe("a Credit Card rule hides a card sent as a number under a key that names nothing (#11565)", () => {
  test.each(ACTIONS)("in a log's attributes, %s", (action: string) => {
    for (const [brand, card] of CARDS) {
      expect([
        brand,
        logAttributes(
          { [UNNAMED_KEY]: card, "order.total": 42 },
          logRule(LogScrubPatternType.CreditCard, action),
        ),
      ]).toEqual([
        brand,
        { [UNNAMED_KEY]: hiddenAs(String(card), action), "order.total": 42 },
      ]);
    }
  });

  test.each(ACTIONS)(
    "in a span's, an event's and a link's attributes, %s",
    (action: string) => {
      const card: number = CARDS[0]![1];
      const row: JSONObject = TraceScrubEngine.scrubSpan(
        {
          name: "POST /pay",
          attributes: { [UNNAMED_KEY]: card },
          events: [{ name: "charged", attributes: { ref: card } }],
          links: [{ attributes: { ref: card } }],
        },
        [traceRule(LogScrubPatternType.CreditCard, action)],
        null,
        { countValues: false },
      );
      const hidden: string = hiddenAs(String(card), action);

      expect((row["attributes"] as JSONObject)[UNNAMED_KEY]).toBe(hidden);
      expect(
        ((row["events"] as Array<JSONObject>)[0]!["attributes"] as JSONObject)[
          "ref"
        ],
      ).toBe(hidden);
      expect(
        ((row["links"] as Array<JSONObject>)[0]!["attributes"] as JSONObject)[
          "ref"
        ],
      ).toBe(hidden);
    },
  );

  test("in an exception's attributes", () => {
    const card: number = CARDS[1]![1];
    const content: ExceptionContent = TraceScrubEngine.scrubExceptionContent(
      {
        message: "charge failed",
        stackTrace: "at charge (pay.js:7)",
        attributes: { [UNNAMED_KEY]: card },
      },
      [
        compiled({
          patternType: LogScrubPatternType.CreditCard,
          scrubAction: LogScrubAction.Redact,
          fieldsToScrub: TraceScrubField.Events,
        }),
      ],
    );

    expect(content.attributes).toEqual({ [UNNAMED_KEY]: "[REDACTED]" });
  });

  test("keeps every number that is no card: timestamps, an id that fails the check, sixteen digits of no brand, counts", () => {
    for (const value of KEPT_NUMBERS) {
      expect(
        logAttributes(
          { [UNNAMED_KEY]: value },
          logRule(LogScrubPatternType.CreditCard),
        ),
      ).toEqual({ [UNNAMED_KEY]: value });

      const row: JSONObject = TraceScrubEngine.scrubSpan(
        {
          name: "GET /",
          attributes: { [UNNAMED_KEY]: value },
          events: [],
          links: [],
        },
        [traceRule(LogScrubPatternType.CreditCard)],
        null,
        { countValues: false },
      );

      expect((row["attributes"] as JSONObject)[UNNAMED_KEY]).toBe(value);
    }
  });

  test("a card's text, in groups or alone, is hidden as before", () => {
    expect(
      logAttributes(
        { [UNNAMED_KEY]: "4539 1488 0343 6467", note: String(CARDS[0]![1]) },
        logRule(LogScrubPatternType.CreditCard),
      ),
    ).toEqual({ [UNNAMED_KEY]: "[REDACTED]", note: "[REDACTED]" });
  });

  test("a Phone or SSN rule still keeps ten or nine digits no word or key names, and hides them under the key that does", () => {
    expect(
      logAttributes(
        { [UNNAMED_KEY]: 2012345678, "user.phone": 2012345678 },
        logRule(LogScrubPatternType.PhoneNumber),
      ),
    ).toEqual({ [UNNAMED_KEY]: 2012345678, "user.phone": "[REDACTED]" });
    expect(
      logAttributes(
        { [UNNAMED_KEY]: 536221234, "customer.ssn": 536221234 },
        logRule(LogScrubPatternType.SSN),
      ),
    ).toEqual({ [UNNAMED_KEY]: 536221234, "customer.ssn": "[REDACTED]" });
  });
});

/*
 * A number of a type with no built-in pattern, found in its digits alone:
 * the first one up from `from` whose text Data Security finds as that type
 * with every built-in detector, and no other - none a test value.
 */
function numberOfType(dataTypeId: string, from: number): number {
  for (let value: number = from; value < from + 200_000; value++) {
    const found: Array<TextMatch> = findsIn(String(value));

    if (
      found.length === 1 &&
      found[0]!.dataTypeId === dataTypeId &&
      found[0]!.start === 0 &&
      found[0]!.end === String(value).length
    ) {
      return value;
    }
  }

  throw new Error(`no ${dataTypeId} found from ${from}`);
}

/*
 * A number of the type's shape that its detectors refuse: Scrub It's
 * pattern finds it as text, its checksum fails.
 */
function nearMissOfType(dataTypeId: string, value: number): number {
  const pattern: RegExp = new RegExp(buildScrubPatternForDataType(dataTypeId)!);

  for (let next: number = value + 1; next < value + 1_000; next++) {
    const text: string = String(next);

    if (
      pattern.test(text) &&
      findSensitiveValues(text, {
        detectors: getBuiltInDetectorsOf(dataTypeId),
      }).length === 0
    ) {
      return next;
    }
  }

  throw new Error(`no near miss of ${dataTypeId} after ${value}`);
}

// Types found in a number's digits alone, which Scrub It makes a Custom Regex rule for.
const NUMBER_TYPES: ReadonlyArray<[string, number]> = [
  ["pl-pesel", 85031212340],
  ["tr-tckn", 10000000140],
  ["br-cpf", 12345678900],
  ["ro-cnp", 1850312123400],
];

describe("Scrub It's Custom Regex rule for a type hides a number of that type its detectors validate (#11565)", () => {
  test.each(NUMBER_TYPES)(
    "%s sent as a number under a key that names nothing",
    (dataTypeId: string, from: number) => {
      const value: number = numberOfType(dataTypeId, from);
      const nearMiss: number = nearMissOfType(dataTypeId, value);
      const pattern: string | null = buildScrubPatternForDataType(dataTypeId);

      expect(pattern).not.toBeNull();

      for (const action of ACTIONS) {
        expect(
          logAttributes(
            { [UNNAMED_KEY]: value, near: nearMiss, at: 1732838400 },
            logRule(LogScrubPatternType.Custom, action, {
              customRegex: pattern,
            }),
          ),
        ).toEqual({
          [UNNAMED_KEY]: hiddenAs(
            String(value),
            action,
            LogScrubPatternType.Custom,
          ),
          near: nearMiss,
          at: 1732838400,
        });
      }

      const row: JSONObject = TraceScrubEngine.scrubSpan(
        {
          name: "GET /",
          attributes: { [UNNAMED_KEY]: value, near: nearMiss },
          events: [{ name: "read", attributes: { ref: value } }],
          links: [],
        },
        [
          traceRule(LogScrubPatternType.Custom, LogScrubAction.Redact, {
            customRegex: pattern,
          }),
        ],
        null,
        { countValues: false },
      );

      expect(row["attributes"]).toEqual({
        [UNNAMED_KEY]: "[REDACTED]",
        near: nearMiss,
      });
      expect(
        ((row["events"] as Array<JSONObject>)[0]!["attributes"] as JSONObject)[
          "ref"
        ],
      ).toBe("[REDACTED]");
    },
  );

  test("a pattern a person wrote reads a number as it always has: kept", () => {
    const value: number = numberOfType("pl-pesel", 85031212340);

    expect(
      logAttributes(
        { [UNNAMED_KEY]: value },
        logRule(LogScrubPatternType.Custom, LogScrubAction.Redact, {
          customRegex: "(?<![0-9])[0-9]{11}(?![0-9])",
        }),
      ),
    ).toEqual({ [UNNAMED_KEY]: value });
  });

  test("its text is hidden as it always was, a near miss's too: the pattern itself validates nothing", () => {
    const value: number = numberOfType("pl-pesel", 85031212340);
    const nearMiss: number = nearMissOfType("pl-pesel", value);

    expect(
      logAttributes(
        { a: String(value), b: String(nearMiss) },
        logRule(LogScrubPatternType.Custom, LogScrubAction.Redact, {
          customRegex: buildScrubPatternForDataType("pl-pesel")!,
        }),
      ),
    ).toEqual({ a: "[REDACTED]", b: "[REDACTED]" });
  });

  test("Scrub It's pattern of each type reads a number by that type's own detectors that need no context", () => {
    for (const [dataTypeId] of NUMBER_TYPES) {
      expect(getContextFreeDetectorsOf(dataTypeId).length).toBeGreaterThan(0);
      expect(
        getContextFreeDetectorsOf(dataTypeId).every(
          (detector: DataTypeDetector): boolean => {
            return !detector.requiresContext;
          },
        ),
      ).toBe(true);
    }
  });
});

describe("a Sensitive Attribute Keys rule hides a number under a key that looks secret where Data Security finds data in it (#11565)", () => {
  const card: number = CARDS[0]![1];

  test.each(ACTIONS)(
    "a card and an SSN sent as numbers, %s",
    (action: string) => {
      expect(
        logAttributes(
          { card_number: card, ssn: 536221234 },
          logRule(LogScrubPatternType.SensitiveKeys, action),
        ),
      ).toEqual({
        card_number: hiddenAs(
          String(card),
          action,
          LogScrubPatternType.SensitiveKeys,
        ),
        ssn: hiddenAs("536221234", action, LogScrubPatternType.SensitiveKeys),
      });
    },
  );

  test("in a span's attributes, an event's and an exception's", () => {
    const row: JSONObject = TraceScrubEngine.scrubSpan(
      {
        name: "POST /pay",
        attributes: { card_number: card, "gen_ai.usage.input_tokens": 1532 },
        events: [{ name: "charged", attributes: { card_number: card } }],
        links: [],
      },
      [traceRule(LogScrubPatternType.SensitiveKeys)],
      null,
      { countValues: false },
    );

    expect(row["attributes"]).toEqual({
      card_number: "[REDACTED]",
      "gen_ai.usage.input_tokens": 1532,
    });
    expect(
      ((row["events"] as Array<JSONObject>)[0]!["attributes"] as JSONObject)[
        "card_number"
      ],
    ).toBe("[REDACTED]");

    const content: ExceptionContent = TraceScrubEngine.scrubExceptionContent(
      {
        message: "charge failed",
        stackTrace: "at charge (pay.js:7)",
        attributes: { card_number: card },
      },
      [
        compiled({
          patternType: LogScrubPatternType.SensitiveKeys,
          scrubAction: LogScrubAction.Redact,
          fieldsToScrub: TraceScrubField.All,
        }),
      ],
    );

    expect(content.attributes).toEqual({ card_number: "[REDACTED]" });
  });

  test("inside a list or a map under the key: the numbers Data Security finds data on, and none of the others", () => {
    expect(
      logAttributes(
        { card_numbers: [card, 3], credit_card: { number: card, count: 2 } },
        logRule(LogScrubPatternType.SensitiveKeys),
      ),
    ).toEqual({
      card_numbers: ["[REDACTED]", 3],
      credit_card: { number: "[REDACTED]", count: 2 },
    });
  });

  test("keeps the numbers nothing is found in: an AI call's token counts, a count, a version, a time, true or false", () => {
    const attributes: JSONObject = {
      "gen_ai.usage.input_tokens": 1532,
      "gen_ai.usage.output_tokens": 204,
      "llm.token_count.total": 98765,
      secret_version: 3,
      password_length: 12,
      token: 1732838400,
      token_valid: true,
      "http.request.header.cookie_count": 2,
    };

    expect(
      logAttributes(attributes, logRule(LogScrubPatternType.SensitiveKeys)),
    ).toEqual(attributes);

    for (const key of Object.keys(attributes)) {
      const value: JSONValue = attributes[key]!;

      if (typeof value === "number") {
        expect([key, isSensitiveDataInNumber(key, value)]).toEqual([
          key,
          false,
        ]);
        expect([key, findSensitiveKeyNumbers(key, value)]).toEqual([key, null]);
      }
    }
  });

  test("texts under the key are hidden whole, as before", () => {
    expect(
      logAttributes(
        { api_key: "abc", card_number: "4539 1488 0343 6467", note: card },
        logRule(LogScrubPatternType.SensitiveKeys),
      ),
    ).toEqual({
      api_key: "[REDACTED]",
      card_number: "[REDACTED]",
      note: card,
    });
  });
});

describe("a Custom Regex rule that names an attribute reads a number in it as its text (#11565)", () => {
  // Scrub It's rule for a bank account number, found under the key that names it: its shape, in that attribute alone.
  function contextRuleFor(
    dataTypeId: string,
    location: string,
  ): ScrubRuleCandidate {
    const target: ScrubTarget = getScrubTarget(
      DataStoreKind.TelemetryLogs,
      location,
    )!;
    const candidate: ScrubRuleCandidate | undefined = planScrubRuleCandidates({
      finding: {
        dataTypeId,
        location,
        target: target as ScrubTarget & { signal: "log" | "trace" },
      },
    })[0];

    expect(candidate?.attributeKeys).toEqual([target.key]);

    return candidate!;
  }

  test("Scrub It's rule for a type told apart by its key hides a number there, and nowhere else", () => {
    const candidate: ScrubRuleCandidate = contextRuleFor(
      "bank-account-number",
      "attributes.bank.account_number",
    );
    const rule: CompiledScrubRule = logRule(
      candidate.patternType,
      candidate.scrubAction,
      {
        customRegex: candidate.customRegex,
        attributeKeys: candidate.attributeKeys,
        fieldsToScrub: candidate.fieldsToScrub,
      },
    );

    expect(
      logAttributes(
        { "bank.account_number": 12345678, "order.id": 12345678 },
        rule,
      ),
    ).toEqual({
      "bank.account_number": hiddenAs(
        "12345678",
        candidate.scrubAction,
        LogScrubPatternType.Custom,
      ),
      "order.id": 12345678,
    });
  });

  test("the same pattern naming no attribute keeps the number: it is no type's own", () => {
    const candidate: ScrubRuleCandidate = contextRuleFor(
      "bank-account-number",
      "attributes.bank.account_number",
    );

    expect(
      logAttributes(
        { "bank.account_number": 12345678 },
        logRule(LogScrubPatternType.Custom, LogScrubAction.Redact, {
          customRegex: candidate.customRegex,
        }),
      ),
    ).toEqual({ "bank.account_number": 12345678 });
  });

  test("in a span's attribute too, and a number its pattern does not find stays", () => {
    const row: JSONObject = TraceScrubEngine.scrubSpan(
      {
        name: "GET /",
        attributes: { "bank.account_number": 12345678, other: 12345678 },
        events: [],
        links: [],
      },
      [
        traceRule(LogScrubPatternType.Custom, LogScrubAction.Redact, {
          customRegex: "(?<![0-9-])[0-9]{6,17}(?![0-9-])",
          attributeKeys: ["bank.account_number"],
        }),
      ],
      null,
      { countValues: false },
    );

    expect(row["attributes"]).toEqual({
      "bank.account_number": "[REDACTED]",
      other: 12345678,
    });
    expect(
      logAttributes(
        { "bank.account_number": 42 },
        logRule(LogScrubPatternType.Custom, LogScrubAction.Redact, {
          customRegex: "(?<![0-9-])[0-9]{6,17}(?![0-9-])",
          attributeKeys: ["bank.account_number"],
        }),
      ),
    ).toEqual({ "bank.account_number": 42 });
  });
});

describe("coverage and the rule agree on a number: every rule coverage counts hides it (#11565)", () => {
  function coveringOf(candidate: ScrubRuleCandidate): CoveringScrubRule {
    const rule: CoveringScrubRule = {
      id: "scrub-it",
      name: "Scrub It",
      signal: candidate.signal,
      patternType: candidate.patternType,
      customRegex: candidate.customRegex,
      fieldsToScrub: candidate.fieldsToScrub,
    };

    if ((candidate.attributeKeys || []).length > 0) {
      rule.attributeKeys = [...candidate.attributeKeys!];
    }

    return rule;
  }

  function engineRuleOf(candidate: ScrubRuleCandidate): CompiledScrubRule {
    return compiled({
      patternType: candidate.patternType,
      customRegex: candidate.customRegex,
      scrubAction: candidate.scrubAction,
      fieldsToScrub: candidate.fieldsToScrub,
      attributeKeys: candidate.attributeKeys,
    });
  }

  const cases: ReadonlyArray<[string, string, number]> = [
    ["credit-card-number", UNNAMED_KEY, CARDS[0]![1]],
    ["credit-card-number", "card_number", CARDS[2]![1]],
    ["us-ssn", "ssn", 536221234],
    ["pl-pesel", UNNAMED_KEY, numberOfType("pl-pesel", 85031212340)],
    ["br-cpf", UNNAMED_KEY, numberOfType("br-cpf", 12345678900)],
  ];

  test.each(cases)(
    "%s under %s: each of Scrub It's rules coverage counts hides it",
    (dataTypeId: string, key: string, value: number) => {
      const location: string = `attributes.${key}`;
      const target: ScrubTarget = getScrubTarget(
        DataStoreKind.TelemetryLogs,
        location,
      )!;
      const found: Array<TextMatch> = findSensitiveValues(String(value), {
        hintedDataTypeIds: new Set<string>(),
      });
      const isFoundByContext: boolean = found.some(
        (match: TextMatch): boolean => {
          return match.dataTypeId === dataTypeId && match.fromContext === true;
        },
      );
      let counted: number = 0;

      for (const candidate of planScrubRuleCandidates({
        finding: {
          dataTypeId,
          location,
          target: target as ScrubTarget & { signal: "log" | "trace" },
        },
      })) {
        if (
          !isFindingScrubbed(
            { rules: [coveringOf(candidate)] },
            {
              kind: DataStoreKind.TelemetryLogs,
              dataTypeId,
              location,
              isFoundByContext,
              isFoundByModel: false,
            },
          )
        ) {
          continue;
        }

        counted++;

        expect([
          candidate.source,
          candidate.patternType,
          logAttributes({ [key]: value }, engineRuleOf(candidate))[key],
        ]).not.toEqual([candidate.source, candidate.patternType, value]);
      }

      expect(counted).toBeGreaterThan(0);
    },
  );
});

function metricRow(attributes: JSONObject): MutableMetricRow {
  return {
    name: "payments",
    attributes: { ...attributes },
    attributeKeys: Object.keys(attributes).sort(),
  };
}

describe("a metric's rule reads a number as its text already (#11565)", () => {
  test("Scrub It's metric rule for a card redacts one sent as a number, and keeps a time", () => {
    const rule: MetricPipelineRule = new MetricPipelineRule();

    rule.id = ObjectID.generate();
    rule.ruleType = MetricPipelineRuleType.RedactAttribute;
    rule.addAttributeKey = UNNAMED_KEY;
    rule.redactReplacement = METRIC_REDACT_REPLACEMENT;
    rule.filters = buildMetricScrubFilters("credit-card-number", UNNAMED_KEY, {
      isFoundByContext: false,
    });

    expect(
      MetricPipelineEngine.applyRules(
        metricRow({ [UNNAMED_KEY]: CARDS[0]![1] }),
        [rule],
        [],
      )!.attributes,
    ).toEqual({ [UNNAMED_KEY]: METRIC_REDACT_REPLACEMENT });
    expect(
      MetricPipelineEngine.applyRules(
        metricRow({ [UNNAMED_KEY]: 1732838400000 }),
        [rule],
        [],
      )!.attributes,
    ).toEqual({ [UNNAMED_KEY]: 1732838400000 });
  });
});
