import { describe, expect, test } from "@jest/globals";
import ToolResultSerializer, {
  SerializedResult,
} from "../../../Server/Utils/AI/Toolbox/Serializer";
import { buildScrubPatternForDataType } from "../../../Server/Utils/DataSecurity/Telemetry/TelemetryScrubCoverage";
import ScrubAction from "../../../Server/Utils/Telemetry/ScrubAction";
import {
  compileScrubRule,
  CompiledScrubRule,
} from "../../../Server/Utils/Telemetry/ScrubEngine/CompiledScrubRule";
import LogScrubEngine from "../../../Server/Utils/Telemetry/ScrubEngine/LogScrubEngine";
import TraceScrubEngine from "../../../Server/Utils/Telemetry/ScrubEngine/TraceScrubEngine";
import { JSONObject } from "../../../Types/JSON";
import LogScrubAction from "../../../Types/Log/LogScrubAction";
import LogScrubField from "../../../Types/Log/LogScrubField";
import LogScrubPatternType from "../../../Types/Log/LogScrubPatternType";
import ObjectID from "../../../Types/ObjectID";
import TraceScrubField from "../../../Types/Trace/TraceScrubField";
import PlusAsSpaceText from "../../../Utils/DataSecurity/PlusAsSpaceText";
import {
  TextReading,
  TextReadings,
} from "../../../Utils/DataSecurity/TextReadings";
import {
  findSensitiveValues,
  TextMatch,
} from "../../../Utils/DataSecurity/TextScanner";
import { FastestRun, fastestRun } from "../../Helpers/FastestRun";

/*
 * ---------------------------------------------------------------------------
 * A CARD IN A URL INSIDE A FORM-ENCODED QUERY STRING, ITS "+" ESCAPED, IS
 * FOUND AND HIDDEN (#11341).
 *
 * A query string a form wrote reads a "+" written as a space and an
 * escaped one as the "+" the form escaped: a centenarian's personnummer,
 * pnr=19991231%2B1234, keeps its own. A URL inside such a query string -
 * a redirect's return=, a callback's next= - writes its own spaces as
 * "+"s, which the form escaped once more, so in
 * q=red+shoes&return=%2Fcheckout%3Fcard%3D4539%2B1488%2B0343%2B6467 the
 * card's groups were joined by "+"s and nothing found it. Now such a text
 * is also read with the URL inside it read as its own query string reads
 * it - an escaped "+" after an escaped "?" or "=" in the same value of the
 * form's own query string, between two characters of a value, a space -
 * beside the form's reading, so a form's own escaped "+" keeps its "+".
 * Data Security finds the card, every rule built on the detectors hides
 * it, in every engine, Mask and Hash as the card written plainly, and
 * OneUptime AI's tool results hide it.
 * ---------------------------------------------------------------------------
 */

const PROJECT_ID: string = "0192f1a0-0000-7000-8000-000000113410";

// A Visa number no processor publishes, and the same card in a form's URL.
const CARD: string = "4539 1488 0343 6467";
const NESTED_CARD: string = "4539%2B1488%2B0343%2B6467";
const FORM_WITH_CARD: string = `q=red+shoes&return=%2Fcheckout%3Fcard%3D${NESTED_CARD}`;

// An IBAN whose mod 97 holds, as Data Security's corpus writes one.
const NESTED_IBAN: string = "DE44%2B5001%2B0517%2B5407%2B3249%2B31";
const FORM_WITH_IBAN: string = `q=red+shoes&return=%2Fverify%3Fiban%3D${NESTED_IBAN}&step=2`;

describe("the reading of a form's text with the URL inside it read as its own query string", () => {
  test("reads the inner query string's escaped '+'s as its spaces, and the form's own '+'s as spaces too", () => {
    expect(PlusAsSpaceText.readNested(FORM_WITH_CARD)?.readable).toBe(
      "q=red shoes&return=/checkout?card=4539 1488 0343 6467",
    );
    expect(PlusAsSpaceText.readNested(FORM_WITH_IBAN)?.readable).toBe(
      "q=red shoes&return=/verify?iban=DE44 5001 0517 5407 3249 31&step=2",
    );
  });

  test("leaves a form's own escaped '+' the '+' it escaped: a personnummer, a sum", () => {
    expect(PlusAsSpaceText.readNested("q=red+shoes&pnr=19991231%2B1234")).toBe(
      null,
    );
    expect(PlusAsSpaceText.readNested("q=1%2B1+equals+2")).toBe(null);
    // The form's reading itself, as ever: the personnummer keeps its "+".
    expect(
      PlusAsSpaceText.read("q=red+shoes&pnr=19991231%2B1234")?.readable,
    ).toBe("q=red shoes&pnr=19991231+1234");
  });

  test("keeps a number's sign inside the inner query string: nothing of a value before it", () => {
    expect(
      PlusAsSpaceText.readNested(
        "q=red+shoes&next=%2Fcall%3Fphone%3D%2B44%2B20%2B7946%2B0958",
      )?.readable,
    ).toBe("q=red shoes&next=/call?phone=+44 20 7946 0958");
  });

  test("ends the inner query string where the form's value ends: at '&', a written '+', an escaped space", () => {
    // After the form's "&", an escaped "+" is the form's own again.
    expect(
      PlusAsSpaceText.readNested("q=red+shoes&next=%2Fpay%3Fa%3D1&code=4%2B4"),
    ).toBe(null);
    // After a space in the form's value - its "+" or an escaped one - too.
    expect(PlusAsSpaceText.readNested("q=see+%2Fpay%3Fa%3D1+then+4%2B4")).toBe(
      null,
    );
    expect(
      PlusAsSpaceText.readNested("q=red+shoes&m=%2Fpay%3Fa%3D1%20then%204%2B4"),
    ).toBe(null);
  });

  test("is no reading of a text no form wrote, or one with no escape", () => {
    // No form wrote it: step 3 of the query string's reading reads such a "+" already.
    expect(
      PlusAsSpaceText.readNested(
        "return=%2Fcheckout%3Fcard%3D4539%2B1488%2B0343%2B6467",
      ),
    ).toBe(null);
    expect(PlusAsSpaceText.readNested("q=red+shoes&card=4539")).toBe(null);
    expect(PlusAsSpaceText.readNested("")).toBe(null);
  });

  test("places the card on the escapes it is written with, whole", () => {
    const read: PlusAsSpaceText = PlusAsSpaceText.readNested(FORM_WITH_CARD)!;
    const start: number = read.readable.indexOf("4539");
    const end: number = read.readable.length;

    expect(
      FORM_WITH_CARD.slice(read.toWritten(start), read.toWritten(end)),
    ).toBe(NESTED_CARD);
    expect(read.toWritten(0)).toBe(0);
    expect(read.isFormWritten).toBe(true);
  });

  test("is one of the readings a detector of a value in groups reads, and no other detector's", () => {
    const readings: TextReadings = new TextReadings(FORM_WITH_CARD);
    const texts: Array<string> = readings
      .readingsFor({ readsPercentEncoded: true, readsPlusAsSpace: true })
      .map((reading: TextReading): string => {
        return reading.text;
      });

    expect(texts).toEqual([
      FORM_WITH_CARD,
      "q=red+shoes&return=/checkout?card=4539+1488+0343+6467",
      "q=red shoes&return=/checkout?card=4539+1488+0343+6467",
      "q=red shoes&return=/checkout?card=4539 1488 0343 6467",
    ]);
    expect(
      readings
        .readingsFor({ readsPercentEncoded: true })
        .map((reading: TextReading): string => {
          return reading.text;
        }),
    ).toEqual([
      FORM_WITH_CARD,
      "q=red+shoes&return=/checkout?card=4539+1488+0343+6467",
    ]);
  });
});

function findsOf(dataTypeId: string, text: string): Array<string> {
  return findSensitiveValues(text)
    .filter((match: TextMatch): boolean => {
      return match.dataTypeId === dataTypeId && !match.isTestValue;
    })
    .map((match: TextMatch): string => {
      return text.slice(match.start, match.end);
    });
}

describe("Data Security finds a card and an IBAN in a URL inside a form's query string (#11341)", () => {
  test("each found whole, on the escapes it is written with", () => {
    expect(findsOf("credit-card-number", FORM_WITH_CARD)).toEqual([
      NESTED_CARD,
    ]);
    expect(findsOf("iban", FORM_WITH_IBAN)).toEqual([NESTED_IBAN]);
  });

  test("and no new value where a form's own '+' is escaped: a card's digits joined so in the form's own value are none", () => {
    expect(
      findsOf(
        "credit-card-number",
        "q=red+shoes&code=4539%2B1488%2B0343%2B6467",
      ),
    ).toEqual([]);
    // One digit off its Luhn check, inside the URL: no card either.
    expect(
      findsOf(
        "credit-card-number",
        "q=red+shoes&return=%2Fcheckout%3Fcard%3D4539%2B1488%2B0343%2B6468",
      ),
    ).toEqual([]);
  });
});

function compiled(data: {
  patternType: string;
  customRegex?: string | undefined;
  scrubAction: string;
  fieldsToScrub?: string | undefined;
}): CompiledScrubRule {
  const rule: CompiledScrubRule | null = compileScrubRule({
    _id: "0192f1a0-0000-7000-8000-000000113411",
    projectId: new ObjectID(PROJECT_ID),
    patternType: data.patternType,
    customRegex: data.customRegex,
    scrubAction: data.scrubAction,
    fieldsToScrub: data.fieldsToScrub || LogScrubField.Both,
  });

  expect(rule).not.toBeNull();

  return rule!;
}

const ACTIONS: ReadonlyArray<string> = [
  LogScrubAction.Redact,
  LogScrubAction.Mask,
  LogScrubAction.Hash,
];

describe("every rule built on the detectors hides it, in every engine, as the card written plainly (#11341)", () => {
  test.each(ACTIONS)(
    "a Credit Card rule, in a log's body and attribute and a span's attribute, %s",
    (action: string) => {
      const hidden: string = ScrubAction.apply({
        match: CARD,
        action,
        patternType: LogScrubPatternType.CreditCard,
        projectId: PROJECT_ID,
      });
      const expected: string = `q=red+shoes&return=%2Fcheckout%3Fcard%3D${hidden}`;
      const log: JSONObject = LogScrubEngine.scrubLog(
        { body: FORM_WITH_CARD, attributes: { "http.url": FORM_WITH_CARD } },
        [
          compiled({
            patternType: LogScrubPatternType.CreditCard,
            scrubAction: action,
          }),
        ],
        null,
        { countValues: false },
      );
      const span: JSONObject = TraceScrubEngine.scrubSpan(
        {
          name: "GET",
          attributes: { "http.url": FORM_WITH_CARD },
          events: [],
          links: [],
        },
        [
          compiled({
            patternType: LogScrubPatternType.CreditCard,
            scrubAction: action,
            fieldsToScrub: TraceScrubField.All,
          }),
        ],
        null,
        { countValues: false },
      );

      expect(log["body"]).toBe(expected);
      expect((log["attributes"] as JSONObject)["http.url"]).toBe(expected);
      expect((span["attributes"] as JSONObject)["http.url"]).toBe(expected);
    },
  );

  test.each(ACTIONS)(
    "Scrub It's Custom Regex rule for an IBAN, %s",
    (action: string) => {
      const rule: CompiledScrubRule = compiled({
        patternType: LogScrubPatternType.Custom,
        customRegex: buildScrubPatternForDataType("iban")!,
        scrubAction: action,
      });
      const left: string = LogScrubEngine.scrubLog(
        { body: FORM_WITH_IBAN, attributes: {} },
        [rule],
        null,
        { countValues: false },
      )["body"] as string;
      const plain: string = LogScrubEngine.scrubLog(
        {
          body: "q=red shoes&return=/verify?iban=DE44 5001 0517 5407 3249 31&step=2",
          attributes: {},
        },
        [rule],
        null,
        { countValues: false },
      )["body"] as string;

      expect(left).not.toContain("5407");
      expect(findsOf("iban", left)).toEqual([]);
      // Its mask and its token are the IBAN's own, read as the inner query string reads it.
      expect(
        left.slice(
          left.indexOf("iban%3D") + "iban%3D".length,
          left.lastIndexOf("&"),
        ),
      ).toBe(
        plain.slice(
          plain.indexOf("iban=") + "iban=".length,
          plain.lastIndexOf("&"),
        ),
      );
    },
  );

  test("a form's own value keeps its escaped '+', as it always did", () => {
    const text: string = "q=red+shoes&code=4539%2B1488%2B0343%2B6467";

    expect(
      LogScrubEngine.scrubLog(
        { body: text, attributes: {} },
        [
          compiled({
            patternType: LogScrubPatternType.CreditCard,
            scrubAction: LogScrubAction.Redact,
          }),
        ],
        null,
        { countValues: false },
      )["body"],
    ).toBe(text);
  });
});

describe("OneUptime AI's tool results hide it too (#11341)", () => {
  test("the card in a form's URL is redacted", () => {
    const result: SerializedResult = ToolResultSerializer.serializeText(
      FORM_WITH_CARD,
      1,
    );

    expect(result.text).toContain("[redacted-card]");
    expect(result.text).not.toContain("0343");
  });
});

describe("in time in line with the text's length: 400,000 characters (#11341)", () => {
  const LENGTH: number = 400_000;
  const LIMIT_IN_MS: number = 2000;

  function repeat(unit: string): string {
    return unit.repeat(Math.ceil(LENGTH / unit.length)).slice(0, LENGTH);
  }

  const TEXTS: ReadonlyArray<[string, string]> = [
    ["inner query strings back to back", repeat("q=a+b&r=%3Fc%3D4%2B4&")],
    [
      "escaped '+'s inside one inner query string without end",
      `q=a+b&r=%3Fc%3D${repeat("4%2B")}`,
    ],
    ["escaped equals signs and '+'s in turn", repeat("+%3D%2B")],
    ["cards in a form's URLs back to back", repeat(`${FORM_WITH_CARD}&`)],
  ];

  test.each(TEXTS)("the reading, %s", (_label: string, text: string) => {
    const timed: FastestRun<number> = fastestRun({
      run: (): number => {
        const read: PlusAsSpaceText | null = PlusAsSpaceText.readNested(text);

        return read ? read.toWritten(read.readable.length) : text.length;
      },
      limitInMs: LIMIT_IN_MS,
    });

    expect(timed.inMs).toBeLessThan(LIMIT_IN_MS);
    expect(timed.result).toBe(text.length);
  });

  test.each(TEXTS)(
    "the scanner with every built-in detector, and the Credit Card rule, %s",
    (_label: string, text: string) => {
      const scanned: FastestRun<number> = fastestRun({
        run: (): number => {
          return findSensitiveValues(text).length;
        },
        limitInMs: LIMIT_IN_MS,
      });
      const rule: CompiledScrubRule = compiled({
        patternType: LogScrubPatternType.CreditCard,
        scrubAction: LogScrubAction.Redact,
      });
      const scrubbed: FastestRun<string> = fastestRun({
        run: (): string => {
          return rule.regex.replace(text, (): string => {
            return "[REDACTED]";
          });
        },
        limitInMs: LIMIT_IN_MS,
      });

      expect(scanned.inMs).toBeLessThan(LIMIT_IN_MS);
      expect(scrubbed.inMs).toBeLessThan(LIMIT_IN_MS);
    },
  );
});
