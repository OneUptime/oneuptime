import { describe, expect, test } from "@jest/globals";
import { DATA_TYPE_CATALOG } from "../../../Types/DataSecurity/DataTypeCatalog";
import { compileCustomDataType } from "../../../Utils/DataSecurity/CustomDataTypeDetector";
import { DataTypeDetector } from "../../../Utils/DataSecurity/Detector";
import BUILT_IN_DETECTORS, {
  getBuiltInDetectorsOf,
} from "../../../Utils/DataSecurity/Detectors/Index";
import {
  DIGIT_OF_EVERY_SCRIPT_PREFILTER,
  expandBackReferences,
  FULLWIDTH_FORM_PREFILTER,
  getDataTypePrefilter,
  getDetectorPrefilter,
  MAX_PREFILTER_LENGTH,
  MAX_PREFILTER_RE2_SIZE,
  PERCENT_ESCAPE_PREFILTER,
  RE2_MAX_REPEAT,
  re2ProgramSize,
  toRe2Prefilter,
  withinRe2ProgramSize,
} from "../../../Utils/DataSecurity/DetectorPrefilter";
import { DIGIT_ZEROS } from "../../../Utils/DataSecurity/DigitReadings";
import {
  FULLWIDTH_FORMS,
  holdsFullwidthFormOfANumber,
} from "../../../Utils/DataSecurity/FullwidthForms";
import {
  findSensitiveValues,
  ScanDetector,
} from "../../../Utils/DataSecurity/TextScanner";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import { positivesOf } from "./DetectorPositives";

/*
 * A DATA TYPE'S PATTERNS, FOR THE DATABASE TO NARROW A SEARCH BY (issue
 * #9549).
 *
 * The records a telemetry finding was seen in are looked for in ClickHouse,
 * which runs RE2: the search hands over only records whose value could hold
 * the finding's type, and each is still checked with the detector. So the
 * expression must match at least what the detector's pattern does - a
 * record it misses is a record nobody is shown.
 *
 * Proved here as a property of every built-in detector: texts drawn from
 * the detector's own pattern, kept only where the pattern finds a
 * candidate, are matched by the expression too. The expression is run as
 * JavaScript with the u flag - RE2's \x{...} written as \u{...}, RE2's
 * (?i:...) a modifier group - and is held to the syntax RE2 takes.
 */

const random: SeededRandom = seededRandom(9549);

// What the writer may put in an expression: RE2's syntax, nothing of JavaScript's own.
const RE2_TOKEN: RegExp =
  /\\x\{[0-9A-F]{1,6}\}|\(\?(?:i|-i|s):|\(\?:|[()|*+?^\]\-[]|\{\d+(?:,\d*)?\}|[A-Za-z0-9.]/y;

function isRe2Syntax(expression: string): boolean {
  RE2_TOKEN.lastIndex = 0;

  while (RE2_TOKEN.lastIndex < expression.length) {
    const before: number = RE2_TOKEN.lastIndex;

    if (!RE2_TOKEN.test(expression) || RE2_TOKEN.lastIndex === before) {
      return false;
    }
  }

  return true;
}

// An RE2 expression the writer made, run as JavaScript.
function asJavaScript(expression: string): RegExp {
  return new RegExp(expression.replace(/\\x\{/g, "\\u{"), "u");
}

describe("every built-in detector", () => {
  test("is written for RE2, in RE2's syntax, within the length a search takes", () => {
    const refused: Array<string> = [];

    for (const detector of BUILT_IN_DETECTORS) {
      // Its own expression, for a pattern of Unicode classes (the u flag).
      const expression: string | null = getDetectorPrefilter(detector);

      if (!expression) {
        refused.push(`${detector.dataTypeId}: /${detector.pattern.source}/`);
        continue;
      }

      expect([detector.dataTypeId, isRe2Syntax(expression)]).toEqual([
        detector.dataTypeId,
        true,
      ]);
      expect(expression.length).toBeLessThanOrEqual(MAX_PREFILTER_LENGTH);
      // Not one look-around, back-reference or JavaScript escape is left.
      expect(expression).not.toMatch(/\(\?<?[=!]|\\[1-9]|\\k<|\\[sSdDwWbBu]/);
    }

    expect(refused).toEqual([]);
  });

  test("matches every text the detector's own pattern finds a candidate in", () => {
    let checked: number = 0;

    for (const detector of BUILT_IN_DETECTORS) {
      const expression: RegExp = asJavaScript(getDetectorPrefilter(detector)!);
      const positives: Array<string> = positivesOf(detector, 40, random);

      // Each detector's pattern is drawn from often enough to say something.
      expect([detector.dataTypeId, positives.length > 0]).toEqual([
        detector.dataTypeId,
        true,
      ]);

      for (const text of positives) {
        expect([detector.dataTypeId, text, expression.test(text)]).toEqual([
          detector.dataTypeId,
          text,
          true,
        ]);
        checked++;
      }
    }

    expect(checked).toBeGreaterThan(BUILT_IN_DETECTORS.length * 10);
  });

  test("narrows: a type's expression does not match text with nothing of it", () => {
    const plain: string =
      "GET /health returned 200 in 12ms for the checkout service";

    for (const dataTypeId of [
      "email-address",
      "credit-card-number",
      "ip-address",
      "github-token",
      "aws-access-key-id",
    ]) {
      const expression: string | null = getDataTypePrefilter({ dataTypeId });

      expect([dataTypeId, asJavaScript(expression!).test(plain)]).toEqual([
        dataTypeId,
        false,
      ]);
    }
  });

  test("every data type found by value has an expression", () => {
    const missing: Array<string> = DATA_TYPE_CATALOG.filter(
      (info: { id: string }): boolean => {
        return (
          getBuiltInDetectorsOf(info.id).length > 0 &&
          getDataTypePrefilter({ dataTypeId: info.id }) === null
        );
      },
    ).map((info: { id: string }): string => {
      return info.id;
    });

    expect(missing).toEqual([]);
  });
});

describe("how a pattern is written for RE2", () => {
  test("a negative look-around is left out: it only ever narrows a match", () => {
    expect(toRe2Prefilter("(?<![0-9])[0-9]{4}(?![0-9])", "g")).toBe(
      "(?:[\\x{30}-\\x{39}]){4}",
    );
  });

  test("a look-behind at the start and a look-ahead at the end are read as part of the match", () => {
    const expression: string = toRe2Prefilter("(?<=key=)[a-z]{2}(?=;)", "g")!;

    expect(expression).toBe(
      "(?:key\\x{3D})(?:[\\x{61}-\\x{7A}]){2}(?:\\x{3B})",
    );
    expect(asJavaScript(expression).test("x key=ab; y")).toBe(true);
    expect(asJavaScript(expression).test("x ab; y")).toBe(false);

    // A card code narrows by its words, not by any three digits.
    const code: RegExp = asJavaScript(
      getDataTypePrefilter({ dataTypeId: "card-verification-code" })!,
    );

    expect(code.test('{"cvv": "123"}')).toBe(true);
    expect(code.test("Card Security Code: 4321")).toBe(true);
    expect(code.test("took 123 ms")).toBe(false);
  });

  test("a look-around anywhere else, or a second one at the same edge, is left out", () => {
    // Read in the middle it would overlap what is around it.
    expect(toRe2Prefilter("x(?<=x)y(?=y)z", "g")).toBe("xyz");
    // Two look-behinds end where the match starts: only one is read.
    expect(toRe2Prefilter("(?<=a)(?<=b)c", "g")).toBe("(?:a)c");
    // A whole pattern of look-arounds matches the empty text, and is none.
    expect(toRe2Prefilter("(?<=a)(?=b)", "g")).toBe(null);
  });

  test("^, $, \\b and \\B are left out", () => {
    expect(toRe2Prefilter("^\\bab\\B$", "g")).toBe("ab");
  });

  test("JavaScript's \\s is written out whole: RE2's knows no Unicode space", () => {
    const expression: string = toRe2Prefilter("a\\sb", "g")!;

    expect(expression).toContain("\\x{A0}");
    expect(expression).toContain("\\x{3000}");
    expect(expression).toContain("\\x{FEFF}");
    expect(asJavaScript(expression).test("a b")).toBe(true);
    expect(asJavaScript(expression).test("a　b")).toBe(true);
  });

  test("a back-reference is an optional copy of the group it names", () => {
    expect(expandBackReferences("([ -])[0-9]\\1[0-9]")).toBe(
      "([ -])[0-9](?:[ -])?[0-9]",
    );
    expect(expandBackReferences("(?<sep>[.:])x\\k<sep>y")).toBe(
      "(?<sep>[.:])x(?:[.:])?y",
    );
    // In a class, \1 is no back-reference; a number past the groups is none.
    expect(expandBackReferences("(a)[\\1]\\5")).toBe("(a)[\\1]\\5");

    const card: string = toRe2Prefilter(
      "(?<![0-9])[0-9]{4}([ -])[0-9]{4}\\1[0-9]{4}(?![0-9])",
      "g",
    )!;

    expect(asJavaScript(card).test("4539 1488 0343")).toBe(true);
    // The copy matches any separator the group could, or none.
    expect(asJavaScript(card).test("4539 1488-0343")).toBe(true);
    expect(asJavaScript(card).test("4539 14880343")).toBe(true);
    // The group itself still takes one.
    expect(asJavaScript(card).test("453914880343")).toBe(false);
  });

  test("a repeat past RE2's limit has no upper bound, and its lower bound is RE2's most", () => {
    expect(toRe2Prefilter("a{1,2000}", "g")).toBe("(?:a)+");
    expect(toRe2Prefilter("a{1500,1600}", "g")).toBe(
      `(?:a){${RE2_MAX_REPEAT},}`,
    );
    expect(toRe2Prefilter("a{2,5}?b*?c+", "g")).toBe("(?:a){2,5}(?:b)*(?:c)+");
  });

  /*
   * RE2 refuses nested repeats that count past 1000 between them ("invalid
   * repetition size": it divides 1000 by each on the way in, and refuses at
   * 0), and ClickHouse quotes a pattern RE2 refuses, whole, in its Error
   * line and in system.query_log (#11623). A repeat that would spend the last
   * of the budget is written as the + or * RE2 does not count.
   */
  test("nested repeats past RE2's budget: the one that would spend the last of it is loosened, so RE2 takes it", () => {
    // 500, then 3: 1000 / 500 = 2, 2 / 3 = 0 - refused as written.
    expect(toRe2Prefilter("(\\d{3}){1,500}", "g")).toBe(
      "(?:(?:(?:[\\x{30}-\\x{39}])+)){1,500}",
    );
    // 300, then 3: 1000 / 300 = 3, 3 / 3 = 1 - taken as written.
    expect(toRe2Prefilter("(\\d{3}){1,300}", "g")).toBe(
      "(?:(?:(?:[\\x{30}-\\x{39}]){3})){1,300}",
    );
    // Three deep: 11, 10, 10 counts 1,100 - the innermost spends the last of it.
    expect(toRe2Prefilter("(?:(?:x{10}){10}){11}", "g")).toBe(
      "(?:(?:(?:x)+){10}){11}",
    );
    // An email of up to five addresses: 5, 8, 63 counts 2,520.
    expect(
      toRe2Prefilter(
        "(?:[a-z0-9_.+-]{1,64}@[a-z0-9-]{1,63}(?:\\.[a-z0-9-]{1,63}){1,8}){1,5}",
        "gi",
      ),
    ).toContain("){1,8}){1,5}");
  });

  /*
   * Short texts only: JavaScript backtracks through nested repeats, where
   * RE2 does not - a thousand characters of x against the loosened
   * (?:(?:x+){10}){11} would take minutes here. ClickHouse runs the long
   * ones (DetectorPrefilterClickhouseIntegration).
   */
  test("a loosened repeat still matches all the pattern does: more is fine, never less", () => {
    for (const [source, texts] of [
      ["(\\d{3}){1,500}", ["123", "123456", "account 987654321 closed"]],
      ["(ab){0,600}c{2}", ["cc", "ababcc"]],
    ] as Array<[string, Array<string>]>) {
      const expression: RegExp = asJavaScript(toRe2Prefilter(source, "g")!);

      for (const text of texts) {
        expect({ source, text, matches: expression.test(text) }).toEqual({
          source,
          text,
          matches: true,
        });
      }
    }
  });

  test("a repeat alone, or two side by side, keeps its count: the budget is spent only by nesting", () => {
    expect(toRe2Prefilter("a{1000}b{1000}", "g")).toBe(
      "(?:a){1000}(?:b){1000}",
    );
    expect(toRe2Prefilter("(?:a{2}|b{900}){1}", "g")).toBe(
      "(?:(?:(?:a){2}|(?:b){900})){1}",
    );
  });

  /*
   * RE2 compiles a counted repeat as that many copies of what it repeats,
   * and refuses a program past its memory ("pattern too large - compile
   * failed"), which ClickHouse quotes, whole, in its Error line and in
   * system.query_log (#11623). An expression reckoned past
   * MAX_PREFILTER_RE2_SIZE is written with its counted repeats loosened to
   * the * and + RE2 compiles as one copy. ClickHouse runs the reckoning's
   * limits (DetectorPrefilterClickhouseIntegration).
   */
  test("RE2's program is reckoned from the expression: an ASCII character one, a counted repeat each of its copies", () => {
    expect(re2ProgramSize("abc")).toBe(3);
    expect(re2ProgramSize("(?:a){1000}")).toBe(1000);
    expect(re2ProgramSize("(?:a){2,5}")).toBe(5 + 3);
    expect(re2ProgramSize("(?:a){2,}")).toBe(3 + 1);
    expect(re2ProgramSize("(?:a)*b+c?")).toBe(2 + 2 + 2);
    expect(re2ProgramSize("a|b")).toBe(3);
    expect(re2ProgramSize("[\\x{30}-\\x{39}A-F]")).toBe(2);
    // A range past ASCII, and a negated set's every range and one more, sixteen.
    expect(re2ProgramSize("[\\x{80}-\\x{10FFFF}]")).toBe(16);
    expect(re2ProgramSize("[^\\x{40}\\x{20}]")).toBe(48);
    // Folded: each letter and range twice, a k or an s past ASCII too (the Kelvin sign, the long s).
    expect(re2ProgramSize("(?i:ab)")).toBe(4);
    expect(re2ProgramSize("(?i:k)")).toBe(16);
    expect(re2ProgramSize("(?i:[\\x{61}-\\x{7A}])")).toBe(18);
    expect(re2ProgramSize("(?i:(?-i:[\\x{61}-\\x{7A}]))")).toBe(1);
    // An escape the writer does not write is a wide class; \p{Greek}'s braces are no repeat.
    expect(re2ProgramSize("\\p{Greek}")).toBe(64);
  });

  test("an expression RE2 has no room for loses its counts, and one that has none even so is no expression", () => {
    expect(withinRe2ProgramSize("(?:a){3}x", 4)).toBe("(?:a){3}x");
    expect(withinRe2ProgramSize("(?:a){3}x", 3)).toBe("(?:a)+x");
    expect(withinRe2ProgramSize("(?:a){0,3}x", 3)).toBe("(?:a)*x");
    expect(withinRe2ProgramSize("(?:a){2,}x", 3)).toBe("(?:a)+x");
    // A code point's braces are not a repeat's.
    expect(withinRe2ProgramSize("\\x{25}(?:\\x{30}){2000}", 10)).toBe(
      "\\x{25}(?:\\x{30})+",
    );
    // No counts to drop: as large loosened as written.
    expect(withinRe2ProgramSize("(?s:.)".repeat(5000))).toBeNull();
  });

  test("a pattern RE2 would have no room for is written without its counts; one with room keeps them", () => {
    // 500 copies of up to a thousand letters, then an x: past the room as written with its counts.
    const source: string = `${"[a-z]{0,1000}".repeat(500)}x`;
    const withCounts: string = toRe2Prefilter(
      source,
      "g",
      {},
      Number.POSITIVE_INFINITY,
    )!;
    const expression: string = toRe2Prefilter(source, "g")!;

    expect(re2ProgramSize(withCounts)).toBeGreaterThan(MAX_PREFILTER_RE2_SIZE);
    expect(re2ProgramSize(expression)).toBeLessThanOrEqual(
      MAX_PREFILTER_RE2_SIZE,
    );
    expect(isRe2Syntax(expression)).toBe(true);
    expect(expression).toBe(`${"(?:[\\x{61}-\\x{7A}])*".repeat(500)}x`);

    /*
     * More is fine, never less. Texts with no letter before the x:
     * JavaScript backtracks through the 500 stars over every letter, where
     * RE2 does not (ClickHouse runs the long ones).
     */
    for (const text of ["x", " x", "9: x"]) {
      expect({ text, matches: asJavaScript(expression).test(text) }).toEqual({
        text,
        matches: true,
      });
    }

    // 200 copies of a thousand have room: reckoned at the limit, their counts kept.
    expect(toRe2Prefilter("[a-z]{1000}".repeat(200), "g")).toBe(
      "(?:[\\x{61}-\\x{7A}]){1000}".repeat(200),
    );
    expect(
      re2ProgramSize(toRe2Prefilter("[a-z]{1000}".repeat(200), "g")!),
    ).toBe(MAX_PREFILTER_RE2_SIZE);
  });

  test("a type whose detectors have room each but not together loses its counts together", () => {
    // A thousand of anything but a space and an @, or a #: each reckoned 192,000.
    const detectors: Array<ScanDetector> = [
      "[^@\\s]{1000}",
      "[^#\\s]{1000}",
    ].map((pattern: string): ScanDetector => {
      return compileCustomDataType({ dataTypeId: "custom:own", pattern })!;
    });
    const [notAt, notHash] = ["[^@\\s]", "[^#\\s]"].map(
      (pattern: string): string => {
        return toRe2Prefilter(pattern, "g")!;
      },
    ) as [string, string];

    expect(
      getDataTypePrefilter({
        dataTypeId: "custom:own",
        customDetectors: detectors,
      }),
    ).toBe(`(?:(?:${notAt})+)|(?:(?:${notHash})+)`);
    expect(
      getDataTypePrefilter({
        dataTypeId: "custom:own",
        customDetectors: detectors,
        maxRe2ProgramSize: Number.POSITIVE_INFINITY,
      }),
    ).toBe(`(?:(?:${notAt}){1000})|(?:(?:${notHash}){1000})`);
    expect(re2ProgramSize(`(?:${notAt}){1000}`)).toBeLessThanOrEqual(
      MAX_PREFILTER_RE2_SIZE,
    );
  });

  test("no built-in detector or type loses its counts for want of room", () => {
    for (const detector of BUILT_IN_DETECTORS) {
      if (detector.prefilter) {
        continue;
      }

      expect({
        dataTypeId: detector.dataTypeId,
        expression: getDetectorPrefilter(detector),
      }).toEqual({
        dataTypeId: detector.dataTypeId,
        expression: toRe2Prefilter(
          detector.pattern.source,
          detector.pattern.flags,
          {},
          Number.POSITIVE_INFINITY,
        ),
      });
    }

    for (const dataTypeId of new Set<string>(
      BUILT_IN_DETECTORS.map((detector: DataTypeDetector): string => {
        return detector.dataTypeId;
      }),
    )) {
      expect({
        dataTypeId,
        prefilter: getDataTypePrefilter({ dataTypeId }),
      }).toEqual({
        dataTypeId,
        prefilter: getDataTypePrefilter({
          dataTypeId,
          maxRe2ProgramSize: Number.POSITIVE_INFINITY,
        }),
      });
    }
  });

  test("case-insensitivity is RE2's (?i), for the whole pattern or a part", () => {
    expect(toRe2Prefilter("secret", "gi")).toBe("(?i:secret)");
    expect(toRe2Prefilter("a(?i:b)c", "g")).toBe("a(?i:b)c");
    expect(asJavaScript(toRe2Prefilter("secret", "gi")!).test("SeCrEt")).toBe(
      true,
    );
  });

  test("a character beyond U+FFFF is one code point; a lone surrogate any of them", () => {
    expect(toRe2Prefilter("x😀", "g")).toBe("x\\x{1F600}");
    expect(toRe2Prefilter("x\\ud83d", "g")).toBe("x[\\x{10000}-\\x{10FFFF}]");
    expect(asJavaScript(toRe2Prefilter(".", "g")!).test("\u{1F600}")).toBe(
      true,
    );
  });

  test("a negated class takes everything beyond U+FFFF too", () => {
    const expression: string = toRe2Prefilter("[^a-z]", "g")!;

    expect(expression).toBe("[^\\x{61}-\\x{7A}]");
    expect(asJavaScript(expression).test("\u{1F600}")).toBe(true);
  });

  test("what cannot be written - a u or v flag, a pattern that is none, one that matches the empty text - gives none", () => {
    expect(toRe2Prefilter("a", "gu")).toBe(null);
    expect(toRe2Prefilter("a", "gv")).toBe(null);
    expect(toRe2Prefilter("(", "g")).toBe(null);
    expect(toRe2Prefilter("a?", "g")).toBe(null);
    expect(toRe2Prefilter("(?=abc)", "g")).toBe(null);
    expect(toRe2Prefilter("(?:a|)", "g")).toBe(null);
    expect(toRe2Prefilter("[]x", "g")).toBe(null);
  });

  test("an expression longer than a search takes gives none", () => {
    // Each "-" is written \x{2D}: eight characters an option.
    expect(toRe2Prefilter(`(?:${"a-|".repeat(5000)}c)`, "g")).toBe(null);
    expect(toRe2Prefilter(`(?:${"a-|".repeat(100)}c)`, "g")).not.toBe(null);
  });
});

describe("a data type's expression", () => {
  test("is every one of its detectors', any of them", () => {
    const phone: string = getDataTypePrefilter({
      dataTypeId: "phone-number",
    })!;
    const detectors: ReadonlyArray<DataTypeDetector> =
      getBuiltInDetectorsOf("phone-number");

    expect(detectors.length).toBeGreaterThan(1);

    for (const detector of detectors) {
      expect(phone).toContain(
        toRe2Prefilter(detector.pattern.source, detector.pattern.flags)!,
      );
    }

    expect(asJavaScript(phone).test("Call +44 20 7946 0958 now")).toBe(true);
    expect(asJavaScript(phone).test("Call (212) 555-0147 now")).toBe(true);
  });

  /*
   * #10467: the IP address detectors read a text with its percent-escapes
   * read too, so an address in an encoded URL is found though its colons
   * are written %3A. A search narrowed by the patterns alone would never
   * hand such a record over - not to Show the records it was seen in, not
   * to a scrub rule's proof - so the expression takes a text holding an
   * escape too.
   */
  test("a type whose detectors read percent-encoded text also takes a text holding an escape (#10467)", () => {
    const expression: string = getDataTypePrefilter({
      dataTypeId: "ip-address",
    })!;
    const encoded: Array<string> = [
      "target=http%3A%2F%2F%5B2001%3Adb8%3A%3A1%5D%2F",
      "u=http%3a%2f%2f%5b2606%3a4700%3a%3a1111%5d",
      "u=8%2E8%2E8%2E8",
      "u=%38%2E%38%2E%38%2E%38",
      "u=%32%30%30%31%3A%3A%31",
      "to%3Dhttp%253A%252F%252F%255B2606%253A%253A1%255D",
      "peer=%3A%3Affff%3A8.8.8.8",
    ];

    expect(isRe2Syntax(expression)).toBe(true);
    expect(expression).toContain(PERCENT_ESCAPE_PREFILTER);

    for (const text of encoded) {
      // The detectors find an address in it, and the expression takes it.
      expect([
        text,
        findSensitiveValues(text, {
          detectors: getBuiltInDetectorsOf("ip-address"),
        }).length > 0,
        asJavaScript(expression).test(text),
      ]).toEqual([text, true, true]);
    }

    // Still narrows: no address, no escape.
    expect(
      asJavaScript(expression).test(
        "GET /health returned 200 in 12ms for the checkout service",
      ),
    ).toBe(false);
    // An escape of a byte beyond ASCII is one the reading reads, as UTF-8 (#11032).
    expect(asJavaScript(PERCENT_ESCAPE_PREFILTER).test("caf%C3%A9")).toBe(true);
    expect(asJavaScript(PERCENT_ESCAPE_PREFILTER).test("%EF%BC%94")).toBe(true);
    expect(asJavaScript(PERCENT_ESCAPE_PREFILTER).test("cpu 100% busy")).toBe(
      false,
    );
    expect(asJavaScript(PERCENT_ESCAPE_PREFILTER).test("%zz %g1 x%4")).toBe(
      false,
    );
  });

  test("a text whose only escapes spell a character beyond ASCII is taken: what the reading finds there, the search hands over (#11032)", () => {
    const expression: string = getDataTypePrefilter({
      dataTypeId: "email-address",
    })!;
    const text: string = "/signup?email=jos%C3%A9%40example.com";

    expect(
      findSensitiveValues(text, {
        detectors: getBuiltInDetectorsOf("email-address"),
      }).length,
    ).toBeGreaterThan(0);
    expect(asJavaScript(expression).test(text)).toBe(true);
  });

  /*
   * #10935: the email detectors read percent-encoded text too, so the type
   * takes a text holding an escape, as the IP address type does. #10960:
   * one of them reads an address in any script, which the database cannot
   * read with JavaScript's Unicode classes, so it narrows by its own
   * expression: an "@" beside a character beyond ASCII.
   */
  test("the email address type takes an encoded address and one in any script (#10935, #10960)", () => {
    const expression: string = getDataTypePrefilter({
      dataTypeId: "email-address",
    })!;

    expect(isRe2Syntax(expression)).toBe(true);
    expect(expression).toContain(PERCENT_ESCAPE_PREFILTER);
    expect(expression.length).toBeLessThanOrEqual(MAX_PREFILTER_LENGTH);

    for (const text of [
      "GET /signup?email=jane.doe%40acmecorp.io HTTP/1.1",
      "u=Jane.Doe%2Bnews%40AcmeCorp.io",
      "next=%2Fsignup%3Femail%3Djane%2540acmecorp.io",
      "email 张伟@acmecorp.io",
      "email josé.garcía@acmecorp.io",
      "email user@例え.jp",
      "email почта@пример.рф",
      "email user@пример.xn--p1ai",
      "邮箱jane@acmecorp.io已发送",
    ]) {
      expect([
        text,
        findSensitiveValues(text, {
          detectors: getBuiltInDetectorsOf("email-address"),
        }).length > 0,
        asJavaScript(expression).test(text),
      ]).toEqual([text, true, true]);
    }

    // Still narrows: no address, no escape, no "@" beside another script.
    expect(
      asJavaScript(expression).test(
        "GET /health returned 200 in 12ms for the checkout service",
      ),
    ).toBe(false);
    expect(asJavaScript(expression).test("用户 已登录 @ 12:00")).toBe(false);
  });

  /*
   * #10960: the card detectors read every script's digits by their values,
   * so a card in fullwidth, Arabic-Indic or Persian digits holds no ASCII
   * digit the patterns' expressions read: the type takes a text holding a
   * digit of another script too.
   */
  test("the card number type takes a card in any script's digits (#10960)", () => {
    const expression: string = getDataTypePrefilter({
      dataTypeId: "credit-card-number",
    })!;

    expect(isRe2Syntax(expression)).toBe(true);
    expect(expression).toContain(DIGIT_OF_EVERY_SCRIPT_PREFILTER);
    // And one in a URL, with %20 between its groups (#11199).
    expect(expression).toContain(PERCENT_ESCAPE_PREFILTER);

    for (const text of [
      "カード番号：４１１１ １１１１ １１１１ １１１１",
      "رقم البطاقة ٤١١١١١١١١١١١١١١١",
      "شماره کارت ۴۱۱۱-۱۱۱۱-۱۱۱۱-۱۱۱۱",
      "card ４１１１ 1111 1111 1111",
      "कार्ड ४१११ ११११ ११११ ११११",
    ]) {
      expect([
        text,
        findSensitiveValues(text, {
          detectors: getBuiltInDetectorsOf("credit-card-number"),
        }).length > 0,
        asJavaScript(expression).test(text),
      ]).toEqual([text, true, true]);
    }

    // Every digit of the 36 scripts beyond ASCII, and no ASCII one.
    const digit: RegExp = asJavaScript(DIGIT_OF_EVERY_SCRIPT_PREFILTER);

    expect(digit.test("0123456789")).toBe(false);
    expect(digit.test("x")).toBe(false);

    for (const zero of [0x0660, 0x06f0, 0x0966, 0x0e50, 0xff10]) {
      for (let value: number = 0; value < 10; value++) {
        expect(digit.test(String.fromCharCode(zero + value))).toBe(true);
      }
    }

    expect(
      asJavaScript(expression).test(
        "GET /health returned 200 in 12ms for the checkout service",
      ),
    ).toBe(false);
  });

  /*
   * #11115: a number typed wholly in fullwidth - its plus sign, hyphens,
   * parentheses and ideographic spaces - may hold only ASCII digits, which
   * the patterns' expressions read with ASCII separators: the type of
   * every detector that reads those forms takes a text with one of them
   * beside a digit, exactly the texts the reading reads.
   */
  test("a number's type takes one typed in fullwidth, its signs and separators too (#11115)", () => {
    for (const dataTypeId of [
      "phone-number",
      "us-ssn",
      "credit-card-number",
      "iban",
      "br-cpf",
    ]) {
      const expression: string = getDataTypePrefilter({ dataTypeId })!;

      expect([dataTypeId, isRe2Syntax(expression)]).toEqual([dataTypeId, true]);
      expect(expression).toContain(FULLWIDTH_FORM_PREFILTER);
      expect(expression.length).toBeLessThanOrEqual(MAX_PREFILTER_LENGTH);
    }

    const phone: RegExp = asJavaScript(
      getDataTypePrefilter({ dataTypeId: "phone-number" })!,
    );

    for (const text of [
      "電話：＋81 3－1234－5678",
      "電話：＋８１ ３－１２３４－５６７８",
      "tel：　02012345678",
    ]) {
      expect([
        text,
        findSensitiveValues(text, {
          detectors: getBuiltInDetectorsOf("phone-number"),
        }).length > 0,
        phone.test(text),
      ]).toEqual([text, true, true]);
    }

    // CJK prose holds forms beside no digit: the search still narrows.
    expect(phone.test("（注）設定を確認してください。　以上")).toBe(false);
  });

  test("the fullwidth forms' expression takes a form beside a digit of any script, and nothing else", () => {
    const beside: RegExp = asJavaScript(FULLWIDTH_FORM_PREFILTER);

    expect(isRe2Syntax(FULLWIDTH_FORM_PREFILTER)).toBe(true);

    for (const form of FULLWIDTH_FORMS) {
      for (const zero of DIGIT_ZEROS) {
        const digit: string = String.fromCharCode(zero + 5);
        const character: string = String.fromCharCode(form);

        expect([
          form.toString(16),
          zero.toString(16),
          beside.test(`${character}${digit}`),
          beside.test(`${digit}${character}`),
          beside.test(`${character}x${digit}`),
        ]).toEqual([form.toString(16), zero.toString(16), true, true, false]);
      }
    }

    // What it takes is what the reading reads.
    for (const text of [
      "＋81",
      "3－",
      "（注）",
      "a－b",
      "1 －",
      "東京　大阪",
      "１２　３４",
    ]) {
      expect([text, beside.test(text)]).toEqual([
        text,
        holdsFullwidthFormOfANumber(text),
      ]);
    }
  });

  test("a secret's type takes a text holding an escape: a token after an encoded = (#11031)", () => {
    const expression: string = getDataTypePrefilter({
      dataTypeId: "github-token",
    })!;
    const token: string = ["ghp", "Zx8Kq2Lm9Pw4Rt6Hy3Nc8Vb5Jm1Df7Gs0AeQ"].join(
      "_",
    );
    const text: string = `/login?next=https%3A%2F%2Fapp.example.com%2Fcb%3Ftoken%3D${token}`;

    expect(expression.includes(PERCENT_ESCAPE_PREFILTER)).toBe(true);
    expect(asJavaScript(expression).test(text)).toBe(true);
    expect(
      findSensitiveValues(text, {
        detectors: getBuiltInDetectorsOf("github-token"),
      }).length,
    ).toBe(1);
  });

  /*
   * #11199: a detector of a value written in groups reads a text as a URL's
   * query string reads it, a "+" for a space - card=4111+1111+1111+1111 -
   * so the search must hand such a record over too: its pattern's
   * expression takes a "+" wherever it takes a space. Proved for every
   * such detector, with texts drawn from its own pattern, their spaces
   * written "+", that it finds a candidate in.
   */
  test("a type whose detectors read a query string's '+'s takes a value written with them (#11199)", () => {
    const plusReaders: Array<DataTypeDetector> = BUILT_IN_DETECTORS.filter(
      (detector: DataTypeDetector): boolean => {
        return detector.readsPlusAsSpace === true;
      },
    );
    let checked: number = 0;

    expect(plusReaders.length).toBeGreaterThan(60);

    for (const detector of plusReaders) {
      // A detector that reads "+"s reads escapes too: %20 between its groups.
      expect([detector.dataTypeId, detector.readsPercentEncoded]).toEqual([
        detector.dataTypeId,
        true,
      ]);

      const expression: RegExp = asJavaScript(
        getDataTypePrefilter({ dataTypeId: detector.dataTypeId })!,
      );

      for (const text of positivesOf(detector, 30, random)) {
        const written: string = text.replace(
          /(?<=[A-Za-z0-9)]) (?=[A-Za-z0-9(])/g,
          "+",
        );

        if (written === text) {
          continue;
        }

        const found: boolean =
          findSensitiveValues(written, {
            detectors: [detector],
            hintedDataTypeIds: new Set([detector.dataTypeId]),
          }).length > 0;

        if (found) {
          expect([
            detector.dataTypeId,
            written,
            expression.test(written),
          ]).toEqual([detector.dataTypeId, written, true]);
          checked++;
        }
      }
    }

    expect(checked).toBeGreaterThan(100);
  });

  test("the card number type takes a card typed into a form, and still narrows past a timestamp's '+' (#11199)", () => {
    const expression: string = getDataTypePrefilter({
      dataTypeId: "credit-card-number",
    })!;

    expect(isRe2Syntax(expression)).toBe(true);

    for (const text of [
      "GET /pay?card=4539+1488+0343+6467&step=2",
      "GET /pay?card=3782+822463+10005",
      "GET /pay?card=4539%201488%200343%206467",
    ]) {
      expect([text, asJavaScript(expression).test(text)]).toEqual([text, true]);
    }

    // A "+" alone - a time zone's offset, a sum - is no card's.
    for (const text of [
      "2026-11-27T10:15:02+00:00 INFO GET /health returned 200 in 12ms",
      "computed 2+2 and C++ in 12ms",
    ]) {
      expect([text, asJavaScript(expression).test(text)]).toEqual([
        text,
        false,
      ]);
    }
  });

  test("a '+' is taken where a pattern takes a space, and only there", () => {
    const withPlus: RegExp = asJavaScript(
      toRe2Prefilter("[0-9]{4} [0-9]{4}", "g", { plusAsSpace: true })!,
    );
    const negated: RegExp = asJavaScript(
      toRe2Prefilter("a[^x]b", "g", { plusAsSpace: true })!,
    );
    const asWritten: RegExp = asJavaScript(
      toRe2Prefilter("[0-9]{4} [0-9]{4}", "g")!,
    );

    expect(withPlus.test("4111+1111")).toBe(true);
    expect(withPlus.test("4111 1111")).toBe(true);
    expect(withPlus.test("4111-1111")).toBe(false);
    expect(asWritten.test("4111+1111")).toBe(false);
    // A class that takes a space takes a "+" too, even one written [^...].
    expect(negated.test("a+b")).toBe(true);
    expect(
      asJavaScript(toRe2Prefilter("a[^ +]b", "g", { plusAsSpace: true })!).test(
        "a+b",
      ),
    ).toBe(false);
    expect(
      asJavaScript(toRe2Prefilter("a\\sb", "g", { plusAsSpace: true })!).test(
        "a+b",
      ),
    ).toBe(true);
    // A pattern that takes no space takes no "+".
    expect(
      asJavaScript(
        toRe2Prefilter("[0-9]{8}", "g", { plusAsSpace: true })!,
      ).test("4111+1111"),
    ).toBe(false);
  });

  /*
   * A project's own type reads a value as written alone; every built-in
   * type reads its escapes too since #11340, so its expression takes a text
   * holding one: a MAC address's colons escaped, a wallet's address after
   * an escaped "=".
   */
  test("a type whose detectors read only what is written takes no escape alone", () => {
    const badge: ScanDetector | null = compileCustomDataType({
      dataTypeId: "custom:badge",
      pattern: "BADGE-[0-9]{6}",
      ignoreCase: false,
    });
    const own: string = getDataTypePrefilter({
      dataTypeId: "custom:badge",
      customDetectors: [badge!],
    })!;

    expect(own.includes(PERCENT_ESCAPE_PREFILTER)).toBe(false);
    expect(asJavaScript(own).test("a%20b%3Ac")).toBe(false);

    for (const dataTypeId of ["mac-address", "bitcoin-address"]) {
      const expression: string = getDataTypePrefilter({ dataTypeId })!;

      expect([
        dataTypeId,
        expression.includes(PERCENT_ESCAPE_PREFILTER),
        asJavaScript(expression).test("a%20b%3Ac"),
      ]).toEqual([dataTypeId, true, true]);
    }
  });

  test("a project's own type is narrowed by the pattern the project wrote", () => {
    const employee: ScanDetector | null = compileCustomDataType({
      dataTypeId: "custom:employee",
      pattern: "EMP-[0-9]{6}",
      ignoreCase: true,
    });
    const expression: string | null = getDataTypePrefilter({
      dataTypeId: "custom:employee",
      customDetectors: [employee!],
    });

    expect(expression).toBe("(?i:EMP\\x{2D}(?:[\\x{30}-\\x{39}]){6})");
    expect(asJavaScript(expression!).test("staff emp-123456 joined")).toBe(
      true,
    );
    expect(asJavaScript(expression!).test("staff EMP-12 joined")).toBe(false);
  });

  test("a type with no detector, or one that cannot be written, has none", () => {
    expect(getDataTypePrefilter({ dataTypeId: "person-name" })).toBe(null);
    expect(getDataTypePrefilter({ dataTypeId: "custom:missing" })).toBe(null);
    expect(
      getDataTypePrefilter({
        dataTypeId: "custom:opaque",
        customDetectors: [
          {
            dataTypeId: "custom:opaque",
            findCandidates: (): Array<{
              start: number;
              end: number;
              value: string;
            }> => {
              return [];
            },
            confidenceWithoutContext: "Low",
            specificity: 1,
          } as unknown as ScanDetector,
        ],
      }),
    ).toBe(null);
  });
});

/*
 * #11340: every type found by its value reads a value as a URL writes it,
 * and the search still narrows. Each type's expression takes its value with
 * its separators escaped, after an escaped "=", and with its words' spaces
 * written "+" - so the scan's search hands over every record the detectors
 * find a value in - and still refuses a plain log line, a timestamp's
 * offset (+00:00) among its words, which most records hold.
 */
describe("every type found by its value, read as a URL writes it (#11340)", () => {
  const PLAIN: ReadonlyArray<string> = [
    "GET /health returned 200 in 12ms for the checkout service",
    "2026-10-27T10:15:02+00:00 GET /health returned 200 in 12ms",
    "at 12:30",
    "took 10:15 minutes",
  ];

  test.each([
    ["ip-address", "2001:db8::1"],
    ["ip-address", "2001::1"],
    ["ip-address", "[2001:db8::1]:443"],
    ["ip-address", "2001%3Adb8%3A%3A1"],
    ["ip-address", "2001:0db8:85a3:0000:0000:8a2e:0370:7334"],
    ["ip-address", "0:0:0:0:0:ffff:192.0.2.1"],
    ["mac-address", "mac=00%3A1a%3A2b%3A3c%3A4d%3A5e"],
    ["geolocation", "ll=37.77490%2C-122.41940"],
    ["geolocation", "ll=37.77490%2C+-122.41940"],
    [
      "vehicle-identification-number",
      "next=%2Fgarage%3Fvin%3D5YJ3E1EA1JF123456",
    ],
    [
      "ethereum-address",
      "next=%2Fpay%3Fto%3D0x7a3f91c0d24e58b6a1c09f3e6d72b4a8e5c1d903",
    ],
    // Lower case: the case is RE2's (?i:...), held above; JavaScript's reading of it is no part of this.
    ["confidential-document", "label=strictly+confidential"],
    ["internal-document", "banner=Internal%20Use%20Only"],
    ["privileged-document", "doc=attorney-client+privileged"],
    ["medical-record-number", "medical+record+number=48213377"],
    ["advertising-id", "idfa%3D7b1e94d2-3c6a-4f85-b0d9-2e47a8c15f63"],
  ])("%s takes %s", (dataTypeId: string, text: string) => {
    const expression: string | null = getDataTypePrefilter({ dataTypeId });

    expect(expression).not.toBeNull();
    expect(asJavaScript(expression!).test(text)).toBe(true);
  });

  test.each([
    "ip-address",
    "mac-address",
    "geolocation",
    "vehicle-identification-number",
    "ethereum-address",
    "bitcoin-address",
    "advertising-id",
    "confidential-document",
    "internal-document",
    "privileged-document",
    "email-address",
    "github-token",
    "aws-access-key-id",
    "private-key",
    "authorization-header",
  ])(
    "%s still narrows past a plain line and a timestamp's offset",
    (dataTypeId: string) => {
      const expression: string | null = getDataTypePrefilter({ dataTypeId });

      expect(expression).not.toBeNull();

      for (const text of PLAIN) {
        expect([
          dataTypeId,
          text,
          asJavaScript(expression!).test(text),
        ]).toEqual([dataTypeId, text, false]);
      }
    },
  );

  test("an email address's own expression holds as a query string reads a text: the same, as its pattern takes no space", () => {
    const unicode: DataTypeDetector | undefined = BUILT_IN_DETECTORS.find(
      (detector: DataTypeDetector): boolean => {
        return (
          detector.dataTypeId === "email-address" && Boolean(detector.prefilter)
        );
      },
    );

    expect(unicode).toBeDefined();
    expect(getDetectorPrefilter(unicode!, { plusAsSpace: true })).toBe(
      unicode!.prefilter,
    );
    expect(
      asJavaScript(getDataTypePrefilter({ dataTypeId: "email-address" })!).test(
        "q=red+shoes&email=jos%C3%A9+news%40example.com",
      ),
    ).toBe(true);
  });
});
