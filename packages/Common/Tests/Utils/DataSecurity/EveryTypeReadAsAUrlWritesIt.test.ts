import { describe, expect, test } from "@jest/globals";
import ToolResultSerializer, {
  SerializedResult,
} from "../../../Server/Utils/AI/Toolbox/Serializer";
import {
  buildScrubPatternForDataType,
  CoveringScrubRule,
  isFindingScrubbed,
} from "../../../Server/Utils/DataSecurity/Telemetry/TelemetryScrubCoverage";
import {
  planScrubRuleCandidates,
  ScrubRuleCandidate,
} from "../../../Server/Utils/DataSecurity/Telemetry/TelemetryScrubPlanner";
import ScrubAction from "../../../Server/Utils/Telemetry/ScrubAction";
import {
  compileScrubRule,
  CompiledScrubRule,
} from "../../../Server/Utils/Telemetry/ScrubEngine/CompiledScrubRule";
import LogScrubEngine from "../../../Server/Utils/Telemetry/ScrubEngine/LogScrubEngine";
import TraceScrubEngine from "../../../Server/Utils/Telemetry/ScrubEngine/TraceScrubEngine";
import { DataStoreKind } from "../../../Types/DataSecurity/DataStoreKind";
import {
  getScrubTarget,
  ScrubTarget,
} from "../../../Types/DataSecurity/TelemetryScrubTarget";
import { JSONObject } from "../../../Types/JSON";
import LogScrubAction from "../../../Types/Log/LogScrubAction";
import LogScrubField from "../../../Types/Log/LogScrubField";
import LogScrubPatternType from "../../../Types/Log/LogScrubPatternType";
import ObjectID from "../../../Types/ObjectID";
import TraceScrubField from "../../../Types/Trace/TraceScrubField";
import { isValidVin } from "../../../Utils/DataSecurity/Detectors/ContactDetectors";
import BUILT_IN_DETECTORS from "../../../Utils/DataSecurity/Detectors/Index";
import {
  findSensitiveValues,
  TextMatch,
} from "../../../Utils/DataSecurity/TextScanner";
import { compileBuiltInScrubPattern } from "../../../Utils/Telemetry/ScrubBuiltInPatterns";
import ScrubIpAddress from "../../../Utils/Telemetry/ScrubIpAddress";
import { FastestRun, fastestRun } from "../../Helpers/FastestRun";

/*
 * ---------------------------------------------------------------------------
 * EVERY TYPE FOUND BY ITS VALUE READS A VALUE AS A URL WRITES IT (#11340).
 *
 * Since #11199 the detectors of a number, of a bank's or a card's code, of
 * a postcode, a street address and a date of birth read a value with its
 * percent-escapes read and its "+"s as a query string's spaces. The other
 * types read a value as written, or with its escapes alone, so in a URL
 * they slipped past: a MAC address its colons escaped, a coordinate pair
 * its comma, an advertising ID, a VIN or a wallet's address after an
 * escaped "=" - each look-behind refuses the "D" of %3D as written - a
 * document's marking or a medical record number after its words written
 * "+", a Bearer token in a form's body. Now every built-in detector reads
 * every reading, and the rules built on them hide what they find there: a
 * Coordinates rule, an IP Address rule, an Email Address rule, Scrub It's
 * Custom Regex rules - in a log's body and attributes and a span's - and
 * OneUptime AI's tool results.
 *
 * Two kinds keep what they read before: an email address's and a secret's
 * "+" is its own (jane+news@..., a base64 key's), so a text a form wrote
 * is read with its escapes alone too; and an IP address glued to an
 * escape's digits is taken as written, 99%2001::1.
 * ---------------------------------------------------------------------------
 */

const PROJECT_ID: string = "0192f1a0-0000-7000-8000-000000113400";

const LENGTH: number = 400_000;
const LIMIT_IN_MS: number = 2000;

// A VIN of a made-up body, its check digit the one its letters and digits make.
function vinWithCheckDigit(body: string): string {
  for (const check of "0123456789X") {
    const vin: string = `${body.slice(0, 8)}${check}${body.slice(9)}`;

    if (isValidVin(vin)) {
      return vin;
    }
  }

  throw new Error(`No check digit makes ${body} a VIN.`);
}

// Values made up here: a device's MAC, a pair of coordinates, a UUID, a VIN, a wallet's address.
const MAC: string = "3c:22:fb:9a:41:7e";
const LATITUDE: string = "37.77493";
const LONGITUDE: string = "-122.41942";
const UUID: string = "7b1e94d2-3c6a-4f85-b0d9-2e47a8c15f63";
const VIN: string = vinWithCheckDigit("5YJ3E1EA_JF123456");
const ETHEREUM: string = "0x7a3f91c0d24e58b6a1c09f3e6d72b4a8e5c1d903";
const PUBLIC_IPV4: string = "23.45.67.89";
const FULLWIDTH_IPV4: string = "２３．４５．６７．８９";
const BEARER: string = "Zx81qWv7RtY3uPa9KsD2fGh6JkL4mNb0Cv5Xz1Qw";

interface Case {
  label: string;
  dataTypeId: string;
  text: string;
  // The value as the text writes it: what is found, and what a rule hides.
  value: string;
}

const CASES: ReadonlyArray<Case> = [
  {
    label: "a MAC address, its colons escaped",
    dataTypeId: "mac-address",
    text: `GET /devices/register?mac=${encodeURIComponent(MAC)}&step=2 HTTP/1.1`,
    value: encodeURIComponent(MAC),
  },
  {
    label: "a MAC address after an escaped equals sign",
    dataTypeId: "mac-address",
    text: `GET /login?next=%2Fdevice%3Fmac%3D${MAC}&step=2 HTTP/1.1`,
    value: MAC,
  },
  {
    label: "a coordinate pair, its comma escaped",
    dataTypeId: "geolocation",
    text: `GET /stores/near?ll=${LATITUDE}%2C${LONGITUDE}&radius=5 HTTP/1.1`,
    value: `${LATITUDE}%2C${LONGITUDE}`,
  },
  {
    label: "a coordinate pair as a form writes it",
    dataTypeId: "geolocation",
    text: `GET /stores/near?ll=${LATITUDE}%2C+${LONGITUDE}&radius=5 HTTP/1.1`,
    value: `${LATITUDE}%2C+${LONGITUDE}`,
  },
  {
    label: "an advertising ID after an escaped equals sign",
    dataTypeId: "advertising-id",
    text: `GET /attribution?next=%2Fapp%3Fidfa%3D${UUID}&step=2 HTTP/1.1`,
    value: UUID,
  },
  {
    label: "a VIN after an escaped equals sign",
    dataTypeId: "vehicle-identification-number",
    text: `GET /login?next=%2Fgarage%3Fvin%3D${VIN}&step=2 HTTP/1.1`,
    value: VIN,
  },
  {
    label: "an Ethereum address after an escaped equals sign",
    dataTypeId: "ethereum-address",
    text: `GET /login?next=%2Fwallet%2Fsend%3Fto%3D${ETHEREUM}&step=2 HTTP/1.1`,
    value: ETHEREUM,
  },
  {
    label: "a document's marking as a form writes its words",
    dataTypeId: "confidential-document",
    text: "GET /docs/upload?label=Strictly+Confidential&step=2 HTTP/1.1",
    value: "Strictly+Confidential",
  },
  {
    label: "a medical record number after its words as a form writes them",
    dataTypeId: "medical-record-number",
    text: "GET /chart?medical+record+number=48213377&step=2 HTTP/1.1",
    value: "48213377",
  },
  {
    label: "a Bearer token in a form's body",
    dataTypeId: "authorization-header",
    text: `POST /proxy body=authorization%3A+Bearer+${BEARER}&forward=1`,
    value: BEARER,
  },
  {
    label: "an email address escaped but for its plus, in a form's text",
    dataTypeId: "email-address",
    text: "GET /search?q=red+shoes&email=jane+news%40acmecorp.io&step=2 HTTP/1.1",
    value: "jane+news%40acmecorp.io",
  },
  {
    label: "an IPv4 address typed wholly in fullwidth",
    dataTypeId: "ip-address",
    text: `接続元 ${FULLWIDTH_IPV4} からのログイン`,
    value: FULLWIDTH_IPV4,
  },
];

// What is none: each type's near miss, written as a URL writes it.
const NEAR_MISSES: ReadonlyArray<[string, string, string]> = [
  [
    "five groups of a MAC address",
    "mac-address",
    "GET /devices/register?mac=3c%3A22%3Afb%3A9a%3A41&step=2 HTTP/1.1",
  ],
  [
    "a time of day, its colons escaped",
    "mac-address",
    "GET /schedule?at=12%3A30%3A45&step=2 HTTP/1.1",
  ],
  [
    "a longitude of three decimals",
    "geolocation",
    "GET /stores/near?ll=37.77493%2C-122.419&radius=5 HTTP/1.1",
  ],
  [
    "a UUID no word names as an advertising ID",
    "advertising-id",
    `GET /attribution?next=%2Fapp%3Ftrace%3D${UUID}&step=2 HTTP/1.1`,
  ],
  [
    "a VIN one character short",
    "vehicle-identification-number",
    `GET /login?next=%2Fgarage%3Fvin%3D${VIN.slice(0, 16)}&step=2 HTTP/1.1`,
  ],
  [
    "an Ethereum address one hex digit short",
    "ethereum-address",
    `GET /login?next=%2Fwallet%2Fsend%3Fto%3D${ETHEREUM.slice(0, 41)}&step=2 HTTP/1.1`,
  ],
  [
    "a policy that keeps data confidential",
    "confidential-document",
    "GET /legal?doc=we+keep+your+data+confidential&step=2 HTTP/1.1",
  ],
  [
    "a room's number",
    "medical-record-number",
    "GET /booking?room+number=48213377&step=2 HTTP/1.1",
  ],
  [
    "a Bearer token too short to be one",
    "authorization-header",
    "POST /proxy body=authorization%3A+Bearer+short&forward=1",
  ],
  [
    "an IPv4 address with an octet past 255, in fullwidth",
    "ip-address",
    "接続元 ２５６．１．１．１ からのログイン",
  ],
];

// Data Security's finds of a type in a text, with every built-in detector: no test value.
function findsOf(dataTypeId: string, text: string): Array<string> {
  return findSensitiveValues(text)
    .filter((match: TextMatch): boolean => {
      return match.dataTypeId === dataTypeId && !match.isTestValue;
    })
    .map((match: TextMatch): string => {
      return text.slice(match.start, match.end);
    });
}

describe("every built-in detector reads a value however a URL writes it (#11340)", () => {
  test("each reads every reading: escapes, a query string's +, every script's digits, fullwidth forms and letters", () => {
    for (const detector of BUILT_IN_DETECTORS) {
      expect([
        detector.dataTypeId,
        detector.readsPercentEncoded,
        detector.readsPlusAsSpace,
        detector.readsDigitsOfEveryScript,
        detector.readsFullwidthForms,
        detector.readsFullwidthLetters,
      ]).toEqual([detector.dataTypeId, true, true, true, true, true]);
    }
  });

  test("only an email address's and a secret's '+' is its own, and only an IP address takes what is glued to an escape", () => {
    const ownPlus: Set<string> = new Set<string>();
    const glued: Set<string> = new Set<string>();

    for (const detector of BUILT_IN_DETECTORS) {
      if (detector.readsPlusAsItsOwn) {
        ownPlus.add(detector.dataTypeId);
      }

      if (detector.takesWhatIsGluedToAnEscape) {
        glued.add(detector.dataTypeId);
      }
    }

    expect(ownPlus.has("email-address")).toBe(true);
    expect(ownPlus.has("aws-secret-access-key")).toBe(true);
    expect(ownPlus.has("generic-secret")).toBe(true);
    expect(ownPlus.has("credit-card-number")).toBe(false);
    expect(ownPlus.has("phone-number")).toBe(false);
    expect([...glued]).toEqual(["ip-address"]);
  });
});

describe("Data Security finds each value written so, and refuses each near miss (#11340)", () => {
  test.each(
    CASES.map((written: Case): [string, Case] => {
      return [written.label, written];
    }),
  )("%s", (_label: string, written: Case) => {
    expect(findsOf(written.dataTypeId, written.text)).toEqual([written.value]);
  });

  test.each(NEAR_MISSES)(
    "%s",
    (_label: string, dataTypeId: string, text: string) => {
      expect(findsOf(dataTypeId, text)).toEqual([]);
    },
  );
});

function compiled(data: {
  patternType: string;
  customRegex?: string | undefined;
  scrubAction?: string | undefined;
  fieldsToScrub?: string | undefined;
}): CompiledScrubRule {
  const rule: CompiledScrubRule | null = compileScrubRule({
    _id: "0192f1a0-0000-7000-8000-000000113401",
    projectId: new ObjectID(PROJECT_ID),
    scrubAction: data.scrubAction || LogScrubAction.Redact,
    fieldsToScrub: data.fieldsToScrub || LogScrubField.Both,
    patternType: data.patternType,
    customRegex: data.customRegex,
  });

  expect(rule).not.toBeNull();

  return rule!;
}

// Scrub It's rule for a finding of a type in a log's body: the planner's first candidate.
function scrubItRuleFor(dataTypeId: string): ScrubRuleCandidate {
  const target: ScrubTarget = getScrubTarget(
    DataStoreKind.TelemetryLogs,
    "body",
  )!;
  const candidate: ScrubRuleCandidate | undefined = planScrubRuleCandidates({
    finding: {
      dataTypeId,
      location: "body",
      target: target as ScrubTarget & { signal: "log" | "trace" },
    },
  })[0];

  expect(candidate).toBeDefined();

  return candidate!;
}

function coveringOf(candidate: ScrubRuleCandidate): CoveringScrubRule {
  return {
    id: "scrub-it",
    name: "Scrub It",
    signal: candidate.signal,
    patternType: candidate.patternType,
    customRegex: candidate.customRegex,
    fieldsToScrub: candidate.fieldsToScrub,
  };
}

/*
 * The types Scrub It makes a rule of their shapes for in a log's body: not
 * a document's marking (hiding the word would not hide the document), nor
 * a type found only beside its words - an advertising ID, a medical record
 * number - which gets its rule in the attribute it is found under.
 */
const RULED_CASES: ReadonlyArray<Case> = CASES.filter(
  (written: Case): boolean => {
    return ![
      "confidential-document",
      "advertising-id",
      "medical-record-number",
    ].includes(written.dataTypeId);
  },
);

describe("the rule Scrub It makes for each hides it, and coverage counts it (#11340)", () => {
  test.each(
    RULED_CASES.map((written: Case): [string, Case] => {
      return [written.label, written];
    }),
  )(
    "%s: in a log's body and attribute, and a span's attribute",
    (_label: string, written: Case) => {
      const candidate: ScrubRuleCandidate = scrubItRuleFor(written.dataTypeId);

      expect(
        isFindingScrubbed(
          { rules: [coveringOf(candidate)] },
          {
            kind: DataStoreKind.TelemetryLogs,
            dataTypeId: written.dataTypeId,
            location: "body",
            isFoundByContext: false,
            isFoundByModel: false,
          },
        ),
      ).toBe(true);

      const rule: CompiledScrubRule = compiled({
        patternType: candidate.patternType,
        customRegex: candidate.customRegex,
        scrubAction: LogScrubAction.Redact,
      });
      const log: JSONObject = LogScrubEngine.scrubLog(
        { body: written.text, attributes: { "http.url": written.text } },
        [rule],
        null,
        { countValues: false },
      );
      const span: JSONObject = TraceScrubEngine.scrubSpan(
        {
          name: "GET",
          attributes: { "http.url": written.text },
          events: [],
          links: [],
        },
        [
          compiled({
            patternType: candidate.patternType,
            customRegex: candidate.customRegex,
            fieldsToScrub: TraceScrubField.All,
          }),
        ],
        null,
        { countValues: false },
      );

      // What the scrubbed texts hold: none of the value.
      for (const left of [
        log["body"] as string,
        (log["attributes"] as JSONObject)["http.url"] as string,
        (span["attributes"] as JSONObject)["http.url"] as string,
      ]) {
        expect([written.label, left.includes(written.value)]).toEqual([
          written.label,
          false,
        ]);
        expect(findsOf(written.dataTypeId, left)).toEqual([]);
      }
    },
  );
});

describe("the rules built on the detectors hide what they find there (#11340)", () => {
  test("a Coordinates rule hides a pair its comma escaped, as a form writes it too", () => {
    const rule: CompiledScrubRule = compiled({
      patternType: LogScrubPatternType.Coordinates,
    });

    for (const text of [
      `ll=${LATITUDE}%2C${LONGITUDE}&radius=5`,
      `ll=${LATITUDE}%2C+${LONGITUDE}&radius=5`,
    ]) {
      expect(
        LogScrubEngine.scrubLog({ body: text, attributes: {} }, [rule], null, {
          countValues: false,
        })["body"],
      ).toBe("ll=[REDACTED]&radius=5");
    }
  });

  test.each([LogScrubAction.Redact, LogScrubAction.Mask, LogScrubAction.Hash])(
    "an IP Address rule hides an address typed in fullwidth as it does the address itself, %s",
    (action: string) => {
      const rule: CompiledScrubRule = compiled({
        patternType: LogScrubPatternType.IPAddress,
        scrubAction: action,
      });
      const scrub: (text: string) => string = (text: string): string => {
        return LogScrubEngine.scrubLog(
          { body: text, attributes: {} },
          [rule],
          null,
          { countValues: false },
        )["body"] as string;
      };
      const asWritten: string = scrub(`from ${PUBLIC_IPV4} ok`);

      // Its mask and its token are the plain address's: one spelling (ScrubIpAddress.canonicalize).
      expect(scrub(`from ${FULLWIDTH_IPV4} ok`)).toBe(asWritten);
      expect(asWritten).not.toContain(PUBLIC_IPV4);
    },
  );

  test("an IP address in fullwidth is canonicalized as the address it is", () => {
    expect(ScrubIpAddress.canonicalize(FULLWIDTH_IPV4)).toBe(PUBLIC_IPV4);
    expect(ScrubIpAddress.canonicalize("２００１：ｄｂ８：：１")).toBe(
      "2001:db8::1",
    );
    expect(ScrubIpAddress.canonicalize("not an address")).toBe(
      "not an address",
    );
  });

  test("an Email Address rule hides an address escaped but for its plus, in a form's text, whole", () => {
    const rule: CompiledScrubRule = compiled({
      patternType: LogScrubPatternType.Email,
    });

    expect(
      LogScrubEngine.scrubLog(
        {
          body: "q=red+shoes&email=jane+news%40acmecorp.io&step=2",
          attributes: {},
        },
        [rule],
        null,
        { countValues: false },
      )["body"],
    ).toBe("q=red+shoes&email=[REDACTED]&step=2");
  });

  test.each([LogScrubAction.Redact, LogScrubAction.Mask, LogScrubAction.Hash])(
    "Scrub It's Custom Regex rule for a MAC address hides one its colons escaped as it does the plain address, %s",
    (action: string) => {
      const rule: CompiledScrubRule = compiled({
        patternType: LogScrubPatternType.Custom,
        customRegex: buildScrubPatternForDataType("mac-address")!,
        scrubAction: action,
      });
      const scrub: (text: string) => string = (text: string): string => {
        return LogScrubEngine.scrubLog(
          { body: text, attributes: {} },
          [rule],
          null,
          { countValues: false },
        )["body"] as string;
      };
      const plain: string = scrub(`mac=${MAC}&step=2`);

      // Its mask and its token are the address's own, its escapes read (ScrubAction).
      expect(scrub(`mac=${encodeURIComponent(MAC)}&step=2`)).toBe(plain);
      expect(plain).toBe(
        `mac=${ScrubAction.apply({
          match: MAC,
          action,
          patternType: LogScrubPatternType.Custom,
          projectId: PROJECT_ID,
        })}&step=2`,
      );
    },
  );
});

describe("OneUptime AI's tool results hide them too (#11340)", () => {
  test("an IPv4 address typed in fullwidth, and an email address escaped but for its plus", () => {
    const result: SerializedResult = ToolResultSerializer.serializeText(
      `接続元 ${FULLWIDTH_IPV4} からのログイン q=red+shoes&email=jane+news%40acmecorp.io`,
      1,
    );

    expect(result.text).toContain("[redacted-ip]");
    expect(result.text).not.toContain(FULLWIDTH_IPV4);
    expect(result.text).not.toContain("news%40acmecorp.io");
  });
});

describe("what reads as it did (#11340)", () => {
  test("an IP address glued to an escape is taken as written, by the scanner and its rule", () => {
    const text: string = "load 99%2001::1";

    expect(findsOf("ip-address", text)).toEqual(["2001::1"]);
    expect(
      compileBuiltInScrubPattern(LogScrubPatternType.IPAddress)!.replace(
        text,
        (): string => {
          return "[REDACTED]";
        },
      ),
    ).toBe("load 99%[REDACTED]");
  });

  test("a form's + before digits is no calling code: (718) 487-63058 stays no international number", () => {
    expect(findsOf("phone-number", "phone=%28718%29+487-63058")).toEqual([]);
  });

  test("a near miss of a code in fullwidth stays one: its full stop read as the full stop it is", () => {
    expect(findsOf("diagnosis-code", "icd=T１３．D８V５８ status=ok")).toEqual(
      [],
    );
    expect(findsOf("diagnosis-code", "icd=T１３．D８ status=ok")).toEqual([
      "T１３．D８",
    ]);
  });

  test("a value in fullwidth digits with no fullwidth form beside them is still read by its digits", () => {
    expect(
      findsOf("credit-card-number", "カード４５３９１４８８０３４３６４６７"),
    ).toEqual(["４５３９１４８８０３４３６４６７"]);
  });
});

function repeat(unit: string, length: number): string {
  return unit.repeat(Math.ceil(length / unit.length)).slice(0, length);
}

describe("in time in line with a text's length: 400,000 characters (#11340)", () => {
  const TEXTS: ReadonlyArray<[string, string]> = [
    ["escaped colons and commas without end", repeat("3c%3A22%2C", LENGTH)],
    ["a query string's pluses between words", repeat("ad+id%3D3f25+", LENGTH)],
    ["escaped equals signs before hex", repeat("to%3D0x5290%3D", LENGTH)],
    [
      "fullwidth digits and full stops without end",
      repeat("２３．４５．", LENGTH),
    ],
    [
      "URLs of every value back to back",
      repeat(
        `mac=${encodeURIComponent(MAC)}&ll=${LATITUDE}%2C+${LONGITUDE}&next=%2Fgarage%3Fvin%3D${VIN}&label=Strictly+Confidential `,
        LENGTH,
      ),
    ],
  ];

  test.each(TEXTS)(
    "the scanner, with every built-in detector: %s",
    (_label: string, text: string) => {
      const timed: FastestRun<number> = fastestRun({
        run: (): number => {
          return findSensitiveValues(text).length;
        },
        limitInMs: LIMIT_IN_MS,
      });

      expect(timed.inMs).toBeLessThan(LIMIT_IN_MS);
    },
  );

  test.each(TEXTS)(
    "the Coordinates, IP Address and Email Address rules: %s",
    (_label: string, text: string) => {
      for (const patternType of [
        LogScrubPatternType.Coordinates,
        LogScrubPatternType.IPAddress,
        LogScrubPatternType.Email,
      ]) {
        const timed: FastestRun<string> = fastestRun({
          run: (): string => {
            return compileBuiltInScrubPattern(patternType)!.replace(
              text,
              (): string => {
                return "[REDACTED]";
              },
            );
          },
          limitInMs: LIMIT_IN_MS,
        });

        expect([patternType, timed.inMs < LIMIT_IN_MS]).toEqual([
          patternType,
          true,
        ]);
      }
    },
  );
});
