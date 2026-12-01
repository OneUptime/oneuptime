import DataCategory from "../../Types/DataSecurity/DataCategory";
import {
  DATA_TYPE_CATALOG,
  DataTypeInfo,
  getBuiltInDataType,
} from "../../Types/DataSecurity/DataTypeCatalog";
import {
  checkScrubRuleCustomRegex,
  ScrubRuleCustomRegexCheck,
  ScrubRuleCustomRegexProblem,
} from "../../Types/Telemetry/ScrubRule";
import { DataTypeDetector } from "../DataSecurity/Detector";
import { getBuiltInDetectorsOf } from "../DataSecurity/Detectors/Index";
import { PatternProblemReason } from "../LinearRegExp/PatternProblem";

/*
 * THE CUSTOM PATTERN "SCRUB IT" MAKES FOR A BUILT-IN DATA TYPE, AND THE
 * TYPES A PATTERN IS THAT ONE OF.
 *
 * A type with no built-in pattern type of its own - a Polish PESEL, a
 * Brazilian CPF, an ITIN in its groups - gets a Custom Regex rule made of
 * its detectors that need no context (getScrubPatternOfDataType). Data
 * Security's coverage counts such a rule for a finding of the type only
 * when its pattern is exactly that one (Server/Utils/DataSecurity/
 * Telemetry/TelemetryScrubCoverage), and the engines read a number with
 * it as the type's own detectors do (dataTypesOfScrubPattern, #11565): so
 * both are worked out here, once, for every place that asks.
 */

// The longest custom pattern a rule saves (the column's own length).
export const MAX_SCRUB_PATTERN_LENGTH: number = 500;

// A count {n,m} wider than this is made open {n,} when a pattern is too large to run.
const MAX_KEPT_REPEAT: number = 64;

function isDigits(text: string): boolean {
  if (text.length === 0 || text.length > 6) {
    return false;
  }

  for (let index: number = 0; index < text.length; index++) {
    const code: number = text.charCodeAt(index);

    if (code < 48 || code > 57) {
      return false;
    }
  }

  return true;
}

/*
 * A detector's pattern with every count wider than MAX_KEPT_REPEAT made
 * open: {2,8000} becomes {2,}. A count is written once and compiled to as
 * many steps as it allows, which the linear-time matcher refuses past a
 * size; open, it is a loop. It matches longer runs than the detector did,
 * which a scrub rule may: the run still ends where the detector's own
 * look-arounds end it. Counts inside a character class or escaped are left
 * alone.
 */
export function relaxLongRepeats(source: string): string {
  let relaxed: string = "";
  let inClass: boolean = false;

  for (let index: number = 0; index < source.length; index++) {
    const character: string = source[index] as string;

    if (character === "\\") {
      relaxed += source.slice(index, index + 2);
      index++;
      continue;
    }

    if (inClass) {
      inClass = character !== "]";
      relaxed += character;
      continue;
    }

    if (character === "[") {
      inClass = true;
      relaxed += character;
      continue;
    }

    if (character === "{") {
      const close: number = source.indexOf("}", index);
      const body: string = close > index ? source.slice(index + 1, close) : "";
      const comma: number = body.indexOf(",");
      const low: string = comma > 0 ? body.slice(0, comma) : "";
      const high: string = comma > 0 ? body.slice(comma + 1) : "";

      if (
        isDigits(low) &&
        isDigits(high) &&
        Number(high) - Number(low) > MAX_KEPT_REPEAT
      ) {
        relaxed += `{${low},}`;
        index = close;
        continue;
      }
    }

    relaxed += character;
  }

  return relaxed;
}

/*
 * One detector's pattern as a scrub rule's custom pattern runs it: with no
 * flags of its own (ingest compiles every custom pattern with "g" alone), so
 * an i, m or s the detector needs becomes a modifier group (?i:...) - or
 * null when it cannot run there: a back-reference, a u flag.
 */
function toScrubPatternPiece(detector: DataTypeDetector): string | null {
  const flags: string = detector.pattern.flags.replace("g", "");
  let modifiers: string = "";

  for (const flag of flags) {
    if (flag === "i" || flag === "m" || flag === "s") {
      modifiers += flag;
    } else if (flag !== "d") {
      return null;
    }
  }

  const source: string = detector.pattern.source;
  const piece: string = modifiers ? `(?${modifiers}:${source})` : source;
  const check: ScrubRuleCustomRegexCheck | null =
    checkScrubRuleCustomRegex(piece);

  if (check === null) {
    return piece;
  }

  if (
    check.problem === ScrubRuleCustomRegexProblem.CannotRun &&
    check.cannotRunReason === PatternProblemReason.TooLarge
  ) {
    const relaxed: string = relaxLongRepeats(piece);

    return checkScrubRuleCustomRegex(relaxed) === null ? relaxed : null;
  }

  return null;
}

/*
 * The pattern "Scrub it" makes for a built-in data type, and whether it
 * holds every detector of the type that needs no context (#11502): one
 * that does not fit is left out, and what it finds the pattern keeps.
 */
export interface ScrubPatternOfDataType {
  pattern: string | null;
  // Every detector of the type that needs no context is a part of it.
  isWhole: boolean;
}

const scrubPatterns: Map<string, ScrubPatternOfDataType> = new Map();

/*
 * The pieces joined as one pattern a rule runs, or null when they cannot
 * be: each a group, side by side. Two pieces that each run alone may make
 * a pattern too large for the linear-time matcher together - a count of
 * {4,1024} beside one of {16,4096}, as the Basic and Bearer Authorization
 * headers' detectors are (#11502) - so then their long counts are made
 * open, as one piece's are (relaxLongRepeats).
 */
function joinScrubPatternPieces(pieces: ReadonlyArray<string>): string | null {
  const joined: string =
    pieces.length === 1
      ? pieces[0]!
      : pieces
          .map((part: string): string => {
            return `(?:${part})`;
          })
          .join("|");
  const check: ScrubRuleCustomRegexCheck | null =
    checkScrubRuleCustomRegex(joined);
  let pattern: string | null = check === null ? joined : null;

  if (
    pattern === null &&
    check?.problem === ScrubRuleCustomRegexProblem.CannotRun &&
    check.cannotRunReason === PatternProblemReason.TooLarge
  ) {
    const relaxed: string = relaxLongRepeats(joined);

    pattern = checkScrubRuleCustomRegex(relaxed) === null ? relaxed : null;
  }

  return pattern !== null && pattern.length <= MAX_SCRUB_PATTERN_LENGTH
    ? pattern
    : null;
}

/*
 * The custom pattern "Scrub it" makes for a built-in data type
 * (buildScrubPatternForDataType), and whether it holds every one of the
 * type's detectors that need no context. Made once a type.
 */
export function getScrubPatternOfDataType(
  dataTypeId: string,
): ScrubPatternOfDataType {
  const known: ScrubPatternOfDataType | undefined =
    scrubPatterns.get(dataTypeId);

  if (known) {
    return known;
  }

  if (
    getBuiltInDataType(dataTypeId)?.category ===
    DataCategory.BusinessConfidential
  ) {
    const none: ScrubPatternOfDataType = { pattern: null, isWhole: false };

    scrubPatterns.set(dataTypeId, none);
    return none;
  }

  const detectors: Array<DataTypeDetector> = getContextFreeDetectorsOf(
    dataTypeId,
  ).sort((a: DataTypeDetector, b: DataTypeDetector): number => {
    return b.specificity - a.specificity;
  });

  const pieces: Array<string> = [];
  let pattern: string | null = null;

  for (const detector of detectors) {
    const piece: string | null = toScrubPatternPiece(detector);

    if (piece === null) {
      continue;
    }

    const candidate: string | null = joinScrubPatternPieces([...pieces, piece]);

    if (candidate === null) {
      continue;
    }

    pieces.push(piece);
    pattern = candidate;
  }

  const made: ScrubPatternOfDataType = {
    pattern,
    isWhole: pattern !== null && pieces.length === detectors.length,
  };

  scrubPatterns.set(dataTypeId, made);

  return made;
}

/*
 * The custom pattern "Scrub it" makes for a built-in data type, or null when
 * none can be made: the type is found by field names alone (a person's
 * name), or only by the words around it - nine digits are a routing number
 * only beside "routing" - which a scrub rule cannot read, so its pattern
 * alone would scrub far more than the type; or it is a document's marking
 * ("Confidential"), and hiding the word would not hide the document. Made
 * of the type's detectors that need no context, surest first, as many as
 * fit the rule's 500 characters, and checked the way the rule is checked
 * when it is saved (checkScrubRuleCustomRegex). A detector's checksum
 * cannot be a pattern: the rule scrubs every value of the type's shape.
 */
export function buildScrubPatternForDataType(
  dataTypeId: string,
): string | null {
  return getScrubPatternOfDataType(dataTypeId).pattern;
}

// A type's detectors that find a value with nothing around it: those Scrub It's pattern is made of.
export function getContextFreeDetectorsOf(
  dataTypeId: string,
): Array<DataTypeDetector> {
  return getBuiltInDetectorsOf(dataTypeId).filter(
    (detector: DataTypeDetector): boolean => {
      return !detector.requiresContext;
    },
  );
}

// Each pattern Scrub It makes, and the types it is made for: built the first time one is asked about.
let typesOfScrubPatterns: Map<string, Array<string>> | null = null;

/*
 * The built-in data types a custom pattern is the one Scrub It makes for
 * (buildScrubPatternForDataType) - none for a pattern a person wrote, or
 * one of a project's own types. More than one only where two types' own
 * patterns are the same. Every pattern is made once, together: some 85, in
 * a few tens of milliseconds, the first time a custom rule is compiled.
 */
export function dataTypesOfScrubPattern(source: string): ReadonlyArray<string> {
  if (typesOfScrubPatterns === null) {
    const made: Map<string, Array<string>> = new Map<string, Array<string>>();

    for (const info of DATA_TYPE_CATALOG as ReadonlyArray<DataTypeInfo>) {
      if (info.foundBy === "name") {
        continue;
      }

      const pattern: string | null = buildScrubPatternForDataType(info.id);

      if (pattern === null) {
        continue;
      }

      const types: Array<string> = made.get(pattern) || [];

      types.push(info.id);
      made.set(pattern, types);
    }

    typesOfScrubPatterns = made;
  }

  return typesOfScrubPatterns.get(source) || [];
}
