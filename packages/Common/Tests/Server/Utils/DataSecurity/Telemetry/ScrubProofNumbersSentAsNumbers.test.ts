import { describe, expect, test } from "@jest/globals";
import { ContentScanOptions } from "../../../../../Server/Utils/DataSecurity/DataSecurityScanTypes";
import {
  proveScrubRule,
  readAsSentNumber,
  ScrubProofOutcome,
  ScrubProofRowReader,
  ScrubProofRule,
} from "../../../../../Server/Utils/DataSecurity/Telemetry/TelemetryScrubProof";
import { DataStoreKind } from "../../../../../Types/DataSecurity/DataStoreKind";
import { JSONObject } from "../../../../../Types/JSON";
import LogScrubAction from "../../../../../Types/Log/LogScrubAction";
import LogScrubField from "../../../../../Types/Log/LogScrubField";
import LogScrubPatternType from "../../../../../Types/Log/LogScrubPatternType";
import ObjectID from "../../../../../Types/ObjectID";

/*
 * ---------------------------------------------------------------------------
 * A RULE IS PROVEN ON A NUMBER'S DIGITS ONLY WHEN IT HIDES THEM SENT AS A
 * NUMBER TOO (#11565).
 *
 * A proof runs a rule over the records a finding was seen in, as the
 * attributes column returns them: text alone, so a card number sent as a
 * JSON number reads back as its digits, "4539148803436467". A rule that
 * hides those digits as text but keeps them as a number - as every rule
 * did under a key that names nothing - was proven for a place where ingest
 * kept the card, and coverage counted it. Now a value at the place that is
 * the text of a number is proven as that number too, and a rule that keeps
 * the number is no proof for it; one that hides both is, and a value no
 * number is written as (02012345678) is read as the text it is.
 * ---------------------------------------------------------------------------
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-0000001156a0",
);
const CHECKOUT: string = "0192f1a0-0000-7000-8000-0000001156a1";
const NOW: Date = new Date("2026-11-29T10:00:00.000Z");

const OPTIONS: ContentScanOptions = {
  limits: {
    maxObjects: 2000,
    maxBytesPerObject: 65536,
    maxBytesTotal: 52428800,
    maxRowsPerTable: 1000,
    maxTables: 200,
    deadline: new Date("2026-11-29T11:00:00.000Z"),
  },
  customDetectors: [],
  extraHints: [],
  disabledDataTypeIds: new Set<string>(),
  allowedValues: new Set<string>(),
  exclusions: [],
  fingerprintKey: "proof-numbers-test",
};

// Cards no processor publishes: Luhn-valid Visa and Mastercard numbers.
const VISA: string = "4539148803436467";
const MASTERCARD: string = "5425233430109903";

let rowCount: number = 0;

// A log row as the occurrences read returns it: the attribute at the place, as text.
function logRow(key: string, value: string): JSONObject {
  rowCount++;

  return {
    ownerId: CHECKOUT,
    recordTime: 1795000000000 + rowCount,
    readLogId: ObjectID.generate().toString(),
    readAttributes: [[key, value]],
  };
}

function reader(
  kept: Array<JSONObject>,
  newest: Array<JSONObject> = [],
): ScrubProofRowReader {
  let reads: number = 0;

  return async (): Promise<Array<JSONObject>> => {
    reads++;

    return reads === 1 ? kept : newest;
  };
}

function rule(more: Partial<ScrubProofRule>): ScrubProofRule {
  return {
    signal: "log",
    patternType: LogScrubPatternType.CreditCard,
    scrubAction: LogScrubAction.Redact,
    fieldsToScrub: LogScrubField.Attributes,
    serviceId: CHECKOUT,
    ...more,
  };
}

async function prove(data: {
  rule: ScrubProofRule;
  dataTypeId: string;
  location: string;
  readRows: ScrubProofRowReader;
}): Promise<ScrubProofOutcome> {
  return await proveScrubRule({
    projectId: PROJECT_ID,
    rule: data.rule,
    finding: {
      findingId: "0192f1a0-0000-7000-8000-0000001156af",
      kind: DataStoreKind.TelemetryLogs,
      dataTypeId: data.dataTypeId,
      location: data.location,
      sampleRecords: [
        {
          time: "2026-11-29T09:30:00.000Z",
          logId: ObjectID.generate().toString(),
        },
      ],
    },
    options: OPTIONS,
    now: NOW,
    readRows: data.readRows,
  });
}

describe("the number a stored text may have been sent as", () => {
  test.each([
    [VISA, 4539148803436467],
    ["536221234", 536221234],
    ["0", 0],
    ["-42", -42],
    ["19.99", 19.99],
    ["1e+21", 1e21],
  ])("%s is the text of %d", (text: string, value: number) => {
    expect(readAsSentNumber(text)).toBe(value);
  });

  test.each([
    "02012345678",
    "4539 1488 0343 6467",
    "+4420794609",
    "6205500000000000004",
    "1.50",
    " 42",
    "",
    "NaN",
    "0x1F",
  ])("%j is no number's text", (text: string) => {
    expect(readAsSentNumber(text)).toBeNull();
  });

  test("anything but a text is none", () => {
    expect(readAsSentNumber(42)).toBeNull();
    expect(readAsSentNumber(null)).toBeNull();
    expect(readAsSentNumber(undefined)).toBeNull();
  });
});

describe("a card's digits at a key that names nothing (#11565)", () => {
  test("the Credit Card rule hides them as text and as a number: it covers", async () => {
    const outcome: ScrubProofOutcome = await prove({
      rule: rule({}),
      dataTypeId: "credit-card-number",
      location: "attributes.payment.ref",
      readRows: reader(
        [logRow("payment.ref", VISA)],
        [logRow("payment.ref", MASTERCARD), logRow("payment.ref", "42")],
      ),
    });

    expect(outcome.failure).toBeUndefined();
    expect(outcome.covers).toBe(true);
    expect(outcome.proof.valuesWithData).toBe(2);
    expect(outcome.proof.valuesStillWithData).toBe(0);
    expect(outcome.overreach).toBe(0);
  });

  test("a pattern a person wrote, which keeps a number under a key that names nothing, does not cover", async () => {
    const outcome: ScrubProofOutcome = await prove({
      rule: rule({
        patternType: LogScrubPatternType.Custom,
        customRegex: "(?<![0-9])[0-9]{16}(?![0-9])",
      }),
      dataTypeId: "credit-card-number",
      location: "attributes.payment.ref",
      readRows: reader([logRow("payment.ref", VISA)], []),
    });

    expect(outcome.covers).toBe(false);
    expect(outcome.proof.valuesWithData).toBe(1);
    expect(outcome.proof.valuesStillWithData).toBe(1);
  });

  test("the same pattern, naming the attribute, reads a number there as its text: it covers", async () => {
    const outcome: ScrubProofOutcome = await prove({
      rule: rule({
        patternType: LogScrubPatternType.Custom,
        customRegex: "(?<![0-9])[0-9]{16}(?![0-9])",
        attributeKeys: ["payment.ref"],
      }),
      dataTypeId: "credit-card-number",
      location: "attributes.payment.ref",
      readRows: reader([logRow("payment.ref", VISA)], []),
    });

    expect(outcome.covers).toBe(true);
    expect(outcome.proof.valuesStillWithData).toBe(0);
  });

  test("a Named Attributes rule hides a number as it hides a text: it covers", async () => {
    const outcome: ScrubProofOutcome = await prove({
      rule: rule({
        patternType: LogScrubPatternType.NamedKeys,
        attributeKeys: ["payment.ref"],
      }),
      dataTypeId: "credit-card-number",
      location: "attributes.payment.ref",
      readRows: reader([logRow("payment.ref", VISA)], []),
    });

    expect(outcome.covers).toBe(true);
  });
});

describe("a value no number is written as is proven as the text it is", () => {
  test("a national number with its leading zero under `user.phone`: a person's pattern that finds it covers", async () => {
    const outcome: ScrubProofOutcome = await prove({
      rule: rule({
        patternType: LogScrubPatternType.Custom,
        customRegex: "0[0-9]{10}",
      }),
      dataTypeId: "phone-number",
      location: "attributes.user.phone",
      readRows: reader([logRow("user.phone", "02012345678")], []),
    });

    expect(outcome.covers).toBe(true);
    expect(outcome.proof.valuesStillWithData).toBe(0);
  });

  test("a card in its groups, which no number is: the Credit Card rule covers", async () => {
    const outcome: ScrubProofOutcome = await prove({
      rule: rule({}),
      dataTypeId: "credit-card-number",
      location: "attributes.payment.ref",
      readRows: reader([logRow("payment.ref", "4539 1488 0343 6467")], []),
    });

    expect(outcome.covers).toBe(true);
  });
});
