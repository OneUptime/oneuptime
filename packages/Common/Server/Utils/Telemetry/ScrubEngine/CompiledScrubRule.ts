import LogScrubPatternType from "../../../../Types/Log/LogScrubPatternType";
import ObjectID from "../../../../Types/ObjectID";
import {
  compileScrubRuleCustomRegex,
  SCRUB_RULE_BUILT_IN_PATTERNS,
  SCRUB_RULE_SENSITIVE_KEY_REGEX,
  ScrubRegExp,
  scrubRegExpFromBuiltIn,
  scrubRegExpFromRanges,
  scrubRegExpReadingNumbers,
} from "../../../../Types/Telemetry/ScrubRule";
import {
  readScrubRuleKeys,
  ScrubRuleKeyMatcher,
} from "../../../../Types/Telemetry/ScrubRuleKeys";
import { DataTypeDetector } from "../../../../Utils/DataSecurity/Detector";
import { findDetectorRanges } from "../../../../Utils/DataSecurity/TextReadings";
import { compileBuiltInScrubPattern } from "../../../../Utils/Telemetry/ScrubBuiltInPatterns";
import {
  dataTypesOfScrubPattern,
  getContextFreeDetectorsOf,
} from "../../../../Utils/Telemetry/ScrubPatternOfDataType";

/*
 * A SCRUB RULE AS INGEST RUNS IT, COMPILED ONCE (#10366).
 *
 * The log and trace engines (LogScrubEngine, TraceScrubEngine) and Data
 * Security's proof (DataSecurity/Telemetry/TelemetryScrubProof) run a
 * rule as this compiles it, so a rule proven on a finding's records is the
 * rule ingest runs:
 *
 *  - regex: what it finds in a value - a built-in pattern, what Data
 *    Security calls an IP address, the rule's own custom pattern - or, for
 *    a Sensitive Attribute Keys rule, the key pattern it reads keys with. A
 *    Named Attributes rule finds nothing in a value: its regex matches no
 *    text, so a walker that reads only values (a session replay's) leaves
 *    its records as they are;
 *  - keys: the attributes it names (attributeKeys) - the ones a Named
 *    Attributes rule hides whole, or the only ones a pattern rule reads.
 *    None for a rule that reads every attribute.
 *
 * Null for a rule that scrubs nothing: a pattern type no engine knows, a
 * custom pattern that does not compile, a Named Attributes rule that names
 * no attribute.
 */

// A saved rule as the engines read it: a LogScrubRule or a TraceScrubRule.
export interface ScrubEngineRule {
  _id?: unknown;
  id?: ObjectID | null | undefined;
  projectId?: ObjectID | string | null | undefined;
  name?: string | null | undefined;
  patternType?: string | null | undefined;
  customRegex?: string | null | undefined;
  scrubAction?: string | null | undefined;
  fieldsToScrub?: string | null | undefined;
  serviceId?: unknown;
  attributeKeys?: unknown;
}

export interface CompiledScrubRule<
  TRule extends ScrubEngineRule = ScrubEngineRule,
> {
  rule: TRule;
  regex: ScrubRegExp;
  keys?: ScrubRuleKeyMatcher | undefined;
}

// What a Named Attributes rule finds in a value: nothing.
const NO_TEXT: ScrubRegExp = scrubRegExpFromRanges({
  source: "(?!)",
  flags: "g",
  findRanges: (): Array<[number, number]> => {
    return [];
  },
});

export function isSensitiveKeysRule(rule: ScrubEngineRule): boolean {
  return (rule.patternType || "") === LogScrubPatternType.SensitiveKeys;
}

export function isNamedKeysRule(rule: ScrubEngineRule): boolean {
  return (rule.patternType || "") === LogScrubPatternType.NamedKeys;
}

// A rule that reads keys, not values: Sensitive Attribute Keys or Named Attributes.
export function isKeyTargetedRule(rule: ScrubEngineRule): boolean {
  return isSensitiveKeysRule(rule) || isNamedKeysRule(rule);
}

/*
 * A CUSTOM PATTERN SCRUB IT MADE FOR A TYPE READS A NUMBER AS THE TYPE'S
 * DETECTORS DO (#11565).
 *
 * Data Security finds a value of some types in a number's digits alone:
 * a PESEL, a CPF or a Turkish identity number sent as a JSON number under
 * a key that names nothing, which the table stores as its text. Its
 * coverage counts Scrub It's Custom Regex rule for the type for such a
 * finding (TelemetryScrubCoverage), so that rule hides such a number too -
 * where the type's own detectors find a value in its text and validate it,
 * checksum and all. The pattern itself validates nothing: eleven digits of
 * a PESEL's shape are most numbers that long, a timestamp among them, and
 * those stay the numbers they are. A pattern a person wrote, which
 * coverage never counts, reads a number as it always has.
 */
function withNumbersOfScrubItsTypes(
  regex: ScrubRegExp,
  customRegex: string | null | undefined,
): ScrubRegExp {
  const dataTypeIds: ReadonlyArray<string> =
    typeof customRegex === "string" ? dataTypesOfScrubPattern(customRegex) : [];

  if (dataTypeIds.length === 0) {
    return regex;
  }

  const detectors: Array<DataTypeDetector> = dataTypeIds.flatMap(
    (dataTypeId: string): Array<DataTypeDetector> => {
      return getContextFreeDetectorsOf(dataTypeId);
    },
  );

  return scrubRegExpReadingNumbers(
    regex,
    (numberText: string): Array<[number, number]> => {
      return findDetectorRanges(detectors, numberText);
    },
  );
}

/*
 * What a rule finds in a value, as ingest compiles it - or null when it
 * finds nothing at all. A Named Attributes rule's is NO_TEXT.
 */
export function getScrubRuleRegex(rule: ScrubEngineRule): ScrubRegExp | null {
  const patternType: string = rule.patternType || "";

  if (patternType === LogScrubPatternType.Custom) {
    /*
     * Null for a pattern that is empty or does not compile: the rule
     * scrubs nothing. The API refuses to save such a rule, and the rules
     * table flags the ones saved before it did - all three judge the
     * pattern with Common/Types/Telemetry/ScrubRule, so they cannot
     * disagree on what ingest does with it.
     */
    const regex: ScrubRegExp | null = compileScrubRuleCustomRegex(
      rule.customRegex,
    );

    return regex ? withNumbersOfScrubItsTypes(regex, rule.customRegex) : null;
  }

  /*
   * SensitiveKeys compiles to the KEY regex — it is matched against
   * attribute keys (not values) by the attribute scrub loop, and skipped
   * entirely by scrubString.
   */
  if (patternType === LogScrubPatternType.SensitiveKeys) {
    return scrubRegExpFromBuiltIn(SCRUB_RULE_SENSITIVE_KEY_REGEX);
  }

  if (patternType === LogScrubPatternType.NamedKeys) {
    return NO_TEXT;
  }

  /*
   * A built-in pattern, as every place a rule runs compiles it
   * (Utils/Telemetry/ScrubBuiltInPatterns): what Data Security calls an IP
   * address, an email address or a card number found by its own detectors
   * too, in the readings they read (#10935, #10936, #10960). Null for a
   * pattern type no table lists.
   */
  return compileBuiltInScrubPattern(patternType);
}

/*
 * THE RULES AS THEY READ BEFORE #11030.
 *
 * Since #11030 a Phone Number or SSN rule hides what Data Security finds -
 * an international number, a Social Security number set apart by dots, a
 * number in another script's digits - beside its own pattern's matches.
 * Before, each hid its own pattern's matches alone. An exception found in a
 * log before #10434 was grouped by what the rules then left of it, and it
 * is still found by that (App's ExceptionUtil, findsGroupsOfStoredText):
 * these rules leave it as they did then, so an occurrence finds it, and the
 * exception is moved to a private fingerprint rather than split. Null when
 * the rules hold no Phone Number or SSN rule: they read as they did.
 */
export function withOwnPhoneAndSsnPatterns<TRule extends ScrubEngineRule>(
  rules: Array<CompiledScrubRule<TRule>>,
): Array<CompiledScrubRule<TRule>> | null {
  let differs: boolean = false;

  const earlier: Array<CompiledScrubRule<TRule>> = rules.map(
    (compiled: CompiledScrubRule<TRule>): CompiledScrubRule<TRule> => {
      const patternType: string = compiled.rule.patternType || "";

      if (
        patternType !== LogScrubPatternType.PhoneNumber &&
        patternType !== LogScrubPatternType.SSN
      ) {
        return compiled;
      }

      differs = true;

      return {
        ...compiled,
        regex: scrubRegExpFromBuiltIn(
          SCRUB_RULE_BUILT_IN_PATTERNS[patternType]!,
        ),
      };
    },
  );

  return differs ? earlier : null;
}

/*
 * A rule compiled for the engines, or null when it scrubs nothing. A
 * Sensitive Attribute Keys rule reads every key, whatever keys it names.
 */
export function compileScrubRule<TRule extends ScrubEngineRule>(
  rule: TRule,
): CompiledScrubRule<TRule> | null {
  const regex: ScrubRegExp | null = getScrubRuleRegex(rule);

  if (!regex) {
    return null;
  }

  if (isSensitiveKeysRule(rule)) {
    return { rule, regex };
  }

  const keys: Array<string> = readScrubRuleKeys(rule.attributeKeys);

  if (keys.length === 0) {
    return isNamedKeysRule(rule) ? null : { rule, regex };
  }

  return { rule, regex, keys: new ScrubRuleKeyMatcher(keys) };
}

/*
 * Whether a rule reads a number in an attribute it names as the text the
 * table stores it as (#11565): a Custom Regex rule that names attributes -
 * Scrub It's for a type told apart by the key it sits under, a bank
 * account number under `bank.account_number`, or a project's own type
 * where it was found - reads only theirs, so a value there is what it was
 * made for, sent as a number or as text. Data Security proves such a rule
 * on the stored text, where a number is its digits; the rule hides those
 * digits however they arrive. A rule that names no attribute reads a
 * number only where its pattern says (ScrubRegExp.underKey).
 */
export function readsNumbersOfNamed(
  compiled: Pick<CompiledScrubRule, "rule" | "keys">,
): boolean {
  return (
    compiled.keys !== undefined &&
    (compiled.rule.patternType || "") === LogScrubPatternType.Custom
  );
}

/*
 * Whether a pattern rule reads an attribute's value: every one, or - for a
 * rule that names keys - those it names. A key-targeted rule reads keys,
 * not values, and is asked elsewhere.
 */
export function doesRuleReadAttribute(
  compiled: Pick<CompiledScrubRule, "keys">,
  key: string,
): boolean {
  return !compiled.keys || compiled.keys.matches(key);
}

// The rule's id, as a counter names it: "" for a rule with none.
export function getScrubRuleIdText(rule: ScrubEngineRule): string {
  const id: unknown = rule.id || rule._id;

  return id ? String(id).toLowerCase() : "";
}
